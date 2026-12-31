//! Draws what Android calls a drawable, as far as pictures of games go: layered icons, drawings made of paths, and PNG, WebP
//! and JPEG files. What this doesn't know is an error, and the next best of a game's pictures is taken.

use crate::icon::{Content, Element, Game, Value, REFERENCE, TEXT};
use anyhow::{bail, Context, Result};
use std::io::Cursor;
pub use tiny_skia::Pixmap;
use tiny_skia::{Color, FillRule, FilterQuality, GradientStop, IntSize, LineCap, LineJoin, LinearGradient, Mask, Paint, Path, PathBuilder, PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode, Stroke, Transform};

/// The largest picture that is read, in pixels each way.
const LARGEST: u32 = 4096;
/// Drawables in drawables, and numbers that stand for other numbers.
const DEEP: u32 = 12;
/// Drawables and paths in an icon, all together. Real ones have some dozens.
const PARTS: u32 = 5000;
/// Further from the picture than this, in pixels, nothing is drawn.
const FAR: f32 = 16000.0;

/// Android's numbers for the attributes.
mod a {
    pub const DRAWABLE: u32 = 0x0101_0199;
    pub const SRC: u32 = 0x0101_0119;
    pub const COLOR: u32 = 0x0101_01a5;
    pub const WIDTH: u32 = 0x0101_0159;
    pub const HEIGHT: u32 = 0x0101_0155;
    pub const VIEWPORT_WIDTH: u32 = 0x0101_0402;
    pub const VIEWPORT_HEIGHT: u32 = 0x0101_0403;
    pub const ALPHA: u32 = 0x0101_031f;
    pub const TINT: u32 = 0x0101_0121;
    pub const PATH_DATA: u32 = 0x0101_0405;
    pub const FILL_COLOR: u32 = 0x0101_0404;
    pub const FILL_ALPHA: u32 = 0x0101_04cc;
    pub const FILL_TYPE: u32 = 0x0101_051e;
    pub const STROKE_COLOR: u32 = 0x0101_0406;
    pub const STROKE_WIDTH: u32 = 0x0101_0407;
    pub const STROKE_ALPHA: u32 = 0x0101_04cb;
    pub const STROKE_CAP: u32 = 0x0101_040b;
    pub const STROKE_JOIN: u32 = 0x0101_040c;
    pub const STROKE_MITER: u32 = 0x0101_040d;
    pub const ROTATION: u32 = 0x0101_0326;
    pub const PIVOT_X: u32 = 0x0101_01b5;
    pub const PIVOT_Y: u32 = 0x0101_01b6;
    pub const SCALE_X: u32 = 0x0101_0324;
    pub const SCALE_Y: u32 = 0x0101_0325;
    pub const TRANSLATE_X: u32 = 0x0101_045a;
    pub const TRANSLATE_Y: u32 = 0x0101_045b;
    pub const START_X: u32 = 0x0101_0510;
    pub const START_Y: u32 = 0x0101_0511;
    pub const END_X: u32 = 0x0101_0512;
    pub const END_Y: u32 = 0x0101_0513;
    pub const CENTER_X: u32 = 0x0101_01a2;
    pub const CENTER_Y: u32 = 0x0101_01a3;
    pub const RADIUS_OF_GRADIENT: u32 = 0x0101_01a4;
    pub const TYPE: u32 = 0x0101_01a1;
    pub const START_COLOR: u32 = 0x0101_019d;
    pub const CENTER_COLOR: u32 = 0x0101_020b;
    pub const END_COLOR: u32 = 0x0101_019e;
    pub const OFFSET: u32 = 0x0101_0514;
    pub const TILE_MODE: u32 = 0x0101_0201;
    pub const ANGLE: u32 = 0x0101_01a0;
    pub const INSET: u32 = 0x0101_04b5;
    pub const INSETS: [u32; 4] = [0x0101_01b7, 0x0101_01b9, 0x0101_01b8, 0x0101_01ba];
    pub const SIDES: [u32; 4] = [0x0101_01ad, 0x0101_01ae, 0x0101_01af, 0x0101_01b0];
    pub const SHAPE: u32 = 0x0101_019a;
    pub const RADIUS: u32 = 0x0101_01a8;
    pub const CORNERS: [u32; 4] = [0x0101_01a9, 0x0101_01aa, 0x0101_01ac, 0x0101_01ab];
    pub const GRAVITY: u32 = 0x0101_00af;
    pub const FROM_DEGREES: u32 = 0x0101_01b3;
    pub const MIN_LEVEL: u32 = 0x0101_01b1;
    pub const MAX_LEVEL: u32 = 0x0101_01b2;
}

/// The icon as Android's launchers show it, with the corners waydroid-pogue gives it in a title bar and on the desktop.
pub fn draw(game: &mut Game, icon: &Value, size: u32) -> Result<Pixmap> {
    let mut to = Pixmap::new(size, size).context("size")?;
    let all = Rect::from_xywh(0.0, 0.0, size as f32, size as f32).context("size")?;
    let mut d = Drawing { game, parts: PARTS, natural: None, point: size as f32 / 48.0 };
    d.drawable(icon, &mut to, all, 0)?;
    if to.pixels().iter().all(|p| p.alpha() == 0) {
        bail!("the picture is empty");
    }
    // (a small picture stays as it is: a file manager knows better how to show it larger)
    match d.natural {
        Some((w, h)) if w.max(h) < size => {
            let k = w.max(h);
            Ok(resized(&to, k, k))
        }
        _ => Ok(to),
    }
}

