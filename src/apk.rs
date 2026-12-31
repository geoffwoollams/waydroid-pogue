//! What an Android file says of itself, read without Android: its package, its version and who signed it.

use crate::android::check_package_name;
use crate::paths::Paths;
use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Apk {
    pub package: String,
    pub version: u64,
    /// The certificates it is signed with, and those its makers had before.
    signers: Vec<Vec<u8>>,
}

impl Apk {
    pub fn signed(&self) -> bool {
        !self.signers.is_empty()
    }

    /// Whether the other's makers are the same, as far as can be told.
    pub fn same_makers(&self, other: &Apk) -> bool {
        self.signers.iter().any(|s| other.signers.contains(s))
    }
}

/// Of an .apk, or of a bundle of them. `room`: a folder where a part of a bundle can be unpacked.
pub fn read(file: &Path, room: &Path) -> Result<Apk> {
    let open = || File::open(file).with_context(|| format!("opening {}", file.display()));
    if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("apk")) {
        return of(open()?);
    }
    let mut zip = zip::ZipArchive::new(BufReader::new(open()?)).context("reading the bundle")?;
    // All of its parts have the package, the version and the signature: the smallest will do.
    let mut parts = Vec::new();
    for i in 0..zip.len() {
        let e = zip.by_index_raw(i)?;
        let name = e.name()?;
        if name.ends_with(".apk") && !name.contains('/') {
            parts.push((e.size(), i));
        }
    }
    let (_, smallest) = parts.into_iter().min().with_context(|| format!("no APKs in {}", file.display()))?;
    crate::paths::ensure_dir(room)?;
    let part = room.join(format!("part-{}.apk", std::process::id()));
    let mut to = File::options().read(true).write(true).create(true).truncate(true).open(&part)?;
    // (gone when it is closed)
    std::fs::remove_file(&part)?;
    std::io::copy(&mut zip.by_index(smallest)?, &mut to)?;
    of(to)
}

/// Of a game that is installed, whether Android runs or not.
pub fn installed(paths: &Paths, package: &str) -> Option<Apk> {
    let folders = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    // data/app/~~xx==/com.example.game-yy==/base.apk
    let mine = |p: &PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&format!("{package}-")));
    let all = folders(paths.data().join("app")).flat_map(folders).filter(mine).map(|d| d.join("base.apk"));
    let newest = all.filter_map(|f| Some((std::fs::metadata(&f).ok()?.modified().ok()?, f))).max()?.1;
    of(File::open(newest).ok()?).ok().filter(|a| a.package == package)
}

fn of(mut file: File) -> Result<Apk> {
    let block = signing_block(&mut file).unwrap_or_default();
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).context("not an Android file, or a damaged one")?;
    let mut manifest = Vec::new();
    zip.by_name("AndroidManifest.xml").context("not an Android file")?.take(1 << 24).read_to_end(&mut manifest)?;
    let (package, version) = about(&manifest).context("an Android file that can't be read")?;
    check_package_name(&package)?;
    let mut signers = of_block(&block);
    if signers.is_empty() {
        signers = of_jar(&mut zip);
    }
    Ok(Apk { package, version, signers })
}

// ---------------------------------------------------------------------------------------
// AndroidManifest.xml, in Android's binary form

pub fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?) as usize)
}

pub fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// The package and the version, from the first element.
fn about(xml: &[u8]) -> Option<(String, u64)> {
    const STRINGS: usize = 0x0001;
    const NUMBERS: usize = 0x0180;
    const ELEMENT: usize = 0x0102;
    const VERSION: u32 = 0x0101_021b;
    const VERSION_MAJOR: u32 = 0x0101_0576;
    let (mut strings, mut numbers): (&[u8], &[u8]) = (&[], &[]);
    let mut at = u16_at(xml, 2)?;
    loop {
        let size = u32_at(xml, at + 4)? as usize;
        let chunk = xml.get(at..at.checked_add(size)?).filter(|c| c.len() >= 8)?;
        match u16_at(chunk, 0)? {
            STRINGS => strings = chunk,
            NUMBERS => numbers = &chunk[8..],
            ELEMENT => {
                let (first, each) = (16 + u16_at(chunk, 24)?, u16_at(chunk, 26)?);
                let (mut package, mut version, mut major) = (None, 0, 0);
                for n in 0..u16_at(chunk, 28)? {
                    let a = chunk.get(first + n * each..)?;
                    let (name, data) = (u32_at(a, 4)? as usize, u32_at(a, 16)?);
                    match name.checked_mul(4).and_then(|n| u32_at(numbers, n)) {
                        Some(VERSION) => version = data,
                        Some(VERSION_MAJOR) => major = data,
                        // (attributes that aren't Android's own have no number)
                        _ if string(strings, name)? == "package" => package = string(strings, data as usize),
                        _ => {}
                    }
                }
                return Some((package?, (major as u64) << 32 | version as u64));
            }
            _ => {}
        }
        at += size;
    }
}

