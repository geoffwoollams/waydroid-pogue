//! A game's own picture out of its file, without Android, for file managers: from an .apk the one Android would show, from a
//! bundle the one that comes with it, or that of the game in it.

use crate::apk::{string, u16_at, u32_at};
use crate::icon_draw;
use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::rc::Rc;

/// Android 13's number: files for a newer one aren't used.
const SDK: usize = 33;
/// The largest of each kind of file that is read.
const TABLE: u64 = 128 << 20;
const PICTURE: u64 = 32 << 20;
const DRAWING: u64 = 4 << 20;
/// Of all lists of resources together.
const TABLES: u64 = 256 << 20;
/// Of what is packed in a bundle, all together, which has to be unpacked to be read.
const PACKED: u64 = 256 << 20;
/// File managers wait for this.
const SECONDS: u32 = 20;
const MEMORY: u64 = 1 << 30;

/// To be raised when the pictures change: the copy that `setup` made isn't used any more then (see `setup::copy`).
pub const VERSION: u32 = 1;

/// `icon <file> <picture.png> [size]`
pub fn main(args: &[String]) -> Result<i32> {
    let (file, to, size) = match args {
        [file, to] => (file, to, 256),
        [file, to, size] => (file, to, size.parse().context("the size is a number")?),
        _ => bail!("icon <file> <picture.png> [size]"),
    };
    let to = Path::new(to);
    let room = to.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    alone(|| {
        let picture = of(Path::new(file), size, room)?;
        std::fs::write(to, picture).with_context(|| format!("writing {}", to.display()))
    })
}

/// In a process of its own, which can end in any way: the file can be made by anyone, to do harm.
fn alone(work: impl FnOnce() -> Result<()>) -> Result<i32> {
    // (nothing else runs in this program yet, so the child can do what it likes)
    let child = unsafe { libc::fork() };
    if child < 0 {
        return Err(io::Error::last_os_error()).context("starting a process");
    }
    if child == 0 {
        unsafe {
            // (whoever started this may have blocked it)
            let mut signals: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut signals);
            libc::sigaddset(&mut signals, libc::SIGALRM);
            libc::sigprocmask(libc::SIG_UNBLOCK, &signals, std::ptr::null_mut());
            libc::signal(libc::SIGALRM, libc::SIG_DFL);
            libc::alarm(SECONDS);
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            // no notice of a crash
            libc::prctl(libc::PR_SET_DUMPABLE, 0);
            let most = libc::rlimit { rlim_cur: MEMORY, rlim_max: MEMORY };
            libc::setrlimit(libc::RLIMIT_AS, &most);
        }
        let code = match work() {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("waydroid-pogue: {e:#}");
                1
            }
        };
        unsafe { libc::_exit(code) };
    }
    let mut status = 0;
    while unsafe { libc::waitpid(child, &mut status, 0) } < 0 {
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e.into());
        }
    }
    if !libc::WIFEXITED(status) {
        bail!("the picture can't be drawn");
    }
    Ok(libc::WEXITSTATUS(status))
}

/// A PNG, at most `size` wide and high. `room`: a folder where a part of a bundle can be unpacked.
pub fn of(file: &Path, size: u32, room: &Path) -> Result<Vec<u8>> {
    let size = size.clamp(16, 1024);
    let whole = Part::whole(File::open(file).with_context(|| format!("opening {}", file.display()))?)?;
    let mut zip = open(whole.clone())?;
    if zip.index_for_name("AndroidManifest.xml").is_some() {
        return icon_draw::png(&Game::new(vec![zip])?.icon(size)?);
    }
    if let Some(p) = content(&mut zip, "icon.png", PICTURE).ok().and_then(|b| icon_draw::picture(&b).ok()) {
        return icon_draw::png(&icon_draw::smaller(p, size));
    }
    icon_draw::png(&Game::new(parts(&whole, &mut zip, room)?)?.icon(size)?)
}

