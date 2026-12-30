//! Small files that make a release's file from the one of the release before it, and the way back through the releases to the one
//! that is here.
//!
//! A file's contents are what is in it once xz has unpacked it (a .tar, an .img), or the file itself when it isn't an .xz.
//! A release has `NAME.from-TAG.delta`, and in its `SHA256SUMS` the checksums of all its files, with those of what is in the .xz
//! ones in comments. A delta is a head, a packed table of pieces that are the new contents one after the other, and the pieces' data: new bytes, bytes as they are
//! in the old contents, or bytes packed with a part of the old contents as their prefix. Whatever it says is looked at before
//! anything is made of it, and nothing in it makes this need more than a few hundred MB of memory.
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use zstd::zstd_safe;

const MIB: u64 = 1 << 20;
/// The most new bytes in a piece, old ones it is packed with, bytes of the table, and bytes of new contents.
const PIECE: u64 = 64 * MIB;
const PREFIX: u64 = 192 * MIB;
const TABLE: u64 = 64 * MIB;
pub const LARGEST: u64 = 4 << 30;
/// How many releases it goes back.
pub const MOST_STEPS: usize = 8;
const CHUNK: usize = 1 << 20;

#[derive(Debug, PartialEq, Clone)]
pub enum Not {
    Stopped,
    /// It isn't what it should be, or the disk is full: for the log.
    Wrong(String),
}

fn wrong(what: impl std::fmt::Display) -> Not {
    Not::Wrong(what.to_string())
}

type Stop<'a> = &'a dyn Fn() -> bool;

fn hex(h: Sha256) -> String {
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn is_sum(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Digits and nothing else.
fn number(s: &str) -> Option<u64> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
}

// -------------------------------------------------------------------------------------------------------------- releases

/// Where a release's file is: https://github.com/OWNER/REPOSITORY/releases/download/TAG/FILE.
#[derive(Clone, Debug, PartialEq)]
pub struct Address {
    /// All before the tag.
    base: String,
    pub tag: String,
    pub file: String,
}

impl Address {
    /// `owner`: how the address of everything that is looked at begins, as "https://github.com/OWNER/".
    pub fn of(url: &str, owner: &str) -> Option<Address> {
        let rest = url.strip_prefix(owner)?;
        let [repository, "releases", "download", tag, file] = rest.split('/').collect::<Vec<_>>()[..] else { return None };
        let plain = |s: &str| !s.is_empty() && !s.starts_with('.') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        (plain(repository) && is_tag(tag) && plain(file))
            .then(|| Address { base: format!("{owner}{repository}/releases/download/"), tag: tag.into(), file: file.into() })
    }
    /// Another file, of this release or another one.
    pub fn url(&self, tag: &str, file: &str) -> String {
        format!("{}{tag}/{file}", self.base)
    }
    /// What the file's contents are called.
    pub fn contents(&self) -> &str {
        self.file.strip_suffix(".xz").unwrap_or(&self.file)
    }
    fn stem(&self) -> &str {
        self.contents().strip_suffix(".tar").unwrap_or(self.contents())
    }
}

pub fn is_tag(t: &str) -> bool {
    (1..=63).contains(&t.len()) && !t.starts_with(['.', '-']) && !t.contains("..") && t.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
}

/// Whether one tag is older than another, by the numbers in them; None when they aren't of the same kind.
fn is_older(a: &str, b: &str) -> Option<bool> {
    let parts = |t: &str| {
        let words: Vec<String> = t.split(|c: char| c.is_ascii_digit()).filter(|w| !w.is_empty()).map(String::from).collect();
        let numbers: Vec<u64> = t.split(|c: char| !c.is_ascii_digit()).filter_map(number).collect();
        (words, numbers)
    };
    let ((a, m), (b, n)) = (parts(a), parts(b));
    (a == b).then_some(m < n)
}

/// Whether this tag is that version's: a program's own version has no "v".
fn is_version(tag: &str, version: &str) -> bool {
    tag == version || tag.strip_prefix('v') == Some(version)
}

/// The checksum of this name in a SHA256SUMS.
pub fn sum_in(sums: &str, name: &str) -> Option<String> {
    lines_of(sums).find(|(_, n)| *n == name).map(|(s, _)| s.to_string())
}

/// What a SHA256SUMS or a list of downloads says is in the file with this checksum, in a line that is a comment to everything else:
/// `#contents <the file's> <that of its contents>`. Two that disagree are none.
pub fn contents_in<'a>(text: &'a str, file: &str) -> Option<&'a str> {
    let mut all = text.lines().filter_map(|l| l.strip_prefix("#contents ")?.split_once(' ')).filter(|(f, c)| *f == file && is_sum(f) && is_sum(c)).map(|(_, c)| c);
    let first = all.next()?;
    all.all(|c| c == first).then_some(first)
}