pub fn string(pool: &[u8], n: usize) -> Option<String> {
    let utf8 = u32_at(pool, 16)? & 0x100 != 0;
    if n >= u32_at(pool, 8)? as usize {
        return None;
    }
    let mut at = u32_at(pool, 20)? as usize + u32_at(pool, u16_at(pool, 2)? + n * 4)? as usize;
    if utf8 {
        // Its length in characters, then in bytes; each is two bytes long when the first is over 127.
        at += if *pool.get(at)? & 0x80 != 0 { 2 } else { 1 };
        let mut len = *pool.get(at)? as usize;
        at += 1;
        if len & 0x80 != 0 {
            len = (len & 0x7f) << 8 | *pool.get(at)? as usize;
            at += 1;
        }
        return String::from_utf8(pool.get(at..at + len)?.to_vec()).ok();
    }
    let mut len = u16_at(pool, at)?;
    at += 2;
    if len & 0x8000 != 0 {
        len = (len & 0x7fff) << 16 | u16_at(pool, at)?;
        at += 2;
    }
    let units: Vec<u16> = pool.get(at..at.checked_add(len * 2)?)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16(&units).ok()
}

// ---------------------------------------------------------------------------------------
// Who signed it

/// What stands between a ZIP's files and its list of them: the newer kinds of signature.
fn signing_block(file: &mut File) -> Result<Vec<u8>> {
    const END: &[u8] = b"PK\x05\x06";
    const MAGIC: &[u8] = b"APK Sig Block 42";
    let size = file.seek(SeekFrom::End(0))?;
    let mut end = Vec::new();
    file.seek(SeekFrom::Start(size.saturating_sub(65557)))?;
    file.read_to_end(&mut end)?;
    // (a comment, whose length is said, may follow)
    let at = (0..end.len().saturating_sub(21)).rev().find(|&i| end[i..].starts_with(END) && u16_at(&end, i + 20) == Some(end.len() - i - 22));
    let list = u32_at(&end, at.context("not a ZIP")? + 16).context("not a ZIP")? as u64;
    let mut foot = [0u8; 24];
    file.seek(SeekFrom::Start(list.checked_sub(24).context("empty")?))?;
    file.read_exact(&mut foot)?;
    let len = u64::from_le_bytes(foot[..8].try_into()?);
    if &foot[8..] != MAGIC || len < 24 || len > list || len > 1 << 28 {
        bail!("none");
    }
    let mut block = vec![0; len as usize - 24];
    file.seek(SeekFrom::Start(list - len))?;
    file.read_exact(&mut block)?;
    Ok(block)
}

/// Takes a part off the front, with its length before it.
fn part<'a>(from: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = u32_at(from, 0)? as usize;
    let (part, rest) = from[4..].split_at_checked(len)?;
    *from = rest;
    Some(part)
}

fn parts(mut of: &[u8]) -> Vec<&[u8]> {
    std::iter::from_fn(|| part(&mut of)).collect()
}

/// The certificates in the newest kind of signature that Android 13 goes by.
fn of_block(mut block: &[u8]) -> Vec<Vec<u8>> {
    const V2: u32 = 0x7109_871a;
    const V3: u32 = 0xf053_68c0;
    const V31: u32 = 0x1b93_ad61;
    let mut kinds = Vec::new();
    while let Some(len) = block.get(..8).map(|l| u64::from_le_bytes(l.try_into().unwrap()) as usize) {
        let Some((entry, rest)) = block[8..].split_at_checked(len) else { break };
        kinds.extend(u32_at(entry, 0).map(|id| (id, &entry[4..])));
        block = rest;
    }
    for kind in [V31, V3, V2] {
        let Some((_, signature)) = kinds.iter().find(|k| k.0 == kind) else { continue };
        let signers = parts(signature).first().map(|s| parts(s)).unwrap_or_default();
        let found: Vec<_> = signers.into_iter().filter_map(|s| of_signer(s, kind != V2)).flatten().collect();
        if !found.is_empty() {
            return found;
        }
    }
    vec![]
}

/// Its certificate, and in version 3 also those its makers had before it.
fn of_signer(mut signer: &[u8], v3: bool) -> Option<Vec<Vec<u8>>> {
    const BEFORE: u32 = 0x3ba0_6f8c;
    const ANDROID: u32 = 33;
    let mut signed = part(&mut signer)?;
    part(&mut signed)?; // what the file's parts add up to
    let mut found = vec![parts(part(&mut signed)?).first()?.to_vec()];
    if v3 {
        // (which versions of Android it is for)
        if !(u32_at(signed, 0)?..=u32_at(signed, 4)?).contains(&ANDROID) {
            return None;
        }
        signed = &signed[8..];
        let more = parts(part(&mut signed)?);
        // (a number of its own first, then one part for each)
        if let Some(before) = more.iter().find(|a| u32_at(a, 0) == Some(BEFORE)).and_then(|a| a.get(8..)) {
            for mut one in parts(before) {
                found.push(part(&mut part(&mut one)?)?.to_vec());
            }
        }
    }
    Some(found)
}