/// The game in a bundle, and what goes with it for some screens.
fn parts(whole: &Part, zip: &mut Zip, room: &Path) -> Result<Vec<Zip>> {
    let mut found = Vec::new();
    for i in 0..zip.len() {
        let e = zip.by_index_raw(i)?;
        let Ok(name) = e.name().map(|n| n.to_string()) else { continue };
        if name.ends_with(".apk") && !name.contains('/') {
            found.push((name, e.size(), i));
        }
    }
    let part = |n: &str| n.starts_with("config.") || n.starts_with("split_");
    let (base, _, first) = found.iter().filter(|(n, ..)| !part(n)).max_by_key(|(n, size, _)| (n == "base.apk", *size)).context("no game in the bundle")?;
    let mut left = PACKED;
    let mut all = vec![open(inner(whole, zip, *first, room, &mut left)?)?];
    for (_, _, i) in found.iter().filter(|(n, ..)| n != base && part(n) && n.ends_with("dpi.apk")).take(8) {
        // (the game has a picture without them too)
        all.extend(inner(whole, zip, *i, room, &mut left).and_then(open).ok());
    }
    Ok(all)
}

fn inner(whole: &Part, zip: &mut Zip, i: usize, room: &Path, left: &mut u64) -> Result<Part> {
    let mut e = zip.by_index(i)?;
    if e.compression() == zip::CompressionMethod::Stored {
        let from = e.data_start().context("a damaged bundle")?;
        return whole.part(from, e.size());
    }
    if e.size() > *left {
        bail!("the game in the bundle is too large to unpack for its picture");
    }
    // (without a name: gone when it is closed)
    let mut to = File::options().read(true).write(true).custom_flags(libc::O_TMPFILE).mode(0o600).open(room)?;
    *left -= io::copy(&mut (&mut e).take(*left), &mut to)?;
    Part::whole(to)
}

// ---------------------------------------------------------------------------------------
// The files

type Zip = zip::ZipArchive<BufReader<Part>>;

/// A file, or a stretch of one.
#[derive(Clone)]
struct Part {
    file: Rc<File>,
    from: u64,
    len: u64,
    at: u64,
}

impl Part {
    fn whole(file: File) -> Result<Part> {
        let len = file.metadata()?.len();
        Ok(Part { file: Rc::new(file), from: 0, len, at: 0 })
    }

    fn part(&self, from: u64, len: u64) -> Result<Part> {
        if from.checked_add(len).is_none_or(|end| end > self.len) {
            bail!("a damaged bundle");
        }
        Ok(Part { file: self.file.clone(), from: self.from + from, len, at: 0 })
    }
}

impl Read for Part {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        let n = to.len().min(self.len.saturating_sub(self.at).try_into().unwrap_or(usize::MAX));
        let n = self.file.read_at(&mut to[..n], self.from + self.at)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Part {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.at.checked_add_signed(n),
        };
        self.at = at.filter(|a| *a <= i64::MAX as u64).ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

fn open(part: Part) -> Result<Zip> {
    zip::ZipArchive::new(BufReader::new(part)).context("not an Android file, or a damaged one")
}

fn content(zip: &mut Zip, name: &str, most: u64) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    zip.by_name(name)?.take(most + 1).read_to_end(&mut out)?;
    if out.len() as u64 > most {
        bail!("{name} is too large");
    }
    Ok(out)
}

/// A game's files, with those for some screens after them.
pub struct Game {
    zips: Vec<Zip>,
    tables: Vec<Vec<u8>>,
}

/// What something in the list of resources, or in one of Android's XML files, is set to.
#[derive(Debug, Clone, PartialEq)]
pub struct Value {
    pub kind: u8,
    pub data: u32,
    pub text: Option<String>,
    /// Of the screens it is for. 0: any
    pub density: usize,
}

pub const REFERENCE: [u8; 2] = [0x01, 0x07];
pub const TEXT: u8 = 0x03;

pub enum Content {
    Drawing(Element),
    Picture(Vec<u8>),
}

impl Game {
    fn new(mut zips: Vec<Zip>) -> Result<Game> {
        // (a game without any resources has no picture either)
        let mut left = TABLES;
        let tables = zips.iter_mut().map(|z| {
            let t = content(z, "resources.arsc", TABLE.min(left)).unwrap_or_default();
            left -= t.len() as u64;
            t
        });
        let tables = tables.collect();
        Ok(Game { zips, tables })
    }

