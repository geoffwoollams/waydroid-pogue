//! What the title bar looks like: the sizes and colours of wine-pogue's (Windows 11's at 100 %).

pub const HEIGHT: i32 = 32;
const BUTTON: i32 = 46;
const ICON: i32 = 20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Button {
    Menu,
    Minimize,
    Fullscreen,
    Close,
}
/// The first is only there with a menu.
const BUTTONS: [Button; 4] = [Button::Menu, Button::Minimize, Button::Fullscreen, Button::Close];

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct Look {
    pub dark: bool,
    pub menu: bool,
    pub inactive: bool,
    /// The middle button leaves full screen (or maximised), rather than going there.
    pub restore: bool,
    pub hot: Option<Button>,
    pub pressed: Option<Button>,
}

/// The game's name and icon, drawn by Android at install (agent/src/io/pogue/home/Apps.java), so
/// any script comes out right and no fonts are needed here.
pub struct Art {
    pub icon: Picture,
    sizes: Vec<Size>,
}

/// Square, in Wayland's ARGB8888.
pub struct Picture {
    pub size: usize,
    pub pixels: Vec<u8>,
}

struct Size {
    scale: u32,
    icon: Picture,
    width: usize,
    height: usize,
    /// How much of each pixel the letters cover.
    text: Vec<u8>,
}

impl Art {
    /// "PBAR1", the icon, then for each scale: the scale in 120ths, its icon, its text.
    pub fn read(mut b: &[u8]) -> Option<Art> {
        fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
            let (a, rest) = b.split_at_checked(n)?;
            *b = rest;
            Some(a)
        }
        fn number(b: &mut &[u8]) -> Option<usize> {
            let n = u32::from_be_bytes(take(b, 4)?.try_into().ok()?);
            (n <= 8192).then_some(n as usize)
        }
        fn picture(b: &mut &[u8]) -> Option<Picture> {
            let size = number(b)?;
            // Android's order is red, green, blue; Wayland's the other way round.
            let pixels = take(b, size * size * 4)?.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
            Some(Picture { size, pixels })
        }
        if take(&mut b, 5)? != b"PBAR1" {
            return None;
        }
        let icon = picture(&mut b)?;
        let mut sizes = Vec::new();
        while !b.is_empty() {
            let scale = number(&mut b)? as u32;
            let icon = picture(&mut b)?;
            let (width, height) = (number(&mut b)?, number(&mut b)?);
            sizes.push(Size { scale, icon, width, height, text: take(&mut b, width * height)?.to_vec() });
        }
        (!sizes.is_empty()).then_some(Art { icon, sizes })
    }
}

pub fn scaled(v: i32, scale: u32) -> i32 {
    (v * scale as i32 + 60) / 120
}

fn buttons(menu: bool) -> &'static [Button] {
    &BUTTONS[!menu as usize..]
}

pub fn button_at(x: i32, y: i32, width: i32, menu: bool) -> Option<Button> {
    let buttons = buttons(menu);
    let from = width - BUTTON * buttons.len() as i32;
    if !(0..HEIGHT).contains(&y) || x < from || x >= width {
        return None;
    }
    Some(buttons[((x - from) / BUTTON) as usize])
}

type Rgb = [u8; 3];

fn mix(a: Rgb, b: Rgb, percent: u32) -> Rgb {
    std::array::from_fn(|i| ((a[i] as u32 * (100 - percent) + b[i] as u32 * percent) / 100) as u8)
}

struct Canvas<'a> {
    to: &'a mut [u8],
    size: (i32, i32),
    /// Rows that have slid out of sight above.
    hidden: i32,
}

impl Canvas<'_> {
    fn blend(&mut self, x: i32, y: i32, c: Rgb, cover: u32) {
        let y = y - self.hidden;
        if cover == 0 || x < 0 || y < 0 || x >= self.size.0 || y >= self.size.1 {
            return;
        }
        let at = ((y * self.size.0 + x) * 4) as usize;
        let p = &mut self.to[at..at + 4];
        for (i, v) in [c[2], c[1], c[0], 255].into_iter().enumerate() {
            p[i] = ((p[i] as u32 * (255 - cover) + v as u32 * cover + 127) / 255) as u8;
        }
    }
    fn fill(&mut self, from: (i32, i32), to: (i32, i32), c: Rgb) {
        for y in from.1..to.1 {
            for x in from.0..to.0 {
                self.blend(x, y, c, 255);
            }
        }
    }
    /// An outline, `t` thick on the inside.
    fn frame(&mut self, from: (i32, i32), to: (i32, i32), t: i32, c: Rgb) {
        self.fill(from, (to.0, from.1 + t), c);
        self.fill((from.0, to.1 - t), to, c);
        self.fill((from.0, from.1 + t), (from.0 + t, to.1 - t), c);
        self.fill((to.0 - t, from.1 + t), (to.0, to.1 - t), c);
    }
    /// Both diagonals of a square, smoothed.
    fn cross(&mut self, middle: (f32, f32), half: f32, thick: f32, c: Rgb) {
        let reach = (half + thick) as i32 + 1;
        let (mx, my) = (middle.0 as i32, middle.1 as i32);
        for y in my - reach..=my + reach {
            for x in mx - reach..=mx + reach {
                let (dx, dy) = (x as f32 + 0.5 - middle.0, y as f32 + 0.5 - middle.1);
                let off = (dx - dy).abs().min((dx + dy).abs()) / std::f32::consts::SQRT_2;
                let line = (thick / 2.0 + 0.5 - off).clamp(0.0, 1.0);
                let end = (half + 0.5 - dx.abs().max(dy.abs())).clamp(0.0, 1.0);
                self.blend(x, y, c, (line * end * 255.0) as u32);
            }
        }
    }
}

