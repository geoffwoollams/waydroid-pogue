//! Text: which font each character comes from, shaping (harfrust), right-to-left order (unicode-bidi), and drawing the
//! glyphs' outlines.

use crate::draw::{fade, over, premultiply, Canvas};
use crate::sysfont::{map, SystemFonts};
use harfrust::font::glyph::outline::{DrawMemory, DrawOptions, PathSink};
use harfrust::{Buffer, Direction, Font, GlyphId, Language, ShapeOptions, ShaperFont};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Above and below the baseline, of the size: Noto Sans's, which the lines are centred by.
pub const ASCENT: f32 = 1.069;
const DESCENT: f32 = 0.293;
/// A text that doesn't fit is made this small, before it ends in "…".
const SMALLEST: f32 = 0.7;
/// The menu has some fifty lines. More than this many are of a title or time that keeps changing.
const MOST_LINES: usize = 500;

struct Face {
    font: Font,
    path: PathBuf,
    index: u32,
    bold: bool,
}

struct Glyph {
    left: i32,
    top: i32,
    width: i32,
    coverage: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Placed {
    face: usize,
    glyph: u32,
    x: f32,
    y: f32,
}

/// A line of text, shaped, at one size.
pub struct Line {
    glyphs: Vec<Placed>,
    size: f32,
    pub width: f32,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Right,
}

#[derive(Clone, Copy)]
pub struct Style {
    pub size: f32,
    pub bold: bool,
    pub rgb: u32,
    pub alpha: f32,
}

type LineKey = (String, u32, bool, bool);

pub struct Fonts {
    faces: Vec<Face>,
    /// The built-in fonts' places in `faces`, regular and bold: those of alphabets, then one for each of Chinese (two ways),
    /// Japanese and Korean.
    alphabets: [Vec<usize>; 2],
    cjk: Vec<(&'static str, [usize; 2])>,
    /// The font a launcher named.
    extra: Option<usize>,
    system: SystemFonts,
    /// What was found for a character: a font, or none that has it.
    found: HashMap<(char, bool), Option<usize>>,
    /// Whether a font can draw a character, for those asked about.
    known: RefCell<HashMap<(usize, char), bool>>,
    language: &'static str,
    /// The menu goes from right to left.
    rtl: bool,
    lines: HashMap<LineKey, Rc<Line>>,
    glyphs: HashMap<(usize, u32, u32, u8), Glyph>,
}

/// Characters of Chinese, Japanese and Korean writing, whose shapes differ by country.
pub fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x11ff | 0x2e80..=0x9fff | 0xa960..=0xa97f | 0xac00..=0xd7ff | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xffef | 0x20000..=0x3ffff)
}

/// Characters that join or change the one before, and never choose a font.
fn follows(c: char) -> bool {
    matches!(c as u32, 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x2069 | 0xfe00..=0xfe0f | 0xe0100..=0xe01ef)
}

/// A rough script, so that text in two scripts one font has is shaped apart. 0: what every script uses.
fn script(c: char) -> u32 {
    match c as u32 {
        0..=0x40 | 0x5b..=0x60 | 0x7b..=0xbf | 0x2b0..=0x36f | 0x2000..=0x2bff | 0x3000..=0x303f | 0xff00..=0xff20 => 0,
        0x600..=0x6ff | 0x750..=0x77f | 0x8a0..=0x8ff | 0xfb50..=0xfdff | 0xfe70..=0xfeff => 65,
        c @ 0x590..=0x10ff => 2 + c / 0x80,
        0x3040..=0x30ff | 0x31f0..=0x31ff => 60,
        0x1100..=0x11ff | 0xac00..=0xd7ff => 61,
        0x2e80..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x3ffff => 62,
        0x400..=0x52f => 63,
        0x370..=0x3ff | 0x1f00..=0x1fff => 64,
        c @ 0x1200..=0x1dff => 100 + c / 0x80,
        c @ 0xa000..=0xabff => 100 + c / 0x80,
        _ => 1,
    }
}

/// Characters written on the one before: a cut never comes between them.
pub fn is_mark(c: char) -> bool {
    follows(c) || matches!(c as u32, 0x300..=0x36f | 0x591..=0x5c7 | 0x610..=0x61a | 0x64b..=0x65f | 0x670 | 0x6d6..=0x6ed
        | 0x900..=0x903 | 0x93a..=0x93c | 0x93e..=0x94f | 0x951..=0x957 | 0x962..=0x963
        | 0xe31 | 0xe33..=0xe3a | 0xe47..=0xe4e)
}

fn is_rtl(c: char) -> bool {
    matches!(c as u32, 0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfeff)
}