    fn icon(&mut self, size: u32) -> Result<icon_draw::Pixmap> {
        const ICON: u32 = 0x0101_0002;
        let manifest = tree(&content(&mut self.zips[0], "AndroidManifest.xml", DRAWING * 4)?).context("an Android file that can't be read")?;
        let app = manifest.inside.iter().find(|e| e.name == "application").context("no game in the file")?;
        // (some have it only at what is started)
        let icon = std::iter::once(app).chain(&app.inside).find_map(|e| e.get(ICON)).context("the game has no picture")?.clone();
        icon_draw::draw(self, &icon, size)
    }

    /// What a number stands for, the best first: drawings that fit any size, then the largest pictures.
    pub fn values(&self, id: u32) -> Vec<Value> {
        let mut all: Vec<_> = self.tables.iter().flat_map(|t| in_table(t, id).unwrap_or_default()).collect();
        all.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
        all.into_iter().map(|((_, density, _), v)| Value { density: if density == usize::MAX { 0 } else { density }, ..v }).collect()
    }

    pub fn file(&mut self, name: &str) -> Result<Content> {
        let zip = self.zips.iter_mut().find(|z| z.index_for_name(name).is_some()).with_context(|| format!("{name} isn't there"))?;
        if name.ends_with(".xml") {
            let mut e = tree(&content(zip, name, DRAWING)?).with_context(|| format!("{name} can't be read"))?;
            self.numbers(&mut e);
            return Ok(Content::Drawing(e));
        }
        Ok(Content::Picture(content(zip, name, PICTURE)?))
    }

    /// Puts lengths and other numbers in place of what only names them.
    fn numbers(&self, e: &mut Element) {
        for (_, v) in &mut e.attributes {
            let mut found = v.clone();
            for _ in 0..4 {
                if !REFERENCE.contains(&found.kind) {
                    break;
                }
                let Some(next) = self.values(found.data).into_iter().next() else { break };
                found = next;
            }
            if matches!(found.kind, 0x04..=0x06 | 0x10..=0x12) {
                *v = found;
            }
        }
        for i in &mut e.inside {
            self.numbers(i);
        }
    }
}

// ---------------------------------------------------------------------------------------
// Android's binary forms

/// The pieces a file, or a piece of one, is made of: what each is, and its bytes.
fn chunks(b: &[u8], mut at: usize) -> impl Iterator<Item = (usize, &[u8])> {
    std::iter::from_fn(move || {
        let size = u32_at(b, at.checked_add(4)?)? as usize;
        let chunk = b.get(at..at.checked_add(size)?).filter(|c| c.len() >= 8)?;
        at += size;
        Some((u16_at(chunk, 0)?, chunk))
    })
}

pub struct Element {
    pub name: String,
    /// By Android's numbers for them, since their names may be left out.
    attributes: Vec<(u32, Value)>,
    pub inside: Vec<Element>,
}

impl Element {
    pub fn get(&self, id: u32) -> Option<&Value> {
        self.attributes.iter().find(|(i, _)| *i == id).map(|(_, v)| v)
    }
}

fn tree(xml: &[u8]) -> Option<Element> {
    const STRINGS: usize = 0x0001;
    const NUMBERS: usize = 0x0180;
    const START: usize = 0x0102;
    const END: usize = 0x0103;
    const DEEP: usize = 40;
    let (mut strings, mut numbers): (&[u8], &[u8]) = (&[], &[]);
    let mut open: Vec<Element> = Vec::new();
    for (kind, chunk) in chunks(xml, u16_at(xml, 2)?) {
        match kind {
            STRINGS => strings = chunk,
            NUMBERS => numbers = &chunk[8..],
            START => {
                if open.len() >= DEEP {
                    return None;
                }
                let (first, each) = (16 + u16_at(chunk, 24)?, u16_at(chunk, 26).filter(|n| *n >= 20)?);
                let mut attributes = Vec::new();
                for n in 0..u16_at(chunk, 28)? {
                    let a = chunk.get(first + n * each..)?;
                    let id = (u32_at(a, 4)? as usize).checked_mul(4).and_then(|n| u32_at(numbers, n));
                    if let Some(id) = id {
                        attributes.push((id, value(a.get(12..)?, strings)?));
                    }
                }
                open.push(Element { name: string(strings, u32_at(chunk, 20)? as usize)?, attributes, inside: Vec::new() });
            }
            END => {
                let done = open.pop()?;
                match open.last_mut() {
                    Some(e) => e.inside.push(done),
                    None => return Some(done),
                }
            }
            _ => {}
        }
    }
    None
}

