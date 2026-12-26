//! Drawing into premultiplied ARGB pixels. The shapes, sizes and colours are those of wine-pogue's in-game menu
//! (programs/pogueoverlay/main.c, LGPL-3.0-or-later).

use std::sync::atomic::{AtomicU32, Ordering};

pub struct Canvas {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
    /// Drawn from the right: what is said to be at the left is put at the right. Text and pictures are only moved.
    pub mirrored: bool,
    /// Changes with every new canvas, so a host knows to make a new texture.
    pub generation: u32,
}

static GENERATION: AtomicU32 = AtomicU32::new(0);

/// Premultiplied `a` over `b`.
#[inline(always)]
pub fn over(a: u32, b: u32) -> u32 {
    let inverse = 255 - (a >> 24);
    let mut rb = (b & 0x00ff_00ff) * inverse + 0x0080_0080;
    let mut ag = ((b >> 8) & 0x00ff_00ff) * inverse + 0x0080_0080;
    rb = ((rb + ((rb >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
    ag = (ag + ((ag >> 8) & 0x00ff_00ff)) & 0xff00_ff00;
    a + (rb | ag)
}

/// An RGB colour with an opacity, premultiplied.
#[inline(always)]
pub fn premultiply(rgb: u32, alpha: f32) -> u32 {
    premultiply_byte(rgb, (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u32)
}

#[inline(always)]
pub fn premultiply_byte(rgb: u32, a: u32) -> u32 {
    let channel = |shift: u32| (((rgb >> shift) & 0xff) * a / 255) << shift;
    (a << 24) | channel(16) | channel(8) | channel(0)
}

/// Every pixel's opacity times `coverage` (0 to 255).
#[inline(always)]
pub fn fade(pixel: u32, coverage: u32) -> u32 {
    let mut rb = (pixel & 0x00ff_00ff) * coverage + 0x0080_0080;
    let mut ag = ((pixel >> 8) & 0x00ff_00ff) * coverage + 0x0080_0080;
    rb = ((rb + ((rb >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
    ag = (ag + ((ag >> 8) & 0x00ff_00ff)) & 0xff00_ff00;
    rb | ag
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left as f32 && x < self.right as f32 && y >= self.top as f32 && y < self.bottom as f32
    }
    pub fn middle(&self) -> f32 {
        (self.top + self.bottom) as f32 / 2.0
    }
}

#[derive(Clone, Copy)]
pub enum Point {
    Up,
    Down,
    Left,
    Right,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Self {
        let (width, height) = (width.max(1), height.max(1));
        let generation = GENERATION.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        Self { width, height, pixels: vec![0; width as usize * height as usize], mirrored: false, generation }
    }

    pub fn row(&mut self, y: i32) -> &mut [u32] {
        let start = y as usize * self.width as usize;
        &mut self.pixels[start..start + self.width as usize]
    }

    /// Where a rectangle is among the pixels.
    pub fn place(&self, r: Rect) -> Rect {
        if self.mirrored { Rect::new(self.width - r.right, r.top, self.width - r.left, r.bottom) } else { r }
    }

    /// Turns the pixels themselves round.
    pub fn mirror(&mut self) {
        for row in self.pixels.chunks_exact_mut(self.width as usize) {
            row.reverse();
        }
        self.mirrored = true;
    }

    fn clip(&self, r: Rect) -> Rect {
        Rect::new(r.left.max(0), r.top.max(0), r.right.min(self.width), r.bottom.min(self.height))
    }

    /// Opaque pixels, whatever was there.
    pub fn set(&mut self, rect: Rect, rgb: u32) {
        let r = self.clip(self.place(rect));
        for y in r.top..r.bottom {
            if r.left < r.right {
                self.row(y)[r.left as usize..r.right as usize].fill(0xff00_0000 | rgb);
            }
        }
    }

    /// A rectangle whose opacity goes from `from` at its left to `to` at its right.
    pub fn gradient(&mut self, rect: Rect, rgb: u32, from: f32, to: f32) {
        let (rect, from, to) = if self.mirrored { (self.place(rect), to, from) } else { (rect, from, to) };
        let r = self.clip(rect);
        if r.left >= r.right {
            return;
        }
        let across = (rect.right - rect.left - 1).max(1) as f32;
        let colours: Vec<u32> = (r.left..r.right)
            .map(|x| premultiply(rgb, from + (to - from) * (x - rect.left) as f32 / across))
            .collect();
        for y in r.top..r.bottom {
            for (pixel, colour) in self.row(y)[r.left as usize..].iter_mut().zip(&colours) {
                *pixel = over(*colour, *pixel);
            }
        }
    }

    pub fn fill(&mut self, rect: Rect, rgb: u32, alpha: f32) {
        self.gradient(rect, rgb, alpha, alpha);
    }

    /// Anti-aliased: `inside` says whether a point is in the shape; 16 points are asked per pixel.
    pub fn shape(&mut self, area: Rect, rgb: u32, alpha: f32, inside: impl Fn(f32, f32) -> bool) {
        let r = self.clip(area);
        for y in r.top..r.bottom {
            for x in r.left..r.right {
                let mut hits = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        hits += inside(x as f32 + (sx as f32 + 0.5) / 4.0, y as f32 + (sy as f32 + 0.5) / 4.0) as u32;
                    }
                }
                if hits > 0 {
                    let colour = premultiply(rgb, alpha * hits as f32 / 16.0);
                    let at = if self.mirrored { self.width - 1 - x } else { x };
                    let pixel = &mut self.row(y)[at as usize];
                    *pixel = over(colour, *pixel);
                }
            }
        }
    }

    /// A triangle `size` across, drawn, as a font may lack the arrow characters.
    pub fn triangle(&mut self, cx: f32, cy: f32, size: f32, point: Point, rgb: u32, alpha: f32) {
        let h = size / 2.0;
        let area = around(cx, cy, h);
        self.shape(area, rgb, alpha, |x, y| {
            let (px, py) = (x - cx, y - cy);
            // u: from the tip towards the base, 0 to 1; v: across, -1 to 1
            let (u, v) = match point {
                Point::Up => ((py + h) / size, px / h),
                Point::Down => ((h - py) / size, px / h),
                Point::Left => ((px + h) / size, py / h),
                Point::Right => ((h - px) / size, py / h),
            };
            (0.0..=1.0).contains(&u) && v.abs() <= u
        });
    }

    /// A line between two points, `thick` wide, with round ends.
    #[allow(clippy::too_many_arguments)]
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thick: f32, rgb: u32, alpha: f32) {
        let (dx, dy, r) = (x1 - x0, y1 - y0, thick / 2.0);
        let length = (dx * dx + dy * dy).max(1e-6);
        let area = Rect::new(
            (x0.min(x1) - r).floor() as i32,
            (y0.min(y1) - r).floor() as i32,
            (x0.max(x1) + r).ceil() as i32,
            (y0.max(y1) + r).ceil() as i32,
        );
        self.shape(area, rgb, alpha, |x, y| {
            let t = (((x - x0) * dx + (y - y0) * dy) / length).clamp(0.0, 1.0);
            let (ex, ey) = (x - x0 - t * dx, y - y0 - t * dy);
            ex * ex + ey * ey <= r * r
        });
    }

    pub fn ring(&mut self, cx: f32, cy: f32, radius: f32, thick: f32, rgb: u32, alpha: f32) {
        let (outer, inner) = (radius + thick / 2.0, radius - thick / 2.0);
        self.shape(around(cx, cy, outer), rgb, alpha, |x, y| {
            let d = (x - cx) * (x - cx) + (y - cy) * (y - cy);
            d <= outer * outer && d >= inner * inner
        });
    }

    pub fn picture(&mut self, picture: &Picture, left: i32, top: i32) {
        let left = if self.mirrored { self.width - left - picture.width } else { left };
        let (from, to) = ((-left).max(0), picture.width.min(self.width - left));
        if from >= to {
            return;
        }
        for y in (-top).max(0)..picture.height.min(self.height - top) {
            let line = &picture.pixels[(y * picture.width) as usize..][from as usize..to as usize];
            for (pixel, colour) in self.row(top + y)[(left + from) as usize..].iter_mut().zip(line) {
                *pixel = over(*colour, *pixel);
            }
        }
    }
}

fn around(cx: f32, cy: f32, r: f32) -> Rect {
    Rect::new((cx - r).floor() as i32, (cy - r).floor() as i32, (cx + r).ceil() as i32, (cy + r).ceil() as i32)
}

/// A picture: a game's icon, a launcher's logo. Premultiplied ARGB.
#[derive(Clone, PartialEq)]
pub struct Picture {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

/// The largest picture read, so a broken or hostile file can't take all the memory.
const MAX_SIDE: usize = 8192;

impl Picture {
    pub fn from_rgba(width: usize, height: usize, rgba: &[u8]) -> Result<Self, String> {
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || rgba.len() < width * height * 4 {
            return Err(format!("{width}x{height} is not a usable picture size"));
        }
        let pixels = rgba[..width * height * 4]
            .chunks_exact(4)
            .map(|p| {
                let rgb = u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2]);
                premultiply_byte(rgb, u32::from(p[3]))
            })
            .collect();
        Ok(Self { width: width as i32, height: height as i32, pixels })
    }

    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        if bytes.starts_with(b"\x89PNG") {
            Self::from_png(&bytes)
        } else if bytes.starts_with(&[0xff, 0xd8]) {
            Self::from_jpeg(&bytes)
        } else {
            Err("not a PNG or JPEG picture".into())
        }
    }

    fn from_png(bytes: &[u8]) -> Result<Self, String> {
        let limits = png::Limits { bytes: MAX_SIDE * MAX_SIDE * 4 };
        let mut decoder = png::Decoder::new_with_limits(std::io::Cursor::new(bytes), limits);
        decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let (width, height) = reader.info().size();
        if width as usize > MAX_SIDE || height as usize > MAX_SIDE {
            return Err(format!("{width}x{height} is too large"));
        }
        let mut data = vec![0; reader.output_buffer_size().ok_or("too large")?];
        let info = reader.next_frame(&mut data).map_err(|e| e.to_string())?;
        let rgba: Vec<u8> = match info.color_type {
            png::ColorType::Rgba => data,
            png::ColorType::GrayscaleAlpha => data.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
            png::ColorType::Rgb => data.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
            png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
            png::ColorType::Indexed => return Err("unexpected palette".into()),
        };
        Self::from_rgba(info.width as usize, info.height as usize, &rgba)
    }

    fn from_jpeg(bytes: &[u8]) -> Result<Self, String> {
        use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
        let options = DecoderOptions::default()
            .set_max_width(MAX_SIDE)
            .set_max_height(MAX_SIDE)
            .jpeg_set_out_colorspace(ColorSpace::RGBA);
        let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
        let rgba = decoder.decode().map_err(|e| format!("{e:?}"))?;
        let (width, height) = decoder.dimensions().ok_or("no size")?;
        Self::from_rgba(width, height, &rgba)
    }

    /// As large as fits in a box, its shape kept: the average of the pixels each new one covers, or between the nearest
    /// ones when it grows.
    pub fn fitted(&self, box_width: i32, box_height: i32) -> Self {
        let fit = (box_width as f32 / self.width as f32).min(box_height as f32 / self.height as f32);
        let width = ((self.width as f32 * fit) as i32).max(1);
        let height = ((self.height as f32 * fit) as i32).max(1);
        let across = weights(self.width, width);
        let down = weights(self.height, height);
        // first across, then down
        let mut middle = vec![[0f32; 4]; (width * self.height) as usize];
        for y in 0..self.height as usize {
            let line = &self.pixels[y * self.width as usize..][..self.width as usize];
            for (x, (first, w)) in across.iter().enumerate() {
                let out = &mut middle[y * width as usize + x];
                for (pixel, w) in line[*first..].iter().zip(w) {
                    for (c, out) in out.iter_mut().enumerate() {
                        *out += ((pixel >> (c * 8)) & 0xff) as f32 * w;
                    }
                }
            }
        }
        let mut pixels = Vec::with_capacity((width * height) as usize);
        for (first, w) in &down {
            for x in 0..width as usize {
                let mut sum = [0f32; 4];
                for (i, w) in w.iter().enumerate() {
                    let from = middle[(first + i) * width as usize + x];
                    for c in 0..4 {
                        sum[c] += from[c] * w;
                    }
                }
                let byte = |c: usize| (sum[c] + 0.5).clamp(0.0, 255.0) as u32;
                let a = byte(3);
                pixels.push(a << 24 | byte(2).min(a) << 16 | byte(1).min(a) << 8 | byte(0).min(a));
            }
        }
        Self { width, height, pixels }
    }
}

/// For each of `to` pixels: the first of the `from` pixels it is made of, and how much of each.
fn weights(from: i32, to: i32) -> Vec<(usize, Vec<f32>)> {
    let step = from as f32 / to as f32;
    (0..to)
        .map(|i| {
            let (a, b) = if step >= 1.0 {
                (i as f32 * step, (i + 1) as f32 * step)
            } else {
                let middle = (i as f32 + 0.5) * step;
                (middle - 0.5, middle + 0.5)
            };
            let first = (a.floor().max(0.0) as i32).min(from - 1);
            let last = ((b.ceil() as i32) - 1).clamp(first, from - 1);
            let mut w: Vec<f32> = (first..=last)
                .map(|p| ((p + 1) as f32).min(b) - (p as f32).max(a))
                .map(|w| w.max(0.0))
                .collect();
            let sum: f32 = w.iter().sum();
            if sum > 0.0 {
                w.iter_mut().for_each(|w| *w /= sum);
            } else {
                w[0] = 1.0;
            }
            (first as usize, w)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn over_blends_and_never_overflows() {
        assert_eq!(over(0xff11_2233, 0xff44_5566), 0xff11_2233);
        assert_eq!(over(0, 0x8044_5566), 0x8044_5566);
        for a in 0..=255u32 {
            for b in [0u32, 1, 127, 128, 254, 255] {
                let result = over(premultiply_byte(0xffffff, a), premultiply_byte(0xffffff, b));
                let alpha = result >> 24;
                assert_eq!(result, alpha * 0x0101_0101, "{a} over {b}");
                assert!(alpha >= a.max(b).saturating_sub(1), "{a} over {b} gave {alpha}");
            }
        }
    }

    #[test]
    fn fading_changes_every_channel_alike() {
        for pixel in [0xffff_ffffu32, 0xd9d9_d9d9, 0x8011_7f00, 0xff4a_a3ff] {
            for coverage in 0..=255u32 {
                let faded = fade(pixel, coverage);
                for shift in [0, 8, 16, 24] {
                    let exact = ((pixel >> shift) & 0xff) as f32 * coverage as f32 / 255.0;
                    let got = ((faded >> shift) & 0xff) as f32;
                    assert!((got - exact).abs() <= 0.51, "{pixel:x} by {coverage}: {faded:x}");
                }
            }
        }
    }

    #[test]
    fn drawing_outside_is_clipped() {
        let mut c = Canvas::new(10, 10);
        c.fill(Rect::new(-5, -5, 50, 50), 0xffffff, 1.0);
        c.fill(Rect::new(20, 20, 50, 50), 0xffffff, 1.0);
        c.triangle(-3.0, 9.0, 9.0, Point::Left, 0, 1.0);
        c.line(-10.0, -10.0, 30.0, 30.0, 2.0, 0, 1.0);
        c.picture(&Picture { width: 3, height: 3, pixels: vec![0xff00_0000; 9] }, -1, 8);
        c.set(Rect::new(5, 5, 2, 20), 0);
        assert_eq!(c.pixels[9], 0xffff_ffff);
        let numbered = Picture { width: 4, height: 4, pixels: (0..16).map(|i| 0xff00_0000 | i).collect() };
        for (left, top) in [(-20, 0), (0, -20), (20, 0), (0, 20), (-1, -2), (8, 7), (3, 3)] {
            let mut c = Canvas::new(10, 10);
            c.picture(&numbered, left, top);
            for (i, &pixel) in c.pixels.iter().enumerate() {
                let (x, y) = (i as i32 % 10 - left, i as i32 / 10 - top);
                let inside = (0..4).contains(&x) && (0..4).contains(&y);
                assert_eq!(pixel, if inside { 0xff00_0000 | (y * 4 + x) as u32 } else { 0 }, "{left},{top}");
            }
        }
    }

    #[test]
    fn a_mirrored_canvas_is_the_other_way_round() {
        let draw = |mirrored: bool| {
            let mut c = Canvas::new(40, 20);
            c.mirrored = mirrored;
            c.gradient(Rect::new(-3, 2, 20, 9), 0xffffff, 0.8, 0.1);
            c.set(Rect::new(30, 1, 50, 3), 0x123456);
            c.triangle(9.0, 12.0, 9.0, Point::Left, 0xff0000, 0.7);
            c.line(25.0, 5.0, 33.0, 17.0, 2.0, 0x00ff00, 1.0);
            c.picture(&Picture { width: 3, height: 2, pixels: vec![0xff00_00ff; 6] }, 38, 10);
            c
        };
        let (mut left, right) = (draw(false), draw(true));
        assert!(left.pixels != right.pixels);
        left.mirror();
        assert!(left.pixels == right.pixels);
        // pictures themselves aren't turned round
        let mut c = Canvas::new(10, 1);
        c.mirrored = true;
        c.picture(&Picture { width: 2, height: 1, pixels: vec![0xff00_0001, 0xff00_0002] }, 1, 0);
        assert_eq!(c.pixels[7..9], [0xff00_0001, 0xff00_0002]);
    }

    #[test]
    fn pictures_keep_their_shape_and_colour() {
        let p = Picture { width: 200, height: 100, pixels: vec![0xff20_4060; 20000] };
        for (w, h, expect) in [(50, 50, (50, 25)), (400, 400, (400, 200)), (7, 90, (7, 3))] {
            let small = p.fitted(w, h);
            assert_eq!((small.width, small.height), expect);
            assert!(small.pixels.iter().all(|&p| p == 0xff20_4060), "{w}x{h}");
        }
    }

    #[test]
    fn broken_pictures_are_refused() {
        assert!(Picture::from_png(b"\x89PNG\r\n\x1a\nnonsense").is_err());
        assert!(Picture::from_jpeg(&[0xff, 0xd8, 0xff, 0x00, 0x01]).is_err());
        assert!(Picture::from_rgba(0, 10, &[]).is_err());
        assert!(Picture::from_rgba(10, 10, &[0; 12]).is_err());
        assert!(Picture::load(std::path::Path::new("/nonexistent.png")).is_err());
    }
}