/// Draws the bar, of which the bottom `shown` pixels have slid into view, at the top of `to`.
pub fn draw(to: &mut [u8], size: (i32, i32), scale: u32, shown: i32, look: &Look, art: Option<&Art>) {
    to.fill(0);
    let s = |v: i32| scaled(v, scale);
    let (width, height) = size;
    let mut c = Canvas { to, size, hidden: height - s(shown) };
    let back: Rgb = if look.dark { [32; 3] } else { [243; 3] };
    let text: Rgb = match (look.inactive, look.dark) {
        (true, true) => [150; 3],
        (true, false) => [128; 3],
        (false, true) => [255; 3],
        (false, false) => [0; 3],
    };
    c.fill((0, 0), (width, height), back);

    let all = buttons(look.menu);
    let buttons = width - s(BUTTON * all.len() as i32);
    if let Some(art) = art {
        let a = art.sizes.iter().min_by_key(|a| a.scale.abs_diff(scale)).unwrap();
        let (x0, y0) = (s(8), (height - a.icon.size as i32) / 2);
        for (n, p) in a.icon.pixels.chunks_exact(4).enumerate() {
            let (x, y) = (x0 + (n % a.icon.size) as i32, y0 + (n / a.icon.size) as i32);
            // (its colours are already less by its alpha)
            if p[3] > 0 && x < buttons {
                let alpha = p[3] as u32;
                let full = |v: u8| (v as u32 * 255 / alpha).min(255) as u8;
                c.blend(x, y, [full(p[2]), full(p[1]), full(p[0])], alpha);
            }
        }
        let (x0, y0) = (s(8 + ICON + 8), (height - a.height as i32) / 2);
        // A name too long for the bar fades out.
        let (end, fade) = (buttons - s(8), s(24).max(1));
        let long = x0 + a.width as i32 > end;
        for (n, cover) in a.text.iter().enumerate().filter(|(_, v)| **v > 0) {
            let (x, y) = (x0 + (n % a.width) as i32, y0 + (n / a.width) as i32);
            let left = if long { ((end - x) * 255 / fade).clamp(0, 255) as u32 } else { 255 };
            c.blend(x, y, text, *cover as u32 * left / 255);
        }
    }

    let line = s(1).max(1);
    for (n, button) in all.iter().copied().enumerate() {
        let from = width - s(BUTTON * (all.len() - n) as i32);
        let to = width - s(BUTTON * (all.len() - 1 - n) as i32);
        let close = button == Button::Close;
        let hot = look.hot == Some(button);
        let mut glyph = text;
        if hot {
            let fill = match (look.pressed == Some(button), close) {
                (true, true) => [200, 80, 70],
                (false, true) => [196, 43, 28],
                (true, false) => mix(back, text, 22),
                (false, false) => mix(back, text, 12),
            };
            c.fill((from, 0), (to, height), fill);
            if close {
                glyph = [255; 3];
            }
        }
        let (cx, cy) = ((from + to) / 2, height / 2);
        match button {
            Button::Menu => {
                for y in [cy - s(4), cy, cy + s(4)] {
                    c.fill((cx - s(5), y), (cx + s(6), y + line), glyph);
                }
            }
            Button::Minimize => c.fill((cx - s(5), cy), (cx + s(6), cy + line), glyph),
            Button::Fullscreen if look.restore => {
                c.frame((cx - s(2), cy - s(5)), (cx + s(6), cy + s(3)), line, glyph);
                // The front square hides the back one's corner.
                let under = if hot { mix(back, text, if look.pressed == Some(button) { 22 } else { 12 }) } else { back };
                c.fill((cx - s(5), cy - s(2)), (cx + s(3), cy + s(6)), under);
                c.frame((cx - s(5), cy - s(2)), (cx + s(3), cy + s(6)), line, glyph);
            }
            Button::Fullscreen => c.frame((cx - s(5), cy - s(5)), (cx + s(6), cy + s(6)), line, glyph),
            Button::Close => {
                let half = s(5) as f32 + line as f32 / 2.0;
                c.cross((cx as f32 + line as f32 / 2.0, cy as f32 + line as f32 / 2.0), half, line as f32, glyph);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons() {
        assert_eq!(button_at(1279, 0, 1280, false), Some(Button::Close));
        assert_eq!(button_at(1280 - 47, 10, 1280, true), Some(Button::Fullscreen));
        assert_eq!(button_at(1280 - 138, 10, 1280, true), Some(Button::Minimize));
        assert_eq!(button_at(1280 - 139, 10, 1280, false), None);
        assert_eq!(button_at(1280 - 139, 10, 1280, true), Some(Button::Menu));
        assert_eq!(button_at(1279, 32, 1280, true), None);
    }

    #[test]
    fn slides_from_the_top() {
        let mut to = vec![9; 300 * 32 * 4];
        draw(&mut to, (300, 32), 120, 8, &Look { dark: true, ..Look::default() }, None);
        assert_eq!(to[0..4], [32, 32, 32, 255]);
        assert_eq!(to[300 * 8 * 4..][..4], [0; 4]);
    }

    #[test]
    fn broken_art() {
        assert!(Art::read(b"PBAR1").is_none());
        assert!(Art::read(b"PBAR1\0\0\0\x01abcd").is_none());
        assert!(Art::read(b"PBAR1\0\0\0\x01abcd\0\0\0\x78\0\0\0\0\0\0\0\x02\0\0\0\x01ab").is_some());
        assert!(Art::read(b"PBAR1\0\0\0\x01abcd\0\0\0\x78\0\0\0\0\0\0\0\x02\0\0\0\x01a").is_none());
    }
}