fn value(b: &[u8], strings: &[u8]) -> Option<Value> {
    let (kind, data) = (*b.get(3)?, u32_at(b, 4)?);
    Some(Value { kind, data, text: if kind == TEXT { string(strings, data as usize) } else { None }, density: 0 })
}

/// Everything a table has for a number, and how well each fits.
fn in_table(table: &[u8], id: u32) -> Option<Vec<((bool, usize, usize), Value)>> {
    const STRINGS: usize = 0x0001;
    const PACKAGE: usize = 0x0200;
    const TYPE: usize = 0x0201;
    let (package, kind, entry) = (id >> 24, (id >> 16 & 0xff) as u8, id as usize & 0xffff);
    let mut strings: &[u8] = &[];
    let mut out = Vec::new();
    for (what, chunk) in chunks(table, u16_at(table, 2)?) {
        if what == STRINGS {
            strings = chunk;
        }
        if what != PACKAGE || u32_at(chunk, 8)? != package {
            continue;
        }
        for (what, t) in chunks(chunk, u16_at(chunk, 2)?) {
            if what == TYPE && t.get(8) == Some(&kind) {
                if let Some(found) = fits(t).and_then(|rank| Some((rank, in_type(t, entry, strings)?))) {
                    out.push(found);
                }
            }
        }
    }
    Some(out)
}

/// None: only for other screens, such as in the dark, or a newer Android.
fn fits(t: &[u8]) -> Option<(bool, usize, usize)> {
    const ANY: usize = 0xfffe;
    const NONE: usize = 0xffff;
    let settings = t.get(20..20 + (u32_at(t, 20)? as usize).min(64))?;
    let byte = |n: usize| settings.get(n).copied().unwrap_or(0);
    let (density, sdk, mode) = (u16_at(settings, 14)?, u16_at(settings, 24).unwrap_or(0), byte(29));
    if sdk > SDK || mode & 0x30 == 0x20 || mode & 0x0f > 1 {
        return None;
    }
    let usual = u32_at(settings, 8)? == 0 && byte(12) == 0;
    Some((usual, match density { ANY => usize::MAX, 0 | NONE => 160, d => d }, sdk))
}