fn lines_of(sums: &str) -> impl Iterator<Item = (&str, &str)> {
    sums.lines().filter_map(|l| {
        let (sum, name) = l.split_once(' ')?;
        let name = name.trim_start_matches([' ', '*']).trim_end();
        is_sum(sum).then_some((sum, name))
    })
}

/// One delta: what it is called, and what it goes from and to.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub from: String,
    pub to: String,
    pub file: String,
    pub sha256: String,
}

/// The deltas from one of the versions that are here to this address's release, the oldest first. `sums_of`: a release's SHA256SUMS.
pub fn steps(at: &Address, here: &[String], sums_of: &mut dyn FnMut(&str) -> Option<String>) -> Option<Vec<Step>> {
    let (mut out, mut tag) = (Vec::new(), at.tag.clone());
    while out.len() < MOST_STEPS {
        let sums = sums_of(&tag)?;
        let before: Vec<(&str, &str)> = lines_of(&sums).filter_map(|(sum, name)| {
            let from = name.strip_prefix(at.stem())?.strip_prefix(".from-")?.strip_suffix(".delta")?;
            let new = |s: &Step| s.to != from && s.from != from;
            (is_tag(from) && from != tag && is_older(from, &tag) != Some(false) && out.iter().all(new)).then_some((from, sum))
        }).collect();
        let is_here = |from: &str| here.iter().any(|v| is_version(from, v));
        let (from, sum) = before.iter().find(|b| is_here(b.0)).or(before.first())?;
        out.push(Step { from: from.to_string(), to: tag, file: format!("{}.from-{from}.delta", at.stem()), sha256: sum.to_string() });
        if is_here(from) {
            out.reverse();
            return Some(out);
        }
        // (what is here is newer than that: it isn't on the way)
        if here.iter().all(|v| is_older(from, v) == Some(true) || is_older(from.strip_prefix('v').unwrap_or(from), v) == Some(true)) {
            return None;
        }
        tag = from.to_string();
    }
    None
}

// ------------------------------------------------------------------------------------------------------------- one delta

/// How large some contents are, and their checksum.
#[derive(Clone, Debug, PartialEq)]
pub struct Contents {
    pub size: u64,
    pub sha256: String,
}

pub struct Delta {
    file: File,
    length: u64,
    pub from: String,
    pub to: String,
    pub old: Contents,
    pub new: Contents,
    /// The table's size, how large it is packed, and where it begins.
    table: (u64, u64, u64),
}

#[derive(Debug, PartialEq)]
enum Piece {
    New { size: u64, packed: u64 },
    Same { size: u64, at: u64 },
    Like { size: u64, packed: u64, at: u64, length: u64 },
}

impl Delta {
    /// Its head, looked through.
    pub fn open(file: &Path) -> Result<Delta, Not> {
        let file = File::open(file).map_err(wrong)?;
        let length = file.metadata().map_err(wrong)?.len();
        // (its seven lines are shorter than this)
        let mut head = BufReader::new((&file).take(1024));
        let mut at = 0;
        let mut line = |begins: &str| -> Result<String, Not> {
            let mut l = Vec::new();
            at += head.read_until(b'\n', &mut l).map_err(wrong)? as u64;
            let l = String::from_utf8(l).map_err(|_| wrong("its head isn't text"))?;
            l.strip_suffix('\n').and_then(|l| l.strip_prefix(begins)).map(String::from).ok_or_else(|| wrong("its head")) // not translated: for the log
        };
        if !line("pogue-delta ")?.eq("1") {
            return Err(wrong("it is of a later kind"));
        }
        let (from, to) = (line("from ")?, line("to ")?);
        let contents = |l: String| {
            let (size, sum) = l.split_once(' ')?;
            Some(Contents { size: number(size).filter(|n| *n <= LARGEST)?, sha256: Some(sum).filter(|s| is_sum(s))?.into() })
        };
        let old = contents(line("old ")?).ok_or_else(|| wrong("its old contents"))?; // not translated: for the log
        let new = contents(line("new ")?).ok_or_else(|| wrong("its new contents"))?; // not translated: for the log
        let table = line("table ")?;
        let (size, packed) = table.split_once(' ').and_then(|(s, p)| Some((number(s)?, number(p)?))).ok_or_else(|| wrong("its table"))?; // not translated: for the log
        if !line("")?.is_empty() || !is_tag(&from) || !is_tag(&to) {
            return Err(wrong("its head"));
        }
        if size > TABLE || packed > most_packed(size) || at.checked_add(packed).is_none_or(|end| end > length) {
            return Err(wrong("its table's size"));
        }
        Ok(Delta { file, length, from, to, old, new, table: (size, packed, at) })
    }

