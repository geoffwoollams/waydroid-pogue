//! Text for hosts that draw one character at a time and can't join letters or order them: a whole line is one "letter" to
//! them, a character of the private use area.

use crate::draw::Canvas;
use crate::text::{is_cjk, is_mark, Fonts, Style, ASCENT};
use std::collections::HashMap;

const FIRST: u32 = 0xe000;
const LAST: u32 = 0xf8ff;
/// Lines are measured at this size.
const MEASURED: f32 = 64.0;
/// Around a line, of the size: marks may stand above or below what a line has room for.
const ABOVE: f32 = ASCENT + 0.35;
const BELOW: f32 = 0.65;

struct Letter {
    line: String,
    /// Of the size: how far it goes on, and where the line begins within that.
    advance: f32,
    begin: f32,
}

#[derive(Default)]
pub struct Letters {
    letters: Vec<Letter>,
    known: HashMap<(String, u32), u32>,
}

/// A letter's picture: where it is from the point on the baseline where the letter begins, and how much of each pixel it covers.
pub struct Drawn {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub advance: f32,
    pub coverage: Vec<u8>,
}

/// Whether plain letters in a row won't do, or a font for Europe's languages may lack one.
fn needs_drawing(c: char) -> bool {
    // Vietnamese has some in the middle of the others
    matches!(c, 'Ơ' | 'ơ' | 'Ư' | 'ư')
        || !matches!(c as u32, 0..=0x58f | 0x2000..=0x206f | 0x20a0..=0x20cf | 0x2100..=0x22ff | 0x25a0..=0x25ff | 0xe000..=0xf8ff)
}

/// Whether a line may end between two characters.
fn may_end(before: char, after: char) -> bool {
    if before == ' ' || before == '\u{200b}' {
        return after != ' ';
    }
    let breaks = |c: char| is_cjk(c) && !matches!(c as u32, 0x1100..=0x11ff | 0xac00..=0xd7ff);
    let stays = "、。，．・：；？！）」』】〉》…ー々ぁぃぅぇぉっゃゅょァィゥェォッャュョ”’";
    (breaks(before) || breaks(after))
        && after != ' '
        && !is_mark(after)
        && !stays.contains(after)
        && !"（「『【〈《“‘".contains(before)
}