fn in_type(t: &[u8], entry: usize, strings: &[u8]) -> Option<Value> {
    const SPARSE: u8 = 1;
    const SHORT: u8 = 2;
    let (offsets, count, start) = (u16_at(t, 2)?, u32_at(t, 12)? as usize, u32_at(t, 16)? as usize);
    let at = if t[9] & SPARSE != 0 {
        (0..count.min(0x10000)).map_while(|n| Some((u16_at(t, offsets + n * 4)?, u16_at(t, offsets + n * 4 + 2)?))).find(|(n, _)| *n == entry)?.1 * 4
    } else if entry >= count {
        return None;
    } else if t[9] & SHORT != 0 {
        u16_at(t, offsets + entry * 2).filter(|o| *o != 0xffff)? * 4
    } else {
        u32_at(t, offsets + entry * 4).filter(|o| *o != u32::MAX)? as usize
    };
    let e = t.get(start.checked_add(at)?..)?;
    let flags = u16_at(e, 2)?;
    if flags & 8 != 0 {
        // (Android 14's short form)
        let (kind, data) = ((flags >> 8) as u8, u32_at(e, 4)?);
        return Some(Value { kind, data, text: if kind == TEXT { string(strings, data as usize) } else { None }, density: 0 });
    }
    // (one with several parts is a style or a list: no picture)
    if flags & 1 != 0 { None } else { value(e.get(u16_at(e, 0)?..)?, strings) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const APK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/open/files/icon.apk");

    fn pixel(png: &[u8], x: u32, y: u32) -> [u8; 4] {
        let c = icon_draw::picture(png).unwrap().pixel(x, y).unwrap().demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }

    fn zip(to: &Path, files: &[(String, Vec<u8>)]) {
        let mut z = zip::ZipWriter::new(File::create(to).unwrap());
        for (name, b) in files {
            z.start_file(name.as_str(), zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b).unwrap();
        }
        z.finish().unwrap();
    }

    #[test]
    fn layers_and_drawings() {
        let dir = crate::sys::test_dir("icon");
        let p = of(Path::new(APK), 144, &dir).unwrap();
        // what is seen is 72 wide of the layers' 108, so 2 pixels are 1 in the drawing, whose middle is the picture's
        assert_eq!(pixel(&p, 0, 0)[3], 0);
        let ([r, _, b, _], [r2, _, b2, _]) = (pixel(&p, 4, 72), pixel(&p, 139, 72));
        assert!(r > 180 && b < 75 && r2 < 75 && b2 > 180, "{r} {b} {r2} {b2}");
        assert_eq!(pixel(&p, 72, 72 + 2 * 8), [0, 255, 0, 255]); // the ring
        assert_eq!(pixel(&p, 72, 72 + 2 * 18)[1], 0); // its hole
        assert_eq!(pixel(&p, 72, 72 + 2 * 29)[1], 0); // cut off
        assert_eq!(pixel(&p, 72 + 2 * 11, 72 + 2 * 18), [0, 255, 0, 255]);

        // the same out of a bundle, packed or not, and the bundle's own picture first
        let game = std::fs::read(APK).unwrap();
        let bundle = dir.join("a.xapk");
        zip(&bundle, &[("com.example.apk".into(), game.clone()), ("config.xhdpi.apk".into(), b"damaged".to_vec())]);
        assert_eq!(of(&bundle, 144, &dir).unwrap(), p);
        zip(&bundle, &[("com.example.apk".into(), game.clone())]);
        assert_eq!(of(&bundle, 144, &dir).unwrap(), p);
        let mut small = Vec::new();
        image_webp::WebPEncoder::new(&mut small).encode(&[9, 8, 7, 255].repeat(6), 3, 2, image_webp::ColorType::Rgba8).unwrap();
        zip(&bundle, &[("com.example.apk".into(), game), ("icon.png".into(), small)]);
        let own = of(&bundle, 144, &dir).unwrap();
        assert_eq!((icon_draw::picture(&own).unwrap().width(), pixel(&own, 2, 1)), (3, [9, 8, 7, 255]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Whatever is in a file, this ends, and without a crash.
    #[test]
    fn damaged_files() {
        let dir = crate::sys::test_dir("icon-damaged");
        let mut from = zip::ZipArchive::new(File::open(APK).unwrap()).unwrap();
        let mut files = Vec::new();
        for i in 0..from.len() {
            let mut e = from.by_index(i).unwrap();
            let mut b = Vec::new();
            e.read_to_end(&mut b).unwrap();
            files.push((e.name().unwrap().to_string(), b));
        }
        let bad = dir.join("bad.apk");
        for n in 0..files.len() {
            for at in (0..files[n].1.len()).step_by(3) {
                for with in [0xff, 0x01, 0x80] {
                    files[n].1[at] ^= with;
                    zip(&bad, &files);
                    let _ = of(&bad, 16, &dir);
                    files[n].1[at] ^= with;
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn paths_that_make_no_sense() {
        for d in ["", "M", "M1", "z", "M0,0L1e39,2", "M0 0a1 1 0 2 0 1 1", "M0,0A1e30,1e-30 0 1 1 9,9", "M1-1.5.5e", "L1,1 1,1", "MéM1,1"] {
            icon_draw::path(d);
        }
    }
}