    /// The table, every line of it looked at.
    fn table(&self) -> Result<String, Not> {
        let (size, packed, at) = self.table;
        let mut table = Vec::new();
        unpack_frame(&read_at(&self.file, at, packed)?, &[], size, &mut table)?;
        let table = String::from_utf8(table).map_err(|_| wrong("its table isn't text"))?;
        if !table.is_empty() && !table.ends_with('\n') {
            return Err(wrong("its table's end"));
        }
        let (mut made, mut data) = (0u64, at + packed);
        for l in table.split_terminator('\n') {
            let (size, packed) = match self.piece(l).ok_or_else(|| wrong("a line of its table"))? { // not translated: for the log
                Piece::New { size, packed } | Piece::Like { size, packed, .. } => (size, packed),
                Piece::Same { size, .. } => (size, 0),
            };
            // (none of them is larger than a few hundred MB)
            (made, data) = (made + size, data + packed);
            if made > self.new.size || data > self.length {
                return Err(wrong("its pieces are more than there is"));
            }
        }
        if made != self.new.size || data != self.length {
            return Err(wrong("its pieces aren't all of it"));
        }
        Ok(table)
    }

    fn piece(&self, line: &str) -> Option<Piece> {
        let (kind, rest) = line.split_once(' ')?;
        let mut next = {
            let mut rest = Some(rest);
            move |last: bool| -> Option<&str> {
                let r = rest?;
                let (word, more) = if last { (r, None) } else { r.split_once(' ').map_or((r, None), |(w, m)| (w, Some(m))) };
                rest = more;
                Some(word)
            }
        };
        let size = number(next(false)?).filter(|n| (1..=PIECE).contains(n))?;
        let in_old = |at: u64, length: u64| at.checked_add(length).is_some_and(|end| end <= self.old.size);
        let piece = match kind {
            "d" => Piece::New { size, packed: number(next(false)?)? },
            "c" => Piece::Same { size, at: number(next(false)?).filter(|at| in_old(*at, size))? },
            "p" => {
                let (packed, at, length) = (number(next(false)?)?, number(next(false)?)?, number(next(false)?)?);
                Piece::Like { size, packed, at, length: Some(length).filter(|l| *l <= PREFIX && in_old(at, *l))? }
            }
            _ => return None,
        };
        let path = next(true);
        let right = match piece {
            Piece::New { packed, .. } => path.is_none() && packed <= most_packed(size),
            Piece::Same { .. } => is_place(path?),
            Piece::Like { packed, .. } => is_place(path?) && packed <= most_packed(size),
        };
        right.then_some(piece)
    }

    /// Make the new contents in `out`, which is empty, from the old ones, whose size and checksum were compared already.
    /// `made` gets the bytes there so far.
    pub fn apply(&self, old: &File, out: &mut File, stop: Stop, made: &mut dyn FnMut(u64)) -> Result<(), Not> {
        let table = self.table()?;
        let mut data = self.table.2 + self.table.1;
        let mut out = Written { out, sum: Sha256::new(), size: 0 };
        let mut new = Vec::new();
        for l in table.split_terminator('\n') {
            if stop() {
                return Err(Not::Stopped);
            }
            match self.piece(l).ok_or_else(|| wrong("a line of its table"))? { // not translated: for the log
                Piece::New { size, packed } => {
                    unpack_frame(&read_at(&self.file, data, packed)?, &[], size, &mut new)?;
                    data += packed;
                    out.add(&new)?;
                }
                Piece::Like { size, packed, at, length } => {
                    let (frame, prefix) = (read_at(&self.file, data, packed)?, read_at(old, at, length)?);
                    unpack_frame(&frame, &prefix, size, &mut new)?;
                    data += packed;
                    out.add(&new)?;
                }
                Piece::Same { size, at } => {
                    let mut done = 0;
                    while done < size {
                        let n = (size - done).min(CHUNK as u64);
                        new.resize(n as usize, 0);
                        old.read_exact_at(&mut new, at + done).map_err(wrong)?;
                        out.add(&new)?;
                        done += n;
                        if stop() {
                            return Err(Not::Stopped);
                        }
                    }
                }
            }
            made(out.size);
        }
        let is = Contents { size: out.size, sha256: hex(out.sum) };
        if is == self.new { Ok(()) } else { Err(wrong("what it makes has another checksum")) }
    }
}