struct Drawing<'a> {
    game: &'a mut Game,
    parts: u32,
    /// How many pixels one of Android's own points is, in which lengths are. An icon is 48 of them wide.
    point: f32,
    /// The size of the picture, where the icon is only that.
    natural: Option<(u32, u32)>,
}

impl Drawing<'_> {
    fn drawable(&mut self, v: &Value, to: &mut Pixmap, r: Rect, deep: u32) -> Result<()> {
        if deep > DEEP {
            bail!("too many drawables in each other");
        }
        self.parts = self.parts.checked_sub(1).context("too many drawables")?;
        if let Some(c) = plain_color(v) {
            fill(to, r, c);
            return Ok(());
        }
        if REFERENCE.contains(&v.kind) {
            let mut why = None;
            for v in self.game.values(v.data) {
                // (what was drawn before one failed has to go)
                let before = to.clone();
                match self.drawable(&v, to, r, deep + 1) {
                    Ok(()) => return Ok(()),
                    Err(e) => why = why.or(Some(e)),
                }
                *to = before;
            }
            return Err(why.unwrap_or_else(|| anyhow::anyhow!("no drawable {:#x}", v.data)));
        }
        let Some(name) = v.text.as_ref().filter(|_| v.kind == TEXT) else { bail!("a drawable of kind {}", v.kind) };
        match self.game.file(name)? {
            Content::Drawing(e) => self.element(&e, to, r, deep + 1),
            Content::Picture(b) => {
                let p = picture(&b)?;
                if deep <= 1 {
                    self.natural = Some((p.width(), p.height()));
                }
                place(&p, to, r);
                Ok(())
            }
        }
    }

    fn element(&mut self, e: &Element, to: &mut Pixmap, r: Rect, deep: u32) -> Result<()> {
        if deep > DEEP {
            bail!("too many drawables in each other");
        }
        let point = self.point;
        match e.name.as_str() {
            "adaptive-icon" => {
                // Its layers reach past what is shown by a quarter on each side.
                let more = r.width() / 4.0;
                let wide = Rect::from_ltrb(r.left() - more, r.top() - more, r.right() + more, r.bottom() + more).context("size")?;
                let mut layers = Pixmap::new(to.width(), to.height()).context("size")?;
                // What is seen of the layers is 72 points wide.
                self.point = r.width() / 72.0;
                let mut any = false;
                for name in ["background", "foreground"] {
                    if let Some(layer) = e.inside.iter().find(|i| i.name == name) {
                        self.inside(layer, &mut layers, wide, deep)?;
                        any = true;
                    }
                }
                if !any {
                    bail!("an icon without layers");
                }
                self.point = point;
                layers.apply_mask(&mask(to, &rounded(r, r.width() * 0.2)?, Transform::identity(), FillRule::Winding)?);
                over(&layers, to, 1.0);
                Ok(())
            }
            "vector" => self.vector(e, to, r),
            "bitmap" | "nine-patch" => {
                let mut own = Pixmap::new(to.width(), to.height()).context("size")?;
                let src = e.get(a::SRC).context("a bitmap without a picture")?;
                let gravity = e.get(a::GRAVITY).map_or(0x77, |v| v.data);
                if e.name == "bitmap" && gravity & 0x77 != 0x77 {
                    self.in_its_size(src, gravity, &mut own, r)?;
                } else {
                    self.drawable(src, &mut own, r, deep + 1)?;
                }
                self.tint(e, &mut own)?;
                over(&own, to, number(e.get(a::ALPHA)).unwrap_or(1.0));
                Ok(())
            }
            "color" => {
                let c = self.color(e.get(a::COLOR).context("no colour")?, 0)?;
                fill(to, r, c);
                Ok(())
            }
            "inset" => {
                let each = e.get(a::INSET);
                let by = a::INSETS.map(|side| length(e.get(side).or(each), point, r.width()));
                // (nothing is seen of what has no room left)
                within(r, by).map_or(Ok(()), |r| self.inside(e, to, r, deep))
            }
            "layer-list" | "transition" => {
                for item in e.inside.iter().filter(|i| i.name == "item") {
                    let by = a::SIDES.map(|side| length(item.get(side), point, r.width()));
                    let Ok(r) = within(r, by) else { continue };
                    let own = |id: u32| item.get(id).map(|v| length(Some(v), point, 0.0)).filter(|l| *l > 0.0);
                    let r = aligned(r, own(a::WIDTH), own(a::HEIGHT), item.get(a::GRAVITY).map_or(0x33, |v| v.data))?;
                    self.inside(item, to, r, deep)?;
                }
                Ok(())
            }
            // the one for when nothing else applies comes last
            "selector" => self.inside(e.inside.last().context("an empty list")?, to, r, deep),
            "level-list" => {
                let level = |i: &Element, id| i.get(id).map_or(0, |v| v.data as i32);
                let first = e.inside.iter().find(|i| level(i, a::MIN_LEVEL) <= 0 && level(i, a::MAX_LEVEL) >= 0);
                self.inside(first.context("an empty list")?, to, r, deep)
            }
            "animated-vector" | "animated-rotate" => self.inside(e, to, r, deep),
            "rotate" => {
                let mut own = Pixmap::new(to.width(), to.height()).context("size")?;
                self.inside(e, &mut own, r, deep)?;
                let middle = |id, all: f32| share(e.get(id), all).unwrap_or(all / 2.0);
                let (x, y) = (r.left() + middle(a::PIVOT_X, r.width()), r.top() + middle(a::PIVOT_Y, r.height()));
                let turn = Transform::from_rotate_at(number(e.get(a::FROM_DEGREES)).unwrap_or(0.0), x, y);
                let paint = PixmapPaint { quality: FilterQuality::Bilinear, ..PixmapPaint::default() };
                to.draw_pixmap(0, 0, own.as_ref(), &paint, turn, None);
                Ok(())
            }
            // (they show as much as their level says, which is 0)
            "scale" | "clip" => Ok(()),
            "shape" => self.shape(e, to, r, point),
            other => bail!("a drawable that isn't known: {other}"),
        }
    }

    /// The drawable an element names, or holds.
    fn inside(&mut self, e: &Element, to: &mut Pixmap, r: Rect, deep: u32) -> Result<()> {
        if let Some(v) = e.get(a::DRAWABLE) {
            return self.drawable(&v.clone(), to, r, deep + 1);
        }
        self.element(e.inside.first().context("nothing to draw")?, to, r, deep + 1)
    }

    /// A picture as large as it is, for a screen like the one it was made for.
    fn in_its_size(&mut self, v: &Value, gravity: u32, to: &mut Pixmap, r: Rect) -> Result<()> {
        for v in if REFERENCE.contains(&v.kind) { self.game.values(v.data) } else { vec![v.clone()] } {
            let Some(Ok(Content::Picture(b))) = v.text.as_ref().map(|n| self.game.file(n)) else { continue };
            let Ok(p) = picture(&b) else { continue };
            let each = 160.0 / if v.density == 0 { 160.0 } else { v.density as f32 } * self.point;
            // (what is larger than its place is seen in part; an icon seldom has that, and all of it is shown)
            let (w, h) = (p.width() as f32 * each, p.height() as f32 * each);
            let fit = (r.width() / w).min(r.height() / h).min(1.0);
            place(&p, to, aligned(r, Some(w * fit), Some(h * fit), gravity)?);
            return Ok(());
        }
        bail!("a bitmap without a picture")
    }

    fn color(&mut self, v: &Value, deep: u32) -> Result<Color> {
        if let Some(c) = plain_color(v) {
            return Ok(c);
        }
        if deep > DEEP {
            bail!("too many colours in each other");
        }
        if REFERENCE.contains(&v.kind) {
            let v = self.game.values(v.data).into_iter().next().with_context(|| format!("no colour {:#x}", v.data))?;
            return self.color(&v, deep + 1);
        }
        let Some(Content::Drawing(e)) = v.text.as_ref().map(|n| self.game.file(n)).transpose()? else { bail!("a colour of kind {}", v.kind) };
        if e.name != "selector" {
            bail!("a colour that isn't known: {}", e.name);
        }
        let item = e.inside.last().context("an empty list")?;
        let mut c = self.color(item.get(a::COLOR).context("no colour")?, deep + 1)?;
        c.apply_opacity(number(item.get(a::ALPHA)).unwrap_or(1.0).clamp(0.0, 1.0));
        Ok(c)
    }

    fn tint(&mut self, e: &Element, p: &mut Pixmap) -> Result<()> {
        if let Some(v) = e.get(a::TINT) {
            let c = self.color(&v.clone(), 0)?;
            let mut flat = Pixmap::new(p.width(), p.height()).context("size")?;
            flat.fill(c);
            flat.apply_mask(&Mask::from_pixmap(p.as_ref(), tiny_skia::MaskType::Alpha));
            *p = flat;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Drawings made of paths

    fn vector(&mut self, e: &Element, to: &mut Pixmap, r: Rect) -> Result<()> {
        let size = |id| number(e.get(id)).filter(|n| *n > 0.0).context("a drawing without a size");
        let (w, h) = (size(a::VIEWPORT_WIDTH)?, size(a::VIEWPORT_HEIGHT)?);
        let ts = Transform::from_row(r.width() / w, 0.0, 0.0, r.height() / h, r.left(), r.top());
        let mut own = Pixmap::new(to.width(), to.height()).context("size")?;
        // (a drawing ends where its view does)
        let clip = mask(to, &PathBuilder::from_rect(r), Transform::identity(), FillRule::Winding)?;
        self.group(e, &mut own, ts, &clip)?;
        self.tint(e, &mut own)?;
        over(&own, to, number(e.get(a::ALPHA)).unwrap_or(1.0));
        Ok(())
    }

    fn group(&mut self, e: &Element, to: &mut Pixmap, ts: Transform, clip: &Mask) -> Result<()> {
        // What a clip-path leaves out, it leaves out of all that follow it in the group.
        let mut own: Option<Mask> = None;
        for i in &e.inside {
            let n = |id, or| number(i.get(id)).unwrap_or(or);
            let clip = own.as_ref().unwrap_or(clip);
            match i.name.as_str() {
                "group" => {
                    let (px, py) = (n(a::PIVOT_X, 0.0), n(a::PIVOT_Y, 0.0));
                    let at = Transform::from_translate(-px, -py)
                        .post_scale(n(a::SCALE_X, 1.0), n(a::SCALE_Y, 1.0))
                        .post_concat(Transform::from_rotate(n(a::ROTATION, 0.0)))
                        .post_translate(n(a::TRANSLATE_X, 0.0) + px, n(a::TRANSLATE_Y, 0.0) + py);
                    self.group(i, to, at.post_concat(ts), clip)?;
                }
                "clip-path" => {
                    if let Some(p) = self.path(i)?.filter(|p| near(p, ts)) {
                        let mut m = clip.clone();
                        m.intersect_path(&p, FillRule::Winding, true, ts);
                        own = Some(m);
                    }
                }
                "path" => {
                    let Some(p) = self.path(i)? else { continue };
                    if let Some(v) = i.get(a::FILL_COLOR) {
                        if let Some(shader) = self.paint(&v.clone(), n(a::FILL_ALPHA, 1.0))? {
                            let rule = if i.get(a::FILL_TYPE).is_some_and(|v| v.data == 1) { FillRule::EvenOdd } else { FillRule::Winding };
                            fill_path(to, &p, shader, rule, ts, Some(clip));
                        }
                    }
                    if let (Some(v), width) = (i.get(a::STROKE_COLOR), n(a::STROKE_WIDTH, 0.0)) {
                        if let (true, Some(shader)) = (width > 0.0, self.paint(&v.clone(), n(a::STROKE_ALPHA, 1.0))?) {
                            let which = |id| i.get(id).map_or(0, |v| v.data);
                            let stroke = Stroke {
                                width,
                                miter_limit: n(a::STROKE_MITER, 4.0).max(1.0),
                                line_cap: [LineCap::Butt, LineCap::Round, LineCap::Square][which(a::STROKE_CAP).min(2) as usize],
                                line_join: [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][which(a::STROKE_JOIN).min(2) as usize],
                                dash: None,
                            };
                            stroke_path(to, &p, shader, &stroke, ts, Some(clip));
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn path(&mut self, e: &Element) -> Result<Option<Path>> {
        self.parts = self.parts.checked_sub(1).context("too many paths")?;
        let Some(mut v) = e.get(a::PATH_DATA).cloned() else { return Ok(None) };
        if REFERENCE.contains(&v.kind) {
            v = self.game.values(v.data).into_iter().next().context("a path that isn't there")?;
        }
        Ok(path(v.text.as_deref().unwrap_or_default()))
    }

    /// A colour or a gradient. None: nothing to be seen.
    fn paint(&mut self, v: &Value, alpha: f32) -> Result<Option<Shader<'static>>> {
        let alpha = alpha.clamp(0.0, 1.0);
        if let Some(e) = self.gradient(v)? {
            let mut s = self.gradient_shader(&e)?;
            s.apply_opacity(alpha);
            return Ok(Some(s));
        }
        let mut c = self.color(v, 0)?;
        c.apply_opacity(alpha);
        Ok((c.alpha() > 0.0).then_some(Shader::SolidColor(c)))
    }

    fn gradient(&mut self, v: &Value) -> Result<Option<Element>> {
        let mut v = v.clone();
        for _ in 0..DEEP {
            if REFERENCE.contains(&v.kind) {
                match self.game.values(v.data).into_iter().next() {
                    Some(next) => v = next,
                    None => return Ok(None),
                }
            }
        }
        match v.text.as_ref().filter(|t| t.ends_with(".xml")).map(|t| self.game.file(t)).transpose()? {
            Some(Content::Drawing(e)) if e.name == "gradient" => Ok(Some(e)),
            _ => Ok(None),
        }
    }

    fn gradient_shader(&mut self, e: &Element) -> Result<Shader<'static>> {
        let stops = self.stops(e)?;
        let n = |id| number(e.get(id)).unwrap_or(0.0);
        let mode = match e.get(a::TILE_MODE).map(|v| v.data) {
            Some(1) => SpreadMode::Repeat,
            Some(2) => SpreadMode::Reflect,
            _ => SpreadMode::Pad,
        };
        let middle = Point::from_xy(n(a::CENTER_X), n(a::CENTER_Y));
        gradient(
            e.get(a::TYPE).map_or(0, |v| v.data),
            [Point::from_xy(n(a::START_X), n(a::START_Y)), Point::from_xy(n(a::END_X), n(a::END_Y))],
            (middle, n(a::RADIUS_OF_GRADIENT)),
            stops,
            mode,
        )
    }

    fn stops(&mut self, e: &Element) -> Result<Vec<(f32, Color)>> {
        let mut stops = Vec::new();
        for i in e.inside.iter().filter(|i| i.name == "item") {
            let c = self.color(&i.get(a::COLOR).context("no colour")?.clone(), 0)?;
            stops.push((number(i.get(a::OFFSET)).unwrap_or(0.0), c));
        }
        if stops.is_empty() {
            let at: &[(u32, f32)] = if e.get(a::CENTER_COLOR).is_some() {
                &[(a::START_COLOR, 0.0), (a::CENTER_COLOR, 0.5), (a::END_COLOR, 1.0)]
            } else {
                &[(a::START_COLOR, 0.0), (a::END_COLOR, 1.0)]
            };
            for (id, at) in at {
                let c = e.get(*id).cloned().map_or(Ok(Color::TRANSPARENT), |v| self.color(&v, 0))?;
                stops.push((*at, c));
            }
        }
        Ok(stops)
    }

    // -----------------------------------------------------------------------------------

    /// A rectangle or an oval in one colour, or with a gradient.
    fn shape(&mut self, e: &Element, to: &mut Pixmap, r: Rect, point: f32) -> Result<()> {
        let part = |name: &str| e.inside.iter().find(|i| i.name == name);
        // The stroke is inside the edge, and the filling ends in its middle.
        let width = length(part("stroke").and_then(|s| s.get(a::WIDTH)), point, r.width()).max(0.0);
        let r = within(r, [width / 2.0; 4])?;
        let path = match e.get(a::SHAPE).map_or(0, |v| v.data) {
            0 => {
                let c = part("corners");
                let all = c.and_then(|c| c.get(a::RADIUS));
                corners(r, a::CORNERS.map(|id| length(c.and_then(|c| c.get(id)).or(all), point, r.width())))?
            }
            1 => PathBuilder::from_oval(r).context("size")?,
            _ => bail!("a line or a ring"),
        };
        let shader = if let Some(g) = part("gradient") {
            let stops = self.stops(g)?;
            let turn = number(g.get(a::ANGLE)).unwrap_or(0.0).to_radians();
            let (x, y) = (r.left() + r.width() / 2.0, r.top() + r.height() / 2.0);
            let (dx, dy) = (turn.cos(), -turn.sin());
            // as far as the corner it points to
            let far = (dx * r.width() / 2.0).abs() + (dy * r.height() / 2.0).abs();
            let line = [Point::from_xy(x - dx * far, y - dy * far), Point::from_xy(x + dx * far, y + dy * far)];
            let radius = length(g.get(a::RADIUS_OF_GRADIENT), point, r.width());
            let at = |id, all: f32| share(g.get(id), all).unwrap_or(all / 2.0);
            let middle = Point::from_xy(r.left() + at(a::CENTER_X, r.width()), r.top() + at(a::CENTER_Y, r.height()));
            Some(gradient(g.get(a::TYPE).map_or(0, |v| v.data), line, (middle, radius), stops, SpreadMode::Pad)?)
        } else if let Some(v) = part("solid").and_then(|s| s.get(a::COLOR)) {
            Some(Shader::SolidColor(self.color(&v.clone(), 0)?))
        } else {
            None
        };
        if let Some(shader) = shader {
            fill_path(to, &path, shader, FillRule::Winding, Transform::identity(), None);
        }
        if let Some(s) = part("stroke") {
            if let (true, Some(v)) = (width > 0.0, s.get(a::COLOR)) {
                let shader = Shader::SolidColor(self.color(&v.clone(), 0)?);
                stroke_path(to, &path, shader, &Stroke { width, ..Stroke::default() }, Transform::identity(), None);
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------
// What values mean

fn plain_color(v: &Value) -> Option<Color> {
    let argb = match (v.kind, v.data) {
        (0x1c..=0x1f, c) => c,
        // Android's own white, black and nothing, which every game may name
        (k, 0x0106_000b) if REFERENCE.contains(&k) => 0xffff_ffff,
        (k, 0x0106_000c) if REFERENCE.contains(&k) => 0xff00_0000,
        (k, 0x0106_000d) if REFERENCE.contains(&k) => 0,
        _ => return None,
    };
    let [alpha, r, g, b] = argb.to_be_bytes();
    Some(Color::from_rgba8(r, g, b, alpha))
}

fn number(v: Option<&Value>) -> Option<f32> {
    let v = v?;
    match v.kind {
        0x04 => Some(f32::from_bits(v.data)),
        0x05 | 0x06 => Some(complex(v.data)),
        0x10 | 0x11 => Some(v.data as i32 as f32),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

/// 24 bits of a number, and where its point is.
fn complex(data: u32) -> f32 {
    let shift = [8, 15, 23, 31][(data >> 4 & 3) as usize];
    ((data & 0xffff_ff00) as i32 as f64 / (1u64 << shift) as f64) as f32
}

/// `all`: what a share of the whole is a share of.
fn length(v: Option<&Value>, point: f32, all: f32) -> f32 {
    match (number(v), v.map(|v| (v.kind, v.data & 0xf))) {
        (Some(n), Some((0x06, _))) => n * all,
        // (pixels: taken as those of the usual large size)
        (Some(n), Some((0x05, 0))) => n / 4.0 * point,
        (Some(n), _) => n * point,
        _ => 0.0,
    }
}

/// Where something is in what is `all` wide: a share of that (0.5 or 50%).
fn share(v: Option<&Value>, all: f32) -> Option<f32> {
    number(v).map(|n| n * all)
}

/// Something of a size of its own in a place, as Android's bits for gravity say.
fn aligned(r: Rect, w: Option<f32>, h: Option<f32>, gravity: u32) -> Result<Rect> {
    let axis = |all: f32, own: Option<f32>, bits: u32| match (own, bits & 7) {
        (None, _) | (_, 7) => (0.0, all),
        (Some(n), 3) => (0.0, n),
        (Some(n), 5) => (all - n, n),
        (Some(n), _) => ((all - n) / 2.0, n),
    };
    let ((x, w), (y, h)) = (axis(r.width(), w, gravity), axis(r.height(), h, gravity >> 4));
    Rect::from_xywh(r.left() + x, r.top() + y, w, h).context("size")
}

fn within(r: Rect, [left, top, right, bottom]: [f32; 4]) -> Result<Rect> {
    Rect::from_ltrb(r.left() + left, r.top() + top, r.right() - right, r.bottom() - bottom).context("nothing is left to draw in")
}

/// What Android writes paths in, which is SVG's way.
pub fn path(d: &str) -> Option<Path> {
    let b = d.as_bytes();
    let mut at = 0;
    let mut p = PathBuilder::new();
    let (mut x, mut y, mut from) = (0.0f32, 0.0f32, (0.0f32, 0.0f32));
    // the last curve's second point, for the short forms
    let mut last: Option<(bool, f32, f32)> = None;
    let mut open = false;
    let mut command = 0u8;
    loop {
        while b.get(at).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') {
            at += 1;
        }
        let Some(&c) = b.get(at) else { break };
        if c.is_ascii_alphabetic() {
            command = c;
            at += 1;
        } else if matches!(command, 0 | b'z' | b'Z') {
            break;
        }
        let count = match command.to_ascii_uppercase() {
            b'M' | b'L' | b'T' => 2,
            b'H' | b'V' => 1,
            b'C' => 6,
            b'S' | b'Q' => 4,
            b'A' => 7,
            b'Z' => 0,
            _ => break,
        };
        let mut n = [0.0f32; 7];
        let arc = count == 7;
        if !(0..count).all(|i| read(b, &mut at, arc && (i == 3 || i == 4)).map(|v| n[i] = v).is_some()) {
            break;
        }
        let relative = command.is_ascii_lowercase();
        let (ox, oy) = if relative { (x, y) } else { (0.0, 0.0) };
        if command.to_ascii_uppercase() != b'M' && !open {
            p.move_to(x, y);
            open = true;
        }
        let before = last.take();
        let mirrored = |cubic: bool| match before {
            Some((c, a, b)) if c == cubic => (2.0 * x - a, 2.0 * y - b),
            _ => (x, y),
        };
        match command.to_ascii_uppercase() {
            b'M' => {
                (x, y) = (n[0] + ox, n[1] + oy);
                p.move_to(x, y);
                (from, open) = ((x, y), true);
                // more pairs are lines
                command = if relative { b'l' } else { b'L' };
            }
            b'L' => {
                (x, y) = (n[0] + ox, n[1] + oy);
                p.line_to(x, y);
            }
            b'H' => {
                x = n[0] + ox;
                p.line_to(x, y);
            }
            b'V' => {
                y = n[0] + oy;
                p.line_to(x, y);
            }
            b'C' | b'S' => {
                let short = command.eq_ignore_ascii_case(&b's');
                let (x1, y1) = if short { mirrored(true) } else { (n[0] + ox, n[1] + oy) };
                let r = if short { &n[..4] } else { &n[2..6] };
                let (x2, y2) = (r[0] + ox, r[1] + oy);
                (x, y) = (r[2] + ox, r[3] + oy);
                p.cubic_to(x1, y1, x2, y2, x, y);
                last = Some((true, x2, y2));
            }
            b'Q' | b'T' => {
                let short = command.eq_ignore_ascii_case(&b't');
                let (x1, y1) = if short { mirrored(false) } else { (n[0] + ox, n[1] + oy) };
                let r = if short { &n[..2] } else { &n[2..4] };
                (x, y) = (r[0] + ox, r[1] + oy);
                p.quad_to(x1, y1, x, y);
                last = Some((false, x1, y1));
            }
            b'A' => {
                let to = (n[5] + ox, n[6] + oy);
                arc_to(&mut p, (x, y), (n[0], n[1]), n[2], n[3] != 0.0, n[4] != 0.0, to);
                (x, y) = to;
            }
            _ => {
                p.close();
                (x, y) = from;
                open = false;
            }
        }
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
    }
    p.finish()
}

/// `flag`: a single 0 or 1, which may have the next number right behind it.
fn read(b: &[u8], at: &mut usize, flag: bool) -> Option<f32> {
    while b.get(*at).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') {
        *at += 1;
    }
    let start = *at;
    if flag {
        *at += 1;
        return match b.get(start)? {
            b'0' => Some(0.0),
            b'1' => Some(1.0),
            _ => None,
        };
    }
    let (mut dot, mut power) = (false, false);
    while let Some(c) = b.get(*at) {
        match c {
            b'0'..=b'9' => {}
            b'+' | b'-' if *at == start || matches!(b[*at - 1], b'e' | b'E') => {}
            b'.' if !dot && !power => dot = true,
            b'e' | b'E' if !power && *at > start => power = true,
            _ => break,
        }
        *at += 1;
    }
    std::str::from_utf8(&b[start..*at]).ok()?.parse().ok().filter(|n: &f32| n.is_finite())
}

/// By way of its middle, as in the notes on elliptical arcs in SVG's specification.
fn arc_to(p: &mut PathBuilder, from: (f32, f32), radii: (f32, f32), turn: f32, large: bool, sweep: bool, to: (f32, f32)) {
    use std::f64::consts::PI;
    let (x0, y0, x1, y1) = (from.0 as f64, from.1 as f64, to.0 as f64, to.1 as f64);
    let (mut rx, mut ry) = (radii.0.abs() as f64, radii.1.abs() as f64);
    if rx < 1e-9 || ry < 1e-9 || from == to {
        p.line_to(to.0, to.1);
        return;
    }
    let (sin, cos) = (turn as f64).to_radians().sin_cos();
    let (dx, dy) = ((x0 - x1) / 2.0, (y0 - y1) / 2.0);
    let (u, v) = (cos * dx + sin * dy, cos * dy - sin * dx);
    // too small to reach: as large as they have to be
    let short = (u / rx).powi(2) + (v / ry).powi(2);
    if short > 1.0 {
        rx *= short.sqrt();
        ry *= short.sqrt();
    }
    let under = (rx * v).powi(2) + (ry * u).powi(2);
    let k = (((rx * ry).powi(2) - under).max(0.0) / under).sqrt() * if large == sweep { -1.0 } else { 1.0 };
    let (cu, cv) = (k * rx * v / ry, -k * ry * u / rx);
    let (cx, cy) = (cos * cu - sin * cv + (x0 + x1) / 2.0, sin * cu + cos * cv + (y0 + y1) / 2.0);
    let first = ((v - cv) / ry).atan2((u - cu) / rx);
    let mut all = ((-v - cv) / ry).atan2((-u - cu) / rx) - first;
    if sweep && all < 0.0 {
        all += 2.0 * PI;
    } else if !sweep && all > 0.0 {
        all -= 2.0 * PI;
    }
    let steps = (all.abs() / (PI / 2.0) - 1e-6).ceil().clamp(1.0, 4.0);
    let each = all / steps;
    let pull = 4.0 / 3.0 * (each / 4.0).tan();
    let at = |u: f64, v: f64| ((cx + cos * rx * u - sin * ry * v) as f32, (cy + sin * rx * u + cos * ry * v) as f32);
    for i in 0..steps as usize {
        let (s0, c0) = (first + each * i as f64).sin_cos();
        let (s1, c1) = (first + each * (i + 1) as f64).sin_cos();
        let (a, b) = (at(c0 - pull * s0, s0 + pull * c0), at(c1 + pull * s1, s1 - pull * c1));
        let end = if i + 1 == steps as usize { to } else { at(c1, s1) };
        p.cubic_to(a.0, a.1, b.0, b.1, end.0, end.1);
    }
}

// ---------------------------------------------------------------------------------------
// Pixels

fn gradient(kind: u32, line: [Point; 2], (middle, radius): (Point, f32), stops: Vec<(f32, Color)>, mode: SpreadMode) -> Result<Shader<'static>> {
    let mut stops = stops;
    // (one that isn't after the one before it is taken to be there too)
    let mut before = 0.0f32;
    for s in &mut stops {
        before = before.max(s.0.clamp(0.0, 1.0));
        s.0 = before;
    }
    let last = stops.last().context("a gradient without colours")?.1;
    if kind == 0 && line[0].distance(line[1]) < 1e-3 || kind == 1 && radius.is_nan() || kind == 1 && radius < 1e-3 {
        return Ok(Shader::SolidColor(last));
    }
    let stops = stops.into_iter().map(|(at, c)| GradientStop::new(at, c)).collect();
    match kind {
        0 => LinearGradient::new(line[0], line[1], stops, mode, Transform::identity()),
        1 => RadialGradient::new(middle, middle, radius, stops, mode, Transform::identity()),
        _ => None,
    }
    .context("a gradient that isn't known")
}

fn fill(to: &mut Pixmap, r: Rect, c: Color) {
    let paint = Paint { shader: Shader::SolidColor(c), ..Paint::default() };
    to.fill_rect(r, &paint, Transform::identity(), None);
}

fn near(p: &Path, ts: Transform) -> bool {
    p.bounds().transform(ts).is_some_and(|b| b.left() > -FAR && b.top() > -FAR && b.right() < FAR && b.bottom() < FAR)
}

fn fill_path(to: &mut Pixmap, p: &Path, shader: Shader, rule: FillRule, ts: Transform, clip: Option<&Mask>) {
    if near(p, ts) {
        to.fill_path(p, &Paint { shader, ..Paint::default() }, rule, ts, clip);
    }
}

fn stroke_path(to: &mut Pixmap, p: &Path, shader: Shader, stroke: &Stroke, ts: Transform, clip: Option<&Mask>) {
    if near(p, ts) && stroke.width < FAR {
        to.stroke_path(p, &Paint { shader, ..Paint::default() }, stroke, ts, clip);
    }
}

fn over(p: &Pixmap, to: &mut Pixmap, opacity: f32) {
    let paint = PixmapPaint { opacity: opacity.clamp(0.0, 1.0), ..PixmapPaint::default() };
    to.draw_pixmap(0, 0, p.as_ref(), &paint, Transform::identity(), None);
}

fn mask(of: &Pixmap, path: &Path, ts: Transform, rule: FillRule) -> Result<Mask> {
    let mut m = Mask::new(of.width(), of.height()).context("size")?;
    m.fill_path(path, rule, true, ts);
    Ok(m)
}

fn rounded(r: Rect, by: f32) -> Result<Path> {
    corners(r, [by; 4])
}

/// From the top left one, clockwise.
fn corners(r: Rect, by: [f32; 4]) -> Result<Path> {
    let [tl, tr, br, bl] = by.map(|b| b.min(r.width() / 2.0).min(r.height() / 2.0).max(0.0));
    if tl + tr + br + bl <= 0.0 {
        return Ok(PathBuilder::from_rect(r));
    }
    const K: f32 = 0.447_715;
    let (left, top, right, bottom) = (r.left(), r.top(), r.right(), r.bottom());
    let mut p = PathBuilder::new();
    p.move_to(left + tl, top);
    p.line_to(right - tr, top);
    p.cubic_to(right - tr * K, top, right, top + tr * K, right, top + tr);
    p.line_to(right, bottom - br);
    p.cubic_to(right, bottom - br * K, right - br * K, bottom, right - br, bottom);
    p.line_to(left + bl, bottom);
    p.cubic_to(left + bl * K, bottom, left, bottom - bl * K, left, bottom - bl);
    p.line_to(left, top + tl);
    p.cubic_to(left, top + tl * K, left + tl * K, top, left + tl, top);
    p.close();
    p.finish().context("size")
}

/// Stretched over all of `r`, as Android does.
fn place(p: &Pixmap, to: &mut Pixmap, r: Rect) {
    let mut small = None;
    // By halves: a single step to a small size would skip pixels.
    while let Some(half) = halved(small.as_ref().unwrap_or(p), r.width() as u32, r.height() as u32) {
        small = Some(half);
    }
    let p = small.as_ref().unwrap_or(p);
    let ts = Transform::from_row(r.width() / p.width() as f32, 0.0, 0.0, r.height() / p.height() as f32, r.left(), r.top());
    let paint = PixmapPaint { quality: if ts.is_identity() { FilterQuality::Nearest } else { FilterQuality::Bilinear }, ..PixmapPaint::default() };
    to.draw_pixmap(0, 0, p.as_ref(), &paint, ts, None);
}

/// Half as large. None: it would be smaller than wanted.
fn halved(p: &Pixmap, w: u32, h: u32) -> Option<Pixmap> {
    let (nw, nh) = (p.width() / 2, p.height() / 2);
    if nw < w.max(1) || nh < h.max(1) {
        return None;
    }
    let (from, row) = (p.data(), p.width() as usize * 4);
    let mut out = Vec::with_capacity(nw as usize * nh as usize * 4);
    for y in 0..nh as usize {
        for x in 0..nw as usize {
            let at = y * 2 * row + x * 8;
            for c in at..at + 4 {
                out.push(((from[c] as u16 + from[c + 4] as u16 + from[c + row] as u16 + from[c + row + 4] as u16 + 2) / 4) as u8);
            }
        }
    }
    Pixmap::from_vec(out, IntSize::from_wh(nw, nh)?)
}

fn resized(p: &Pixmap, w: u32, h: u32) -> Pixmap {
    let mut to = Pixmap::new(w.max(1), h.max(1)).expect("a size");
    if let Some(r) = Rect::from_xywh(0.0, 0.0, to.width() as f32, to.height() as f32) {
        place(p, &mut to, r);
    }
    to
}

/// At most `size` wide and high, in the shape it has.
pub fn smaller(p: Pixmap, size: u32) -> Pixmap {
    let most = p.width().max(p.height());
    if most <= size {
        return p;
    }
    let to = |n: u32| (n as u64 * size as u64 / most as u64) as u32;
    resized(&p, to(p.width()), to(p.height()))
}

/// A PNG, WebP or JPEG file, whatever its name says it is.
pub fn picture(b: &[u8]) -> Result<Pixmap> {
    let size = |w: u32, h: u32| {
        if w == 0 || h == 0 || w > LARGEST || h > LARGEST {
            bail!("a picture of {w} by {h}");
        }
        Ok((w, h, w as usize * h as usize))
    };
    let (w, h, rgba) = if b.starts_with(b"\x89PNG") {
        let limits = png::Limits { bytes: LARGEST as usize * LARGEST as usize * 8 };
        let mut d = png::Decoder::new_with_limits(Cursor::new(b), limits);
        d.set_transformations(png::Transformations::normalize_to_color8());
        let mut r = d.read_info()?;
        let (w, h, _) = size(r.info().width, r.info().height)?;
        let mut out = vec![0; r.output_buffer_size().context("size")?];
        let info = r.next_frame(&mut out)?;
        out.truncate(info.buffer_size());
        let all = match info.color_type {
            png::ColorType::Rgba => out,
            png::ColorType::Rgb => out.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
            png::ColorType::GrayscaleAlpha => out.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
            png::ColorType::Grayscale => out.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
            png::ColorType::Indexed => bail!("a PNG that can't be read"),
        };
        (w, h, all)
    } else if b.starts_with(b"RIFF") {
        let mut d = image_webp::WebPDecoder::new(Cursor::new(b))?;
        let (w, h) = d.dimensions();
        let (w, h, _) = size(w, h)?;
        d.set_memory_limit(LARGEST as usize * LARGEST as usize * 8);
        let mut out = vec![0; d.output_buffer_size().context("size")?];
        d.read_image(&mut out)?;
        (w, h, if d.has_alpha() { out } else { out.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect() })
    } else if b.starts_with(&[0xff, 0xd8]) {
        use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
        let options = DecoderOptions::default().set_max_width(LARGEST as usize).set_max_height(LARGEST as usize).jpeg_set_out_colorspace(ColorSpace::RGBA);
        let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(b), options);
        let out = d.decode().map_err(|e| anyhow::anyhow!("a JPEG that can't be read: {e:?}"))?;
        let i = d.info().context("a JPEG that can't be read")?;
        (i.width as u32, i.height as u32, out)
    } else {
        bail!("a kind of picture that isn't known");
    };
    let (w, h, pixels) = size(w, h)?;
    if rgba.len() != pixels * 4 {
        bail!("a damaged picture");
    }
    let ready = rgba.chunks_exact(4).flat_map(|p| {
        let c = tiny_skia::ColorU8::from_rgba(p[0], p[1], p[2], p[3]).premultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    });
    Pixmap::from_vec(ready.collect(), IntSize::from_wh(w, h).context("size")?).context("size")
}

pub fn png(p: &Pixmap) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, p.width(), p.height());
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let pixels: Vec<u8> = p.pixels().iter().map(|c| c.demultiply()).flat_map(|c| [c.red(), c.green(), c.blue(), c.alpha()]).collect();
    let mut w = e.write_header()?;
    w.write_image_data(&pixels)?;
    w.finish()?;
    Ok(out)
}