/// In a line that goes from right to left, what begins with a dot (".iso") or ends with a slash ("C:\\") keeps its own order:
/// a mark no one sees goes beside it.
fn keep_order(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, word) in text.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let open = word.len() - word.trim_start_matches(['"', '(', '[', '«', '“']).len();
        let (before, rest) = word.split_at(open);
        out.push_str(before);
        let mut letters = rest.chars();
        if letters.next() == Some('.') && letters.next().is_some_and(|c| c.is_ascii_alphanumeric()) {
            out.push('\u{200e}');
        }
        out.push_str(rest);
        if rest.starts_with(|c: char| c.is_ascii_alphabetic()) && rest.ends_with(['\\', '/']) {
            out.push('\u{200e}');
        }
    }
    out
}

impl Fonts {
    pub fn new(language: &'static str, extra: Option<&Path>, log: &dyn Fn(&str)) -> Self {
        let mut fonts = Self {
            faces: Vec::new(),
            alphabets: [Vec::new(), Vec::new()],
            cjk: Vec::new(),
            extra: None,
            system: SystemFonts::default(),
            found: HashMap::new(),
            known: RefCell::default(),
            language,
            rtl: crate::i18n::LANGUAGES.iter().any(|l| l.code == language && l.rtl),
            lines: HashMap::new(),
            glyphs: HashMap::new(),
        };
        #[cfg(feature = "builtin-fonts")]
        fonts.add_builtin();
        if let Some(path) = extra {
            fonts.extra = fonts.open(path, 0, false);
            if fonts.extra.is_none() {
                log(&format!("can't use the font {}", path.display()));
            }
        }
        fonts
    }