/// `-`, or `AT NAME`: where these bytes are in the installed folder.
fn is_place(p: &str) -> bool {
    p == "-" || p.split_once(' ').is_some_and(|(at, name)| {
        number(at).is_some() && !name.chars().any(char::is_control) && name.split('/').all(|part| !["", ".", ".."].contains(&part))
    })
}

/// No packed bytes are more than this: what can't be made smaller goes as it is, a block at a time.
fn most_packed(size: u64) -> u64 {
    size + size / 64 + 4096
}

fn read_at(f: &File, at: u64, length: u64) -> Result<Vec<u8>, Not> {
    let mut b = vec![0; length as usize];
    f.read_exact_at(&mut b, at).map_err(wrong)?;
    Ok(b)
}

/// One frame, which is all of `frame` and gives `size` bytes, into `new`.
fn unpack_frame(frame: &[u8], prefix: &[u8], size: u64, new: &mut Vec<u8>) -> Result<(), Not> {
    let bad = |c| wrong(zstd_safe::get_error_name(c));
    if zstd_safe::find_frame_compressed_size(frame).map_err(bad)? != frame.len() {
        return Err(wrong("more than one frame"));
    }
    new.clear();
    // (room for exactly what it says it is: a frame with more fails)
    new.resize(size as usize, 0);
    let mut d = zstd_safe::DCtx::create();
    if !prefix.is_empty() {
        d.ref_prefix(prefix).map_err(bad)?;
    }
    let n = d.decompress(&mut new[..], frame).map_err(bad)?;
    if n as u64 == size { Ok(()) } else { Err(wrong("a frame with less in it")) }
}

struct Written<'a> {
    out: &'a mut File,
    sum: Sha256,
    size: u64,
}

impl Written<'_> {
    fn add(&mut self, b: &[u8]) -> Result<(), Not> {
        self.out.write_all(b).map_err(wrong)?;
        self.sum.update(b);
        self.size += b.len() as u64;
        Ok(())
    }
}

// ------------------------------------------------------------------------------------------------------------- contents

/// Everything from `from` to `out`, at most `most` bytes: how much it was, and its checksum.
fn pour(mut from: impl Read, out: &mut dyn Write, most: u64, stop: Stop, done: &mut dyn FnMut(u64)) -> Result<Contents, Not> {
    let (mut sum, mut size, mut buf) = (Sha256::new(), 0u64, vec![0; CHUNK]);
    loop {
        if stop() {
            return Err(Not::Stopped);
        }
        let n = match from.read(&mut buf) {
            Ok(0) => return Ok(Contents { size, sha256: hex(sum) }),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(wrong(e)),
        };
        size += n as u64;
        if size > most {
            return Err(wrong("more than it may be"));
        }
        sum.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(wrong)?;
        done(size);
    }
}

/// How large a file is, and its checksum.
pub fn look(mut file: &File, stop: Stop) -> Result<Contents, Not> {
    file.seek(SeekFrom::Start(0)).map_err(wrong)?;
    pour(file, &mut std::io::sink(), u64::MAX, stop, &mut |_| {})
}