/// The oldest kind, a JAR's: META-INF/NAME.RSA (or .DSA, .EC) holds the certificates.
fn of_jar(zip: &mut zip::ZipArchive<impl Read + Seek>) -> Vec<Vec<u8>> {
    let signs = |n: &str| n.starts_with("META-INF/") && n.matches('/').count() == 1 && [".RSA", ".DSA", ".EC"].iter().any(|e| n.to_uppercase().ends_with(e));
    let names: Vec<String> = zip.file_names().flatten().filter(|n| signs(n)).map(|n| n.into_owned()).collect();
    let mut found = Vec::new();
    for name in names {
        let mut text = Vec::new();
        if zip.by_name(&name).is_ok_and(|e| e.take(1 << 20).read_to_end(&mut text).is_ok()) {
            found.extend(certificates(&text).unwrap_or_default());
        }
    }
    found
}

/// One value off the front of some DER: its kind, all of it, and what is in it.
fn value<'a>(from: &mut &'a [u8]) -> Option<(u8, &'a [u8], &'a [u8])> {
    let (kind, first) = (*from.first()?, *from.get(1)? as usize);
    let (mut head, mut len) = (2, first);
    if first >= 0x80 {
        head += first & 0x7f;
        len = from.get(2..head).filter(|l| (1..=4).contains(&l.len()))?.iter().fold(0, |n, b| n << 8 | *b as usize);
    }
    let (whole, rest) = from.split_at_checked(head.checked_add(len)?)?;
    *from = rest;
    Some((kind, whole, &whole[head..]))
}

/// PKCS #7: { what it is, [0] { { version, digests, content, [0] certificates, ... } } }
fn certificates(der: &[u8]) -> Option<Vec<Vec<u8>>> {
    const SEQUENCE: u8 = 0x30;
    const FIRST: u8 = 0xa0;
    let mut outer = value(&mut { der })?.2;
    value(&mut outer)?;
    let mut data = value(&mut value(&mut outer)?.2)?.2;
    for _ in 0..3 {
        value(&mut data)?;
    }
    let (kind, _, mut all) = value(&mut data)?;
    (kind == FIRST).then(|| std::iter::from_fn(|| value(&mut all)).filter(|v| v.0 == SEQUENCE).map(|v| v.1.to_vec()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn zip_of(at: &Path, files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, text) in files {
            z.start_file(*name, SimpleFileOptions::default()).unwrap();
            z.write_all(text).unwrap();
        }
        let all = z.finish().unwrap().into_inner();
        std::fs::write(at, &all).unwrap();
        all
    }

    #[test]
    fn odd_files_are_refused() {
        let dir = crate::sys::test_dir("apk");
        let (apk, bundle) = (dir.join("a.apk"), dir.join("a.xapk"));
        let said = |f: &Path| format!("{:#}", read(f, &dir).unwrap_err());
        zip_of(&apk, &[("a", b"a")]);
        assert!(said(&apk).starts_with("not an Android file"));
        zip_of(&bundle, &[("in/a.apk", b"a"), ("a.txt", b"a")]);
        assert!(said(&bundle).starts_with("no APKs in"));
        // More in it than it says: no more than that is written, and it is an error.
        let mut all = zip_of(&bundle, &[("a.apk", &[7; 5000])]);
        let list = all.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        all[list + 24..list + 28].copy_from_slice(&10u32.to_le_bytes());
        std::fs::write(&bundle, all).unwrap();
        assert!(read(&bundle, &dir).is_err());
        // Many ends, each naming the same long list, which breaks off: looked through once.
        const FILES: u16 = 20_000;
        let mut busy = vec![b'x'];
        for _ in 0..FILES {
            busy.extend_from_slice(b"PK\x01\x02");
            busy.extend_from_slice(&[0; 42]);
        }
        let size = busy.len() as u32 - 1;
        busy.extend_from_slice(&[0; 46]);
        for _ in 0..1000 {
            busy.extend_from_slice(b"PK\x05\x06\0\0\0\0");
            busy.extend_from_slice(&[(FILES + 1).to_le_bytes(); 2].concat());
            busy.extend_from_slice(&[size.to_le_bytes(), 1u32.to_le_bytes()].concat());
            busy.extend_from_slice(&[0; 2]);
        }
        std::fs::write(&apk, busy).unwrap();
        let begun = std::time::Instant::now();
        assert!(read(&apk, &dir).is_err());
        assert!(begun.elapsed().as_secs() < 5, "{:?}", begun.elapsed());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