    #[cfg(feature = "builtin-fonts")]
    fn add_builtin(&mut self) {
        let mut add = |bytes: &'static [u8], bold| {
            let font = Font::new(bytes, 0).expect("built-in font");
            self.faces.push(Face { font, path: PathBuf::new(), index: 0, bold });
            self.faces.len() - 1
        };
        self.alphabets = [
            vec![
                add(include_bytes!("../fonts/latin-regular.ttf"), false),
                add(include_bytes!("../fonts/hi-regular.ttf"), false),
                add(include_bytes!("../fonts/th-regular.ttf"), false),
                add(include_bytes!("../fonts/ar-regular.ttf"), false),
            ],
            vec![
                add(include_bytes!("../fonts/latin-bold.ttf"), true),
                add(include_bytes!("../fonts/hi-bold.ttf"), true),
                add(include_bytes!("../fonts/th-bold.ttf"), true),
                add(include_bytes!("../fonts/ar-bold.ttf"), true),
            ],
        ];
        self.cjk = vec![
            ("zh-CN", [add(include_bytes!("../fonts/zh-CN-regular.otf"), false), add(include_bytes!("../fonts/zh-CN-bold.otf"), true)]),
            ("zh-TW", [add(include_bytes!("../fonts/zh-TW-regular.otf"), false), add(include_bytes!("../fonts/zh-TW-bold.otf"), true)]),
            ("ja", [add(include_bytes!("../fonts/ja-regular.otf"), false), add(include_bytes!("../fonts/ja-bold.otf"), true)]),
            ("ko", [add(include_bytes!("../fonts/ko-regular.otf"), false), add(include_bytes!("../fonts/ko-bold.otf"), true)]),
        ];
        // the menu's own language first
        let language = self.language;
        self.cjk.sort_by_key(|(code, _)| *code != language);
    }

    fn open(&mut self, path: &Path, index: u32, bold: bool) -> Option<usize> {
        if let Some(i) = self.faces.iter().position(|f| f.path == path && f.index == index && f.bold == bold) {
            return Some(i);
        }
        let font = Font::new(map(path).ok()?, index)?;
        // a variable font's default may be its thinnest
        let font = font.instance_builder().variations([("wght", if bold { 700.0 } else { 400.0 })]).build();
        self.faces.push(Face { font, path: path.into(), index, bold });
        Some(self.faces.len() - 1)
    }

    fn has(&self, face: usize, c: char) -> bool {
        *self.known.borrow_mut().entry((face, c)).or_insert_with(|| self.look_for(face, c))
    }

    fn look_for(&self, face: usize, c: char) -> bool {
        let font = &self.faces[face].font;
        let Some(glyph) = font.charmap().map_unicode(c).filter(|g| g.to_u32() != 0) else { return false };
        // a font of colour pictures has the character, but no outline for us to draw
        c.is_whitespace() || font.outline_glyphs().get(glyph).is_some_and(|o| {
            let mut any = Any(false);
            o.draw(&DrawOptions::new(), DrawMemory::Scratch, &mut any).is_ok() && any.0
        })
    }

    /// Finds system fonts for `missing`, all at once so that one font is taken for a whole name where one has it all.
    fn look_up(&mut self, missing: &[char], bold: bool) {
        let mut left: Vec<char> = missing.iter().copied().filter(|c| !self.found.contains_key(&(*c, bold))).collect();
        left.sort();
        left.dedup();
        let language = if left.iter().any(|c| script(*c) == 60) {
            "ja"
        } else if left.iter().any(|c| script(*c) == 61) {
            "ko"
        } else {
            self.language
        };
        for _ in 0..8 {
            if left.is_empty() {
                break;
            }
            let mut used = false;
            for font in self.system.find(&left, language, bold) {
                let known = self.faces.len();
                let Some(face) = self.open(&font.path, font.index, bold) else { continue };
                let (have, rest): (Vec<char>, Vec<char>) = left.iter().partition(|c| self.has(face, **c));
                if have.is_empty() {
                    if face == known {
                        self.faces.pop();
                        self.known.get_mut().retain(|(f, _), _| *f != face);
                    }
                    continue;
                }
                self.found.extend(have.into_iter().map(|c| ((c, bold), Some(face))));
                left = rest;
                used = true;
                if left.is_empty() {
                    break;
                }
            }
            if !self.system.knows_the_best() {
                // every font there is has been asked for every character
                break;
            }
            if !used {
                // the best font for all of them has none: each on its own, once
                if left.len() == 1 {
                    break;
                }
                let first = left.remove(0);
                self.look_up(&[first], bold);
            }
        }
        self.found.extend(left.into_iter().map(|c| ((c, bold), None)));
    }

    /// The font for each character; characters no font has become one "…" for each run of them.
    fn choose(&mut self, text: &str, bold: bool) -> (String, Vec<usize>) {
        let text: Vec<char> = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let cjk: Vec<char> = text.iter().copied().filter(|c| is_cjk(*c)).collect();
        // all from one built-in font, or none: two fonts in one name would show
        let builtin_cjk = self.cjk.iter().map(|(_, f)| f[bold as usize]).find(|f| cjk.iter().all(|c| self.has(*f, *c)));
        let first: Vec<usize> = self.alphabets[bold as usize].iter().copied().chain(self.extra).collect();
        let mut fonts: Vec<Option<usize>> = Vec::with_capacity(text.len());
        for &c in &text {
            let font = if is_cjk(c) && builtin_cjk.is_some() {
                builtin_cjk
            } else if is_cjk(c) {
                self.extra.filter(|f| self.has(*f, c))
            } else {
                first.iter().copied().find(|f| self.has(*f, c))
            };
            fonts.push(font);
        }
        let missing: Vec<char> = text.iter().zip(&fonts).filter(|(c, f)| f.is_none() && !follows(**c)).map(|(c, _)| *c).collect();
        if !missing.is_empty() {
            self.look_up(&missing, bold);
            for (c, font) in text.iter().zip(&mut fonts) {
                if font.is_none() {
                    let subset = || self.cjk.iter().map(|(_, f)| f[bold as usize]).find(|f| self.has(*f, *c));
                    *font = self.found.get(&(*c, bold)).copied().flatten().or_else(subset);
                }
            }
        }
        let (mut out, mut chosen, mut dots) = (String::new(), Vec::new(), false);
        for (c, font) in text.into_iter().zip(fonts) {
            match font {
                Some(font) => {
                    out.push(c);
                    chosen.push(font);
                    dots = false;
                }
                None if follows(c) => {
                    if let (false, Some(&before)) = (dots, chosen.last()) {
                        out.push(c);
                        chosen.push(before);
                    }
                }
                None if !dots => {
                    if let Some(font) = first.first() {
                        out.push('…');
                        chosen.push(*font);
                    }
                    dots = true;
                }
                None => {}
            }
        }
        (out, chosen)
    }

    pub fn is_rtl(&self) -> bool {
        self.rtl
    }

    /// Whether any of `text` can be read with the fonts there are.
    pub fn can_draw(&mut self, text: &str) -> bool {
        let (out, _) = self.choose(text, false);
        text.contains('…') || out.chars().any(|c| c != '…' && !c.is_whitespace())
    }

    /// A line of the menu's own.
    pub fn line(&mut self, text: &str, size: f32, bold: bool) -> Rc<Line> {
        self.line_of(text, size, bold, false)
    }

    /// `name`: the text isn't the menu's own (a game's title), so its own letters say which way it goes.
    fn line_of(&mut self, text: &str, size: f32, bold: bool, name: bool) -> Rc<Line> {
        let size = (size * 16.0).round() / 16.0;
        let key = (text.to_string(), size.to_bits(), bold, name);
        if let Some(line) = self.lines.get(&key) {
            return line.clone();
        }
        let line = Rc::new(self.shape(text, size, bold, name));
        if self.lines.len() >= MOST_LINES {
            self.lines.clear();
        }
        self.lines.insert(key, line.clone());
        line
    }

    fn shape(&mut self, text: &str, size: f32, bold: bool, name: bool) -> Line {
        // the menu's own texts go its way, whatever name they begin with
        let own_way = self.rtl && !name && text.chars().any(is_rtl);
        let (text, faces) = if own_way { self.choose(&keep_order(text), bold) } else { self.choose(text, bold) };
        let mut line = Line { glyphs: Vec::new(), size, width: 0.0 };
        if text.is_empty() {
            return line;
        }
        // the font and script of each byte's character: runs end where either changes
        let mut kinds: Vec<(usize, u32)> = Vec::with_capacity(text.len());
        let mut last = 0;
        for (c, face) in text.chars().zip(&faces) {
            let s = script(c);
            last = if s == 0 { last } else { s };
            kinds.extend(std::iter::repeat_n((*face, last), c.len_utf8()));
        }
        let way = own_way.then(unicode_bidi::Level::rtl);
        let bidi = unicode_bidi::BidiInfo::new(&text, way);
        let Some(paragraph) = bidi.paragraphs.first() else { return line };
        let (levels, runs) = bidi.visual_runs(paragraph, paragraph.range.clone());
        for run in runs {
            let rtl = levels[run.start].is_rtl();
            let mut parts = Vec::new();
            let mut start = run.start;
            for (i, _) in text[run.clone()].char_indices().map(|(i, c)| (i + run.start, c)) {
                if kinds[i] != kinds[start] {
                    parts.push(start..i);
                    start = i;
                }
            }
            parts.push(start..run.end);
            if rtl {
                parts.reverse();
            }
            for part in parts {
                self.shape_part(&text[part.clone()], kinds[part.start].0, rtl, &mut line);
            }
        }
        line
    }

    fn shape_part(&self, text: &str, face: usize, rtl: bool, line: &mut Line) {
        let font = &self.faces[face].font;
        let mut buffer = Buffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        buffer.set_direction(if rtl { Direction::RightToLeft } else { Direction::LeftToRight });
        buffer.set_language(Language::new(self.language));
        if harfrust::shape(&ShaperFont::new(font), &mut buffer, ShapeOptions::new()).is_err() {
            return;
        }
        let scale = line.size / f32::from(font.units_per_em().max(1));
        for (info, at) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
            line.glyphs.push(Placed {
                face,
                glyph: info.glyph_id,
                x: line.width + at.x_offset as f32 * scale,
                y: -(at.y_offset as f32) * scale,
            });
            line.width += at.x_advance as f32 * scale;
        }
    }

    /// The text at `size`, smaller if it is wider than `room`, and cut with "…" if it still is.
    pub fn fit(&mut self, text: &str, size: f32, bold: bool, room: f32, may_shrink: bool) -> Rc<Line> {
        self.fit_of(text, size, bold, room, may_shrink, false)
    }

    /// As `fit`, for a name that isn't the menu's own text.
    pub fn fit_name(&mut self, text: &str, size: f32, bold: bool, room: f32, may_shrink: bool) -> Rc<Line> {
        self.fit_of(text, size, bold, room, may_shrink, true)
    }

    fn fit_of(&mut self, text: &str, size: f32, bold: bool, room: f32, may_shrink: bool, name: bool) -> Rc<Line> {
        let line = self.line_of(text, size, bold, name);
        if line.width <= room || text.is_empty() {
            return line;
        }
        let smallest = if may_shrink { size * SMALLEST } else { size };
        // down to a sixteenth, so that rounding the size doesn't make it wider again
        let smaller = (size * room / line.width * 16.0).floor() / 16.0;
        if may_shrink && smaller >= smallest {
            return self.line_of(text, smaller, bold, name);
        }
        let ends: Vec<usize> = text.char_indices().filter(|(i, c)| *i == 0 || !is_mark(*c)).map(|(i, _)| i).collect();
        let (mut low, mut high) = (0, ends.len());
        while low + 1 < high {
            let middle = (low + high) / 2;
            let cut = format!("{}…", text[..ends[middle]].trim_end());
            if self.line_of(&cut, smallest, bold, name).width <= room {
                low = middle;
            } else {
                high = middle;
            }
        }
        self.line_of(&format!("{}…", text[..ends[low]].trim_end()), smallest, bold, name)
    }

    /// A line with its middle at `cy`; `x` is its left or right end, which on a mirrored canvas counts from the right.
    pub fn draw(&mut self, canvas: &mut Canvas, line: &Line, x: f32, cy: f32, align: Align, style: Style) {
        let left = if align == Align::Right { x - line.width } else { x };
        let left = if canvas.mirrored { canvas.width as f32 - left - line.width } else { left };
        self.draw_from(canvas, line, left, (cy + (ASCENT - DESCENT) / 2.0 * line.size).round(), style);
    }

    /// A line from its left end, on its baseline.
    pub fn draw_from(&mut self, canvas: &mut Canvas, line: &Line, left: f32, baseline: f32, style: Style) {
        let colours: Vec<u32> = (0..=255).map(|c| fade(premultiply(style.rgb, style.alpha), c)).collect();
        for placed in &line.glyphs {
            // four places within a pixel across, one down: even spacing, and sharp lines
            let at = ((left + placed.x) * 4.0).round() as i32;
            let (px, quarter) = (at.div_euclid(4), at.rem_euclid(4) as u8);
            let py = (baseline + placed.y).round() as i32;
            let key = (placed.face, placed.glyph, line.size.to_bits(), quarter);
            let faces = &self.faces;
            let glyph = self.glyphs.entry(key).or_insert_with(|| {
                rasterise(&faces[placed.face].font, placed.glyph, line.size, f32::from(quarter) / 4.0)
            });
            if glyph.width == 0 {
                continue;
            }
            for (i, row) in glyph.coverage.chunks_exact(glyph.width as usize).enumerate() {
                let y = py + glyph.top + i as i32;
                if y < 0 || y >= canvas.height {
                    continue;
                }
                let first = px + glyph.left;
                let (hidden, first) = ((-first).max(0) as usize, first.max(0) as usize);
                for (coverage, pixel) in row.iter().skip(hidden).zip(canvas.row(y).iter_mut().skip(first)) {
                    if *coverage > 0 {
                        *pixel = over(colours[*coverage as usize], *pixel);
                    }
                }
            }
        }
    }

    /// Forgets the glyphs and lines drawn so far: the menu closed. The fonts found stay known.
    pub fn forget(&mut self) {
        self.lines = HashMap::new();
        self.glyphs = HashMap::new();
        self.known = RefCell::default();
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.glyphs.is_empty()
    }
}