/// Whether there is a program here that unpacks .xz files.
pub fn has_xz() -> bool {
    Command::new("xz").arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// What is in an .xz file, with the system's xz (images are packed with its x86 filter).
pub fn unpack_xz(file: &Path, out: &mut File, most: u64, stop: Stop, done: &mut dyn FnMut(u64)) -> Result<Contents, Not> {
    let input = File::open(file).map_err(wrong)?;
    // (with every processor it may need gigabytes. One older than 5.4 doesn't know of this, and uses only one)
    static LIMIT: OnceLock<bool> = OnceLock::new();
    const MEMORY: &str = "--memlimit-mt-decompress=300MiB";
    let limit = LIMIT.get_or_init(|| Command::new("xz").args([MEMORY, "--version"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success()));
    let mut child = Command::new("xz").args(["-dc", "-T0"]).args(limit.then_some(MEMORY)).stdin(input).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| wrong(format!("xz: {e}")))?;
    let r = child.stdout.take().ok_or_else(|| wrong("xz")).and_then(|o| pour(o, out, most, stop, done));
    if r.is_err() {
        let _ = child.kill();
    }
    let ended = child.wait().map_err(wrong)?;
    r.and_then(|c| if ended.success() { Ok(c) } else { Err(wrong("xz can't unpack it")) })
}

/// What is in a file that `pack` made.
pub fn unpack(file: &Path, out: &mut File, most: u64, stop: Stop, done: &mut dyn FnMut(u64)) -> Result<Contents, Not> {
    let d = zstd::Decoder::new(File::open(file).map_err(wrong)?).map_err(wrong)?;
    pour(d, out, most, stop, done)
}

/// Some contents packed, for the next delta. Those packed are what is told: they are compared with what they should be then.
pub fn pack(mut contents: &File, to: &Path, stop: Stop) -> Result<Contents, Not> {
    contents.seek(SeekFrom::Start(0)).map_err(wrong)?;
    let mut e = zstd::Encoder::new(File::create(to).map_err(wrong)?, 3).map_err(wrong)?;
    let c = pour(contents, &mut e, u64::MAX, stop, &mut |_| {})?;
    e.finish().map_err(wrong)?;
    Ok(c)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::path::PathBuf;

    pub fn sum(b: &[u8]) -> String {
        hex(Sha256::new_with_prefix(b))
    }

    pub struct Dir(pub PathBuf);
    impl Dir {
        pub fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("pogue-delta-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        pub fn file(&self, name: &str, data: &[u8]) -> PathBuf {
            let f = self.0.join(name);
            std::fs::write(&f, data).unwrap();
            f
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Bytes that are nowhere else.
    pub fn bytes(seed: u32, len: usize) -> Vec<u8> {
        let mut x = seed.wrapping_mul(2654435761) | 1;
        (0..len).map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 11) as u8
        }).collect()
    }

    pub fn frame(new: &[u8], prefix: &[u8]) -> Vec<u8> {
        let mut c = zstd_safe::CCtx::create();
        c.set_parameter(zstd_safe::CParameter::WindowLog(24)).unwrap();
        if !prefix.is_empty() {
            c.ref_prefix(prefix).unwrap();
        }
        let mut out = vec![0; zstd_safe::compress_bound(new.len())];
        let n = c.compress2(&mut out[..], new).unwrap();
        out.truncate(n);
        out
    }

    /// A delta with this table and data.
    pub fn delta_of(tags: (&str, &str), old: &[u8], new: &[u8], table: &str, data: &[u8]) -> Vec<u8> {
        let packed = frame(table.as_bytes(), &[]);
        let mut out = format!("pogue-delta 1\nfrom {}\nto {}\nold {} {}\nnew {} {}\ntable {} {}\n\n", tags.0, tags.1, old.len(), sum(old), new.len(), sum(new), table.len(), packed.len()).into_bytes();
        out.extend(packed);
        out.extend(data);
        out
    }

    /// One with a piece of each kind: some bytes as they were, some like the old ones, and the rest new.
    pub fn delta(tags: (&str, &str), old: &[u8], new: &[u8]) -> Vec<u8> {
        let same = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let half = same + (new.len() - same) / 2;
        let (like, fresh) = (frame(&new[same..half], old), frame(&new[half..], &[]));
        let mut table = String::new();
        if same > 0 {
            table += &format!("c {same} 0 0 bin/a program\n");
        }
        if half > same {
            table += &format!("p {} {} 0 {} -\n", half - same, like.len(), old.len());
        }
        let mut data = if half > same { like } else { Vec::new() };
        if new.len() > half {
            table += &format!("d {} {}\n", new.len() - half, fresh.len());
            data.extend(fresh);
        }
        delta_of(tags, old, new, &table, &data)
    }

    fn made(d: &Dir, delta: &[u8], old: &[u8]) -> Result<Vec<u8>, Not> {
        let (old, out) = (d.file("old", old), d.0.join("out"));
        Delta::open(&d.file("delta", delta))?.apply(&File::open(old).unwrap(), &mut File::create(&out).unwrap(), &|| false, &mut |_| {})?;
        Ok(std::fs::read(out).unwrap())
    }

    #[test]
    fn the_new_is_made_from_the_old() {
        let d = Dir::new("made");
        let old = bytes(1, 300_000);
        let mut new = old.clone();
        new.splice(100_000..100_010, bytes(2, 5000));
        new.extend(bytes(3, 9000));
        let small = delta(("v1", "v2"), &old, &new);
        assert!(small.len() < 130_000, "{}", small.len());
        assert_eq!(made(&d, &small, &old), Ok(new));
        // nothing is another
        let none = delta(("v1", "v2"), &old, &old);
        assert!(none.len() < 500 && made(&d, &none, &old) == Ok(old.clone()));
        // from other bytes than it is for
        assert!(matches!(made(&d, &small, &bytes(4, 300_000)), Err(Not::Wrong(_))));
        // stopped at any piece
        let (o, f) = (File::open(d.file("old", &old)).unwrap(), d.file("delta", &small));
        for n in 0..4 {
            let left = std::cell::Cell::new(n);
            let stop = || left.replace(left.get() - 1) == 0;
            assert_eq!(Delta::open(&f).unwrap().apply(&o, &mut File::create(d.0.join("out")).unwrap(), &stop, &mut |_| {}), Err(Not::Stopped), "{n}");
        }
    }

    #[test]
    fn a_bad_one_is_refused() {
        let d = Dir::new("bad");
        let (old, new) = (bytes(1, 50_000), bytes(2, 50_000));
        let whole = frame(&new, &[]);
        let good = delta_of(("v1", "v2"), &old, &new, &format!("d 50000 {}\n", whole.len()), &whole);
        assert_eq!(made(&d, &good, &old), Ok(new.clone()));
        let refused = |what: &str, delta: &[u8]| assert!(matches!(made(&d, delta, &old), Err(Not::Wrong(_))), "{what}");
        // cut anywhere, more after it, and any byte another
        for n in [0, 5, 40, 200, 300, good.len() / 2, good.len() - 1] {
            refused("cut", &good[..n]);
        }
        refused("more after the last", &[&good[..], b"x"].concat());
        for i in (0..400).chain((400..good.len()).step_by(997)) {
            let mut b = good.clone();
            b[i] ^= 0x15;
            // (the tags are compared by who asked for it, and a frame has bits that say nothing)
            if let Ok(made) = made(&d, &b, &old) {
                assert_eq!(made, new);
            }
        }
        let text = String::from_utf8_lossy(&good).to_string();
        let head = |a: &str, b: &str| {
            let end = text.find("\n\n").unwrap();
            [text[..end].replacen(a, b, 1).as_bytes(), &good[end..]].concat()
        };
        assert_eq!(made(&d, &head("from v1", "from v0"), &old), Ok(new.clone()));
        for (a, b) in [("pogue-delta 1", "pogue-delta 2"), ("from v1", "from ../v1"), ("to v2", "to "), ("old 50000", "old +50000"), ("old 50000", "old 99999999999999999999999"),
                       ("new 50000", "new 4294967297"), ("new 50000", "new 49999"), ("table ", "table 9"), ("table ", "table 999999999"), ("table ", "table -")] {
            refused(b, &head(a, b));
        }
        // tables that ask for too much, or for what isn't there
        let with = |table: &str| delta_of(("v1", "v2"), &old, &new, table, &whole);
        let n = whole.len();
        for table in [
            String::new(), format!("d 50000 {n}"), format!("d 50000 {n}\n\n"), format!("d 50001 {n}\n"), format!("d 49999 {n}\n"), format!("d 50000 {}\n", n - 1), format!("d 50000 {n} -\n"),
            format!("d 0 0\nd 50000 {n}\n"), format!("d 67108865 {n}\n"), "d 50000 18446744073709551615\n".into(), "d 50000 9999999\n".into(), format!("x 50000 {n}\n"), format!("d  50000 {n}\n"),
            format!("c 50000 1 -\nd 50000 {n}\n"), format!("c 1 18446744073709551615 -\nd 49999 {n}\n"), "c 50000 0 -\n".into(), format!("c 50000 0\nd 50000 {n}\n"),
            format!("p 50000 {n} 0 50001 -\n"), format!("p 50000 {n} 1 50000 -\n"), format!("p 50000 {n} 0 201326593 -\n"), format!("p 50000 {n} 0 100\n"),
            format!("p 50000 {n} 0 100 0 ../a\n"), format!("p 50000 {n} 0 100 0 /a\n"), format!("p 50000 {n} 0 100 0 a//b\n"), format!("p 50000 {n} 0 100 0 a/./b\n"),
            format!("p 50000 {n} 0 100 0 a\tb\n"), format!("p 50000 {n} 0 100 x a\n"), format!("p 50000 {n} 0 100 0 \n"),
        ] {
            refused(&table, &with(&table));
        }
        // a frame with far more in it than the table says, and two for one
        let bomb = frame(&vec![0; 40_000_000], &[]);
        refused("a bomb", &delta_of(("v1", "v2"), &old, &new, &format!("d 50000 {}\n", bomb.len()), &bomb));
        let two = [frame(&new[..25_000], &[]), frame(&new[25_000..], &[])].concat();
        refused("two frames", &delta_of(("v1", "v2"), &old, &new, &format!("d 50000 {}\n", two.len()), &two));
        // names may have spaces in them
        let like = frame(&new, &old[..100]);
        assert_eq!(made(&d, &delta_of(("v1", "v2"), &old, &new, &format!("p 50000 {} 0 100 12 a b/c d\n", like.len()), &like), &old), Ok(new.clone()));
    }

    #[test]
    fn what_a_list_says_is_in_a_file() {
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|x| x.repeat(64));
        let good = format!("{a}  thing.tar.xz\n#contents {a} {c}\n# x\nthing v1 {b} 0 https://x/1\n#contents {b} {d}\n#contents {a} {c}");
        assert_eq!([&a, &b, &c, &d].map(|f| contents_in(&good, f)), [Some(c.as_str()), Some(d.as_str()), None, None]);
        assert_eq!((sum_in(&good, "thing.tar.xz"), sum_in(&good, &c), sum_in(&good, &format!("{a} {c}"))), (Some(a.clone()), None, None));
        let bad = [format!("#contents {a} {c}\n#contents {a} {d}"), format!("# contents {a} {c}"), format!("#contents  {a} {c}"), format!("#contents {a}  {c}"), format!("#contents {a} {c} x"),
                   format!("#contents {a} {c} "), format!("#contents {a} {}", "C".repeat(64)), format!("#contents {a} {}", &c[1..]), format!("#contents {a}"), format!(" #contents {a} {c}"),
                   format!("#contents {c} {a}"), format!("{c}  thing.tar"), String::new()];
        for text in bad {
            assert_eq!(contents_in(&text, &a), None, "{text}");
        }
        assert_eq!(contents_in("#contents x y", "x"), None);
    }

    #[test]
    fn the_way_through_the_releases() {
        let url = "https://github.com/me/thing/releases/download/thing5/thing-x86_64.tar.xz";
        let at = Address::of(url, "https://github.com/me/").unwrap();
        assert_eq!((at.tag.as_str(), at.contents(), at.stem()), ("thing5", "thing-x86_64.tar", "thing-x86_64"));
        assert_eq!(at.url("thing4", "SHA256SUMS"), "https://github.com/me/thing/releases/download/thing4/SHA256SUMS");
        assert_eq!(Address::of("https://github.com/me/thing/releases/download/thing5/system.img.xz", "https://github.com/me/").unwrap().stem(), "system.img");
        for bad in ["https://github.com/you/thing/releases/download/thing5/a.xz", "http://github.com/me/thing/releases/download/thing5/a", "https://github.com/me/thing/archive/a.zip",
                    "https://github.com/me/thing/releases/download/../a", "https://github.com/me/thing/releases/download/thing5/a/b", "https://github.com/me/thing/releases/download/thing5/a?b"] {
            assert_eq!(Address::of(bad, "https://github.com/me/"), None, "{bad}");
        }
        let s = "a".repeat(64);
        let line = |from: &str| Some(format!("{s}  thing-x86_64.tar.xz\n{s}  other.from-thing1.delta\nrubbish\n{s} *thing-x86_64.from-{from}.delta\n"));
        let mut asked = 0;
        let mut way = |here: &str, sums: &dyn Fn(&str) -> Option<String>| {
            asked = 0;
            steps(&at, &[here.to_string()], &mut |t| { asked += 1; sums(t) }).map(|s| s.iter().map(|s| format!("{}>{}", s.from, s.to)).collect::<Vec<_>>().join(" ")).ok_or(asked)
        };
        let all = |t: &str| t.strip_prefix("thing").and_then(|n| n.parse::<u32>().ok()).and_then(|n| line(&format!("thing{}", n - 1)));
        assert_eq!(way("thing4", &all).unwrap(), "thing4>thing5");
        assert_eq!(way("thing2", &all).unwrap(), "thing2>thing3 thing3>thing4 thing4>thing5");
        // one release has none, or no list; what is here is newer
        assert_eq!(way("thing2", &|t| if t == "thing4" { Some(String::new()) } else { all(t) }), Err(2));
        assert_eq!(way("thing2", &|t| if t == "thing4" { None } else { all(t) }), Err(2));
        assert_eq!(way("thing9", &all), Err(1));
        // round in a circle, to a later one, to no tag, and without an end
        assert_eq!(way("x", &|t| line(if t == "thing5" { "b" } else { "thing5" })), Err(2));
        assert_eq!(way("x", &|t| line(if t == "thing5" { "b" } else { "b" })), Err(2));
        assert_eq!(way("thing6", &|_| line("thing6")), Err(1));
        assert_eq!(way("x", &|_| line("../../x")), Err(1));
        assert_eq!(way("x", &|t| line(&format!("{t}x"))), Err(MOST_STEPS as u32));
        assert_eq!((is_older("12.0-rc3-pogue21", "12.0-rc3-pogue22"), is_older("12.0-rc3-pogue21", "12.0-pogue22"), is_older("psx-pogue", "psx-pogue2")), (Some(true), None, Some(true)));
        assert_eq!((is_older("v0.9.3", "v0.10.0"), is_older("v0.10.0", "v0.9.3"), is_older("v1", "v1")), (Some(true), Some(false), Some(false)));
        assert!(is_version("v0.9.3", "0.9.3") && is_version("psx-pogue2", "psx-pogue2") && !is_version("v0.9.3", "0.9.2"));
    }

    #[test]
    fn contents_come_back_as_they_were() {
        let d = Dir::new("packed");
        let data = [bytes(1, 2_000_000), vec![0; 3_000_000]].concat();
        let is = Contents { size: 5_000_000, sha256: sum(&data) };
        let f = File::open(d.file("contents", &data)).unwrap();
        let (zst, out) = (d.0.join("zst"), d.0.join("out"));
        assert_eq!(pack(&f, &zst, &|| false), Ok(is.clone()));
        assert_eq!(unpack(&zst, &mut File::create(&out).unwrap(), LARGEST, &|| false, &mut |_| {}), Ok(is.clone()));
        assert!(std::fs::read(&out).unwrap() == data && look(&f, &|| false) == Ok(is.clone()));
        // no more than it may be
        assert!(matches!(unpack(&zst, &mut File::create(&out).unwrap(), 4_000_000, &|| false, &mut |_| {}), Err(Not::Wrong(_))));
        assert!(out.metadata().unwrap().len() <= 4_000_000);
        assert_eq!(pack(&f, &zst, &|| true), Err(Not::Stopped));
        if has_xz() {
            assert!(Command::new("xz").arg("-k").arg(d.0.join("contents")).status().unwrap().success());
            let xz = d.0.join("contents.xz");
            assert_eq!(unpack_xz(&xz, &mut File::create(&out).unwrap(), LARGEST, &|| false, &mut |_| {}), Ok(is));
            assert!(matches!(unpack_xz(&xz, &mut File::create(&out).unwrap(), 1000, &|| false, &mut |_| {}), Err(Not::Wrong(_))));
            assert_eq!(unpack_xz(&xz, &mut File::create(&out).unwrap(), LARGEST, &|| true, &mut |_| {}), Err(Not::Stopped));
            assert!(matches!(unpack_xz(&zst, &mut File::create(&out).unwrap(), LARGEST, &|| false, &mut |_| {}), Err(Not::Wrong(_))));
        }
    }
}