impl Letters {
    /// `text` with a letter for each of its lines, which are broken where they are wider than `across` times the letters' size.
    /// Text any font can show stays as it is.
    pub fn prepare(&mut self, fonts: &mut Fonts, text: &str, across: f32) -> String {
        if !text.chars().any(needs_drawing) {
            return text.to_string();
        }
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            Self::wrap(fonts, paragraph.trim_end_matches('\r'), across, &mut lines);
        }
        let widths: Vec<f32> = lines.iter().map(|l| fonts.line(l, MEASURED, false).width / MEASURED).collect();
        let widest = widths.iter().copied().fold(0.0, f32::max);
        let mut out = String::new();
        for (i, (line, width)) in lines.into_iter().zip(widths).enumerate() {
            if i > 0 {
                out.push('\n');
            }
            if line.is_empty() {
                continue;
            }
            // lines from right to left begin below each other
            let advance = if fonts.is_rtl() { widest } else { width };
            match self.letter_for(line, advance, advance - width) {
                Some(c) => out.push(c),
                None => return text.to_string(),
            }
        }
        out
    }

    fn letter_for(&mut self, line: String, advance: f32, begin: f32) -> Option<char> {
        let key = (line, (advance * 1024.0) as u32);
        if let Some(number) = self.known.get(&key) {
            return char::from_u32(FIRST + number);
        }
        let number = self.letters.len() as u32;
        let c = char::from_u32(FIRST + number).filter(|c| *c as u32 <= LAST)?;
        self.letters.push(Letter { line: key.0.clone(), advance, begin });
        self.known.insert(key, number);
        Some(c)
    }

    fn wrap(fonts: &mut Fonts, paragraph: &str, across: f32, lines: &mut Vec<String>) {
        let tidy = |s: &str| s.trim().replace('\u{200b}', "");
        // (no width to keep to: nothing to measure)
        if across <= 0.0 || across.is_nan() {
            return lines.push(tidy(paragraph));
        }
        let mut start = 0;
        let mut fits = 0;
        let characters: Vec<(usize, char)> = paragraph.char_indices().collect();
        let ends = characters.windows(2).filter(|w| may_end(w[0].1, w[1].1)).map(|w| w[1].0).chain([paragraph.len()]);
        for end in ends {
            let width = fonts.line(&tidy(&paragraph[start..end]), MEASURED, false).width / MEASURED;
            if across > 0.0 && width > across && fits > start {
                lines.push(tidy(&paragraph[start..fits]));
                start = fits;
            }
            fits = end;
        }
        lines.push(tidy(&paragraph[start..]));
    }

    pub fn draw(&self, fonts: &mut Fonts, letter: u32, size: f32) -> Option<Drawn> {
        let letter = self.letters.get(letter.checked_sub(FIRST)? as usize)?;
        if !(1.0..=512.0).contains(&size) {
            return None;
        }
        let line = fonts.line(&letter.line, size, false);
        let (above, below, beside) = ((ABOVE * size).ceil(), (BELOW * size).ceil(), (size / 4.0).ceil());
        let mut canvas = Canvas::new((line.width + beside * 2.0).ceil() as i32, (above + below) as i32);
        fonts.draw_from(&mut canvas, &line, beside, above, Style { size, bold: false, rgb: 0xffffff, alpha: 1.0 });
        Some(Drawn {
            left: (letter.begin * size).round() as i32 - beside as i32,
            top: -(above as i32),
            width: canvas.width,
            height: canvas.height,
            advance: letter.advance * size,
            coverage: canvas.pixels.iter().map(|p| (p >> 24) as u8).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared(language: &'static str, text: &str, across: f32) -> (Letters, Fonts, String) {
        let mut fonts = Fonts::new(language, None, &|m| panic!("{m}"));
        let mut letters = Letters::default();
        let out = letters.prepare(&mut fonts, text, across);
        (letters, fonts, out)
    }

    #[test]
    fn plain_text_stays() {
        for text in ["OK", "Āe", "Не удалось сохранить.", "Speichern…\n\n3 KB"] {
            assert_eq!(prepared("en", text, 10.0).2, text);
        }
        assert_ne!(prepared("vi", "Thư mục", 0.0).2, "Thư mục");
        // (a long line without a width to keep to isn't measured piece by piece)
        assert_eq!(prepared("ja", &"保存".repeat(2000), 0.0).2, "\u{e000}");
    }

    #[test]
    fn each_line_is_a_letter() {
        let (mut letters, mut fonts, out) = prepared("hi", "सेव करें?\n\nStar Quest", 0.0);
        assert_eq!(out, "\u{e000}\n\n\u{e001}");
        assert_eq!(letters.prepare(&mut fonts, "सेव करें?", 0.0), "\u{e000}");
        let small = letters.draw(&mut fonts, 0xe000, 20.0).unwrap();
        let large = letters.draw(&mut fonts, 0xe000, 40.0).unwrap();
        assert!((large.advance - small.advance * 2.0).abs() < 0.1);
        assert_eq!(small.coverage.len(), (small.width * small.height) as usize);
        assert!(small.coverage.iter().any(|c| *c > 200));
        // nothing is cut off at the edges
        let (w, h) = (large.width as usize, large.height as usize);
        assert!(large.coverage[..w].iter().chain(&large.coverage[w * (h - 1)..]).all(|c| *c == 0));
        assert!((0..h).all(|y| large.coverage[y * w] == 0 && large.coverage[y * w + w - 1] == 0));
        assert!(letters.draw(&mut fonts, 0xe002, 20.0).is_none() && letters.draw(&mut fonts, 'a' as u32, 20.0).is_none());
        assert!(letters.draw(&mut fonts, 0xe000, f32::NAN).is_none());
    }

    #[test]
    fn long_lines_are_broken() {
        let long = [
            ("ar", "تعذّر حفظ البيانات. لا توجد مساحة كافية على القرص."),
            ("th", "บันทึกข้อมูลไม่ได้\u{200b}เพราะพื้นที่\u{200b}ไม่พอ"),
            ("ja", "データを保存できませんでした。空き容量が足りません。"),
            ("ko", "저장하지 못했습니다. 공간이 부족합니다."),
        ];
        for (language, text) in long {
            let (letters, mut fonts, out) = prepared(language, text, 10.0);
            assert!(out.lines().count() > 1, "{language}");
            let drawn: Vec<Drawn> =
                out.chars().filter(|c| *c != '\n').map(|c| letters.draw(&mut fonts, c as u32, 32.0).unwrap()).collect();
            assert!(drawn.iter().all(|d| d.advance <= 320.1), "{language}");
            if language == "ar" {
                // they end at the same place on the right
                let right = |d: &Drawn| d.left + d.width;
                assert!(drawn.iter().all(|d| (right(d) - right(&drawn[0])).abs() <= 2 && d.advance == drawn[0].advance));
            }
            let whole: String = letters.letters.iter().map(|l| l.line.replace(' ', "")).collect();
            assert_eq!(whole, text.replace([' ', '\u{200b}'], ""), "{language}");
        }
    }

    #[test]
    fn there_are_only_so_many() {
        let mut fonts = Fonts::new("ja", None, &|m| panic!("{m}"));
        let mut letters = Letters::default();
        for i in 0..=(LAST - FIRST) {
            assert_ne!(letters.prepare(&mut fonts, &format!("日{i}"), 0.0), format!("日{i}"));
        }
        assert_eq!(letters.prepare(&mut fonts, "日本", 0.0), "日本");
        assert_ne!(letters.prepare(&mut fonts, "日7", 0.0), "日7");
    }
}