struct Any(bool);
impl PathSink for Any {
    fn move_to(&mut self, _: f32, _: f32) {}
    fn line_to(&mut self, _: f32, _: f32) {
        self.0 = true;
    }
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
        self.0 = true;
    }
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
        self.0 = true;
    }
    fn close(&mut self) {}
}

/// An outline as straight lines, in pixels, y down.
struct Outline {
    lines: Vec<[f32; 4]>,
    start: (f32, f32),
    at: (f32, f32),
    scale: f32,
    shift: f32,
}

impl Outline {
    fn place(&self, x: f32, y: f32) -> (f32, f32) {
        (x * self.scale + self.shift, -y * self.scale)
    }
    fn to(&mut self, p: (f32, f32)) {
        self.lines.push([self.at.0, self.at.1, p.0, p.1]);
        self.at = p;
    }
}

impl PathSink for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        self.start = self.place(x, y);
        self.at = self.start;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.to(self.place(x, y));
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let (a, b, c) = (self.at, self.place(cx, cy), self.place(x, y));
        let bend = (a.0 - 2.0 * b.0 + c.0).abs() + (a.1 - 2.0 * b.1 + c.1).abs();
        let n = steps(bend);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let at = |a: f32, b: f32, c: f32| u * u * a + 2.0 * u * t * b + t * t * c;
            self.to((at(a.0, b.0, c.0), at(a.1, b.1, c.1)));
        }
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let (a, b, c, d) = (self.at, self.place(cx0, cy0), self.place(cx1, cy1), self.place(x, y));
        let bend = ((a.0 - 2.0 * b.0 + c.0).abs() + (a.1 - 2.0 * b.1 + c.1).abs())
            .max((b.0 - 2.0 * c.0 + d.0).abs() + (b.1 - 2.0 * c.1 + d.1).abs());
        let n = steps(bend * 3.0);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let at = |a: f32, b: f32, c: f32, d: f32| {
                u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
            };
            self.to((at(a.0, b.0, c.0, d.0), at(a.1, b.1, c.1, d.1)));
        }
    }
    fn close(&mut self) {
        if self.at != self.start {
            self.to(self.start);
        }
    }
}

/// How many lines make a curve that strays this many pixels from one, a tenth of a pixel off at most.
fn steps(bend: f32) -> usize {
    ((bend / 4.0 / 0.1).sqrt().ceil() as usize).clamp(1, 32)
}

/// How much of each pixel a glyph covers. Each line adds, to the pixels it crosses, the area to its right, and a sum along
/// the row then fills the shape.
fn rasterise(font: &Font, glyph: u32, size: f32, shift: f32) -> Glyph {
    let empty = Glyph { left: 0, top: 0, width: 0, coverage: Vec::new() };
    let scale = size / f32::from(font.units_per_em().max(1));
    let mut outline = Outline { lines: Vec::new(), start: (0.0, 0.0), at: (0.0, 0.0), scale, shift };
    let glyphs = font.outline_glyphs();
    let Some(shape) = glyphs.get(GlyphId::new(glyph)) else { return empty };
    if shape.draw(&DrawOptions::new(), DrawMemory::Scratch, &mut outline).is_err() {
        return empty;
    }
    outline.close();
    let bound = |pick: fn(&[f32; 4]) -> (f32, f32)| {
        let (mut low, mut high) = (f32::MAX, f32::MIN);
        for l in &outline.lines {
            let (a, b) = pick(l);
            low = low.min(a).min(b);
            high = high.max(a).max(b);
        }
        (low.floor(), high.ceil())
    };
    let ((x0, x1), (y0, y1)) = (bound(|l| (l[0], l[2])), bound(|l| (l[1], l[3])));
    let (width, height) = ((x1 - x0) as usize, (y1 - y0) as usize);
    // an odd font's glyph far larger than its size is left out
    if outline.lines.is_empty() || width == 0 || height == 0 || width > 4096 || height > 4096 {
        return empty;
    }
    let stride = width + 2;
    let mut area = vec![0f32; stride * height];
    for &[ax, ay, bx, by] in &outline.lines {
        let (ax, ay, bx, by) = (ax - x0, ay - y0, bx - x0, by - y0);
        // (only now: what little one that is almost level rises can be lost in the subtraction)
        if ay == by {
            continue;
        }
        let (direction, ax, ay, bx, by) = if ay < by { (1.0, ax, ay, bx, by) } else { (-1.0, bx, by, ax, ay) };
        let slope = (bx - ax) / (by - ay);
        for row in ay as usize..(by.ceil() as usize).min(height) {
            let (top, bottom) = (ay.max(row as f32), by.min(row as f32 + 1.0));
            let tall = (bottom - top) * direction;
            let (p, q) = (ax + (top - ay) * slope, ax + (bottom - ay) * slope);
            let (left, right) = (p.min(q).clamp(0.0, width as f32), p.max(q).clamp(0.0, width as f32));
            let cells = &mut area[row * stride..][..stride];
            let first = left as usize;
            let last = (right.ceil() as usize).max(first + 1);
            if last == first + 1 {
                // within one pixel
                let part = 1.0 - ((left + right) / 2.0 - first as f32);
                cells[first] += tall * part;
                cells[first + 1] += tall * (1.0 - part);
            } else {
                // the area to the right of the line, pixel by pixel, as the difference from the one before
                let per = 1.0 / (right - left);
                let mut before = 0.0;
                for (x, cell) in cells.iter_mut().enumerate().take(last + 1).skip(first) {
                    let (from, to) = ((x as f32).max(left), (x as f32 + 1.0).min(right));
                    let total = if x >= last {
                        1.0
                    } else {
                        // up to `from` it is passed already; between `from` and `to` it is passed evenly
                        (from - left) * per * 1.0 + (to - from) * per * (x as f32 + 1.0 - (from + to) / 2.0)
                    };
                    *cell += tall * (total - before);
                    before = total;
                }
            }
        }
    }
    let mut coverage = Vec::with_capacity(width * height);
    for row in area.chunks_exact(stride) {
        let mut sum = 0.0;
        for cell in &row[..width] {
            sum += cell;
            coverage.push((sum.abs().min(1.0) * 255.0 + 0.5) as u8);
        }
    }
    Glyph { left: x0 as i32, top: y0 as i32, width: width as i32, coverage }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::LANGUAGES;

    fn fonts(language: &'static str) -> Fonts {
        Fonts::new(language, None, &|m| panic!("{m}"))
    }

    /// The menu's text never needs a system font.
    #[test]
    fn every_translation_is_in_the_builtin_fonts() {
        for language in LANGUAGES {
            let catalogue = crate::i18n::Catalogue::new(language);
            let mut f = fonts(language.code);
            let builtin = f.faces.len();
            let hosts = include_str!("../fonts/hosts.txt").lines().filter_map(|l| l.split_once(": "));
            let hosts = hosts.filter(|(code, _)| *code == language.code).map(|(_, text)| text.to_string());
            for text in crate::i18n::tests::template().iter().map(|id| catalogue.text(id).to_string()).chain(hosts) {
                let text = text.replace(['{', '}'], "") + " 0123456789 …·%:/.";
                for bold in [false, true] {
                    f.choose(&text, bold);
                    assert_eq!(f.faces.len(), builtin, "{}: {text:?} (run scripts/fonts.py)", language.code);
                    assert!(f.found.is_empty(), "{}: {text:?} (run scripts/fonts.py)", language.code);
                }
            }
        }
    }

    #[test]
    fn text_is_measured_and_cut_to_fit() {
        let mut f = fonts("en");
        let wide = f.line("Resume the game", 28.0, false).width;
        assert!((150.0..250.0).contains(&wide), "{wide}");
        assert!(f.line("Resume the game", 28.0, true).width > wide);
        for room in [30.0, 60.0, 100.0, wide * 0.9, wide + 1.0] {
            for shrink in [false, true] {
                let line = f.fit("Resume the game", 28.0, false, room, shrink);
                assert!(line.width <= room, "{} in {room}", line.width);
                assert!(line.size >= 28.0 * SMALLEST - 0.1);
            }
        }
        assert_eq!(f.line("", 28.0, false).width, 0.0);
    }

    #[test]
    fn glyphs_are_filled_right() {
        let f = fonts("en");
        let font = &f.faces[0].font;
        let glyph = |c: char| font.charmap().map_unicode(c).unwrap().to_u32();
        // a full stop is a solid blob, "O" has a hole, and an "l" is as wide on each row
        let stop = rasterise(font, glyph('.'), 100.0, 0.0);
        assert!(stop.coverage.contains(&255));
        let o = rasterise(font, glyph('O'), 100.0, 0.25);
        let middle = o.coverage.len() / 2 / o.width as usize * o.width as usize + o.width as usize / 2;
        assert_eq!(o.coverage[middle], 0);
        assert!(o.coverage[middle - o.width as usize / 2..middle].contains(&255));
        let l = rasterise(font, glyph('l'), 100.0, 0.5);
        let sums: Vec<u32> = l.coverage.chunks(l.width as usize).map(|r| r.iter().map(|&c| u32::from(c)).sum()).collect();
        let inner = &sums[1..sums.len() - 1];
        assert!(inner.iter().max().unwrap() - inner.iter().min().unwrap() <= 2, "{inner:?}");
        assert_eq!(rasterise(font, glyph(' '), 100.0, 0.0).width, 0);
        assert_eq!(rasterise(font, 60000, 100.0, 0.0).width, 0);
    }

    /// Each language's own name can be shown in every other.
    #[test]
    fn the_languages_names_are_in_the_builtin_fonts() {
        let mut f = fonts("en");
        let builtin = f.faces.len();
        for language in LANGUAGES {
            for bold in [false, true] {
                f.choose(language.name, bold);
            }
        }
        assert!(f.faces.len() == builtin && f.found.is_empty(), "run scripts/fonts.py");
    }

    #[test]
    fn letters_join_and_marks_sit_where_they_belong() {
        let mut f = fonts("en");
        let mut glyphs = |text: &str| {
            let line = f.line(text, 20.0, false);
            assert!(line.glyphs.iter().all(|g| g.glyph != 0), "{text}");
            line.glyphs.iter().map(|g| (g.glyph, g.x, g.y)).collect::<Vec<_>>()
        };
        // a conjunct is fewer glyphs than letters, and the short i is drawn before its consonant
        assert!(glyphs("क्ष").len() < 3);
        assert_eq!(glyphs("कि").iter().map(|g| g.0).next_back(), glyphs("क").first().map(|g| g.0));
        // the letters of a word have other shapes than by themselves; the first is at the right
        let (word, alone) = (glyphs("سسس"), glyphs("س")[0].0);
        assert!(word.len() == 3 && word.iter().all(|g| g.0 != alone) && word[0].0 != word[2].0);
        // a letter of Persian joins those of Arabic
        assert!(glyphs("نگن")[1].0 != glyphs("گ")[0].0);
        // the tone goes above the vowel, which has no width
        assert!(f.line("ที่", 20.0, false).width < f.line("ทท", 20.0, false).width);
    }

    #[test]
    fn right_to_left_languages_lead_their_own_lines() {
        let first = |language: &'static str, text: &str| {
            let mut f = fonts(language);
            let (line, digit) = (f.line(text, 20.0, false), f.line("7", 20.0, false).glyphs[0].glyph);
            line.glyphs.iter().position(|g| g.face == 0 && g.glyph == digit) == Some(0)
        };
        // by its first letter the text goes to the right; in an Arabic menu it is Arabic's
        assert!(!first("ar", "7 Zip ملف") && first("en", "7 Zip ملف") && first("ar", "7 Zip"));
    }

    #[test]
    fn names_go_by_their_own_letters_and_runs_keep_their_order() {
        let mut f = fonts("ar");
        let order = |line: &Line| line.glyphs.iter().map(|p| p.glyph).collect::<Vec<_>>();
        let latin = order(&f.line("Doom", 20.0, false));
        // the menu's own line: the name it begins with comes last, at the right
        let own = f.line("Doom متوقفة", 20.0, false);
        assert_eq!(order(&own)[own.glyphs.len() - 4..], latin);
        // a title: at the left, where it begins
        let name = f.fit_name("Doom متوقفة", 20.0, false, 1000.0, false);
        assert_eq!(order(&name)[..4], latin);
        for run in [".iso", "Ctrl+Alt+Del", "C:\\"] {
            let alone = order(&f.line(run, 20.0, false));
            let line = order(&f.line(&format!("ملف {run} متوقفة"), 20.0, false));
            assert!(line.windows(alone.len()).any(|w| w == alone), "{run}");
        }
    }

    #[test]
    fn a_cut_keeps_marks_with_their_letters() {
        let mut f = fonts("hi");
        let text = "किकिकिकिकिकिकिकि";
        let whole = f.line(text, 20.0, false).width;
        let one = f.line("कि…", 20.0, false).width;
        for tenth in 3..10 {
            let line = f.fit(text, 20.0, false, whole * tenth as f32 / 10.0, false);
            let per = f.line("किकि…", 20.0, false).width - one;
            let letters = (line.width - one) / per;
            assert!((letters - letters.round()).abs() < 0.05, "{letters}");
        }
    }

    /// The area a shape covers doesn't depend on where in the pixel it is, or how large it is drawn.
    #[test]
    fn coverage_is_exact() {
        let f = fonts("en");
        let font = &f.faces[0].font;
        for c in "&Wao8ķЖ".chars() {
            let glyph = font.charmap().map_unicode(c).unwrap().to_u32();
            let area = |size: f32, shift: f32| {
                let g = rasterise(font, glyph, size, shift);
                g.coverage.iter().map(|&c| f64::from(c)).sum::<f64>() / 255.0 / f64::from(size * size)
            };
            let exact = area(400.0, 0.0);
            for (size, shift) in [(20.0, 0.0), (20.0, 0.75), (33.0, 0.5), (90.0, 0.25)] {
                assert!((area(size, shift) / exact - 1.0).abs() < 0.03, "{c} at {size}+{shift}");
            }
        }
    }

    /// Curves that are almost level, of which Chinese characters have many, at sizes between whole ones.
    #[test]
    fn almost_level_lines_fill_nothing() {
        let f = fonts("zh-CN");
        for face in &f.faces {
            for c in "创玩".chars() {
                let Some(glyph) = face.font.charmap().map_unicode(c) else { continue };
                for tenth in 100..600 {
                    let g = rasterise(&face.font, glyph.to_u32(), tenth as f32 / 10.0, 0.0);
                    let full = g.coverage.chunks_exact(g.width as usize).any(|row| row.iter().all(|&c| c == 255));
                    assert!(!full, "{c} at {tenth}/10");
                }
            }
        }
    }

    #[test]
    fn characters_without_a_font_become_dots() {
        let mut f = fonts("en");
        // private use characters: no font to find
        for c in ['\u{f8f0}', '\u{f8f1}'] {
            f.found.insert((c, false), None);
        }
        assert_eq!(f.choose("Game \u{f8f0}\u{f8f1} 2", false).0, "Game … 2");
        assert!(f.can_draw("Game \u{f8f0}"));
        assert!(!f.can_draw("\u{f8f0}\u{f8f1}"));
        assert!(!f.can_draw(""));
        assert_eq!(f.choose("a\nb", false).0, "a b");
    }

    #[test]
    fn right_to_left_text_is_put_in_order() {
        let mut f = fonts("en");
        let line = f.line("abc", 20.0, false);
        assert!(line.glyphs.windows(2).all(|w| w[0].x < w[1].x));
        // whatever fonts this computer has, it neither fails nor loses the Latin part
        for name in ["שלום abc", "abc مرحبا 123", "นี่คือเกม", "हिन्दी", "星のカービィ", "🎮 Game"] {
            assert!(f.line(name, 20.0, false).width >= 0.0, "{name}");
        }
    }

    #[test]
    fn folders_are_searched_without_fontconfig() {
        let mut system = SystemFonts::default();
        let found = system.find(&['a'], "en", false);
        for f in found.iter().take(1) {
            assert!(map(&f.path).is_ok());
        }
        assert!(map(Path::new("/nonexistent")).is_err());
    }

    #[test]
    fn every_font_is_asked_without_fontconfig() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("fonts");
        for files in [["ko-regular.otf", "latin-regular.ttf"], ["latin-regular.ttf", "ko-regular.otf"]] {
            let mut f = fonts("en");
            let builtin = f.faces.len();
            f.system = SystemFonts::without_fontconfig(files.map(|n| folder.join(n)).into());
            f.look_up(&['\u{f8f0}', 'Ж', '오', '\u{f8f1}'], false);
            let from = |c: char| f.found[&(c, false)].map(|i| f.faces[i].path.file_name().unwrap().to_str().unwrap());
            assert_eq!([from('Ж'), from('오')], [Some("latin-regular.ttf"), Some("ko-regular.otf")]);
            assert_eq!([from('\u{f8f0}'), from('\u{f8f1}')], [None, None]);
            assert_eq!(f.faces.len(), builtin + 2);
            // a font that was put away again leaves nothing behind for the next in its place
            f.look_up(&['\u{f8f2}'], false);
            assert!(f.known.borrow().keys().all(|(face, _)| *face < f.faces.len()));
        }
    }

    #[test]
    fn what_a_font_has_is_looked_at_once() {
        let mut f = fonts("en");
        assert!(f.has(0, 'a') && !f.has(0, '\u{f8f0}'));
        assert_eq!(f.known.borrow().len(), 2);
        assert!(f.has(0, 'a') && !f.has(0, '\u{f8f0}'));
        assert_eq!(f.known.borrow().len(), 2);
        f.forget();
        assert!(f.is_empty() && f.known.borrow().is_empty());
    }

    /// A title that keeps changing doesn't fill the memory.
    #[test]
    fn lines_are_not_kept_without_end() {
        let mut f = fonts("en");
        for i in 0..2 * MOST_LINES {
            f.line(&format!("{i} fps"), 14.0, false);
        }
        assert!(f.lines.len() <= MOST_LINES);
    }
}
