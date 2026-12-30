//! The release as one file: this program with the other files of the archive in a ZIP after it, and a checksum of everything
//! at the very end. It installs itself; until then it plays nothing. The program makes it from the archive's files, for a release as
//! well as from an installed copy: the same version always makes the same file, which `update` needs (newer.rs).

use crate::{program, texts::text, window};
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

const MARK: &[u8] = b"waydroid-pogue sha256 ";
const SUM: u64 = 64;
const DAMAGED: &str = "this file is damaged, or not all of it was downloaded: delete it and download it again";

#[derive(Debug, PartialEq)]
pub enum Kind {
    /// The program alone, as in the archive or installed
    Plain,
    /// `program`: where the program ends and the rest begins
    One { program: u64 },
    Damaged,
}

pub fn kind(file: &Path) -> Result<Kind> {
    let mut f = File::open(file)?;
    let len = f.metadata()?.len();
    let Some(program) = program_end(&mut f)? else { return Ok(Kind::Damaged) };
    if len == program {
        return Ok(Kind::Plain);
    }
    let tail = MARK.len() as u64 + SUM;
    let mut end = vec![0; MARK.len()];
    if len > program + tail {
        f.seek(SeekFrom::Start(len - tail))?;
        f.read_exact(&mut end)?;
        if end == MARK {
            return Ok(Kind::One { program });
        }
    }
    // (with the archive's other files beside it, it is from there, whatever was done to it since)
    let beside = file.parent().is_some_and(|d| d.join("LICENSE").exists() && d.join("pasta").exists());
    Ok(if beside { Kind::Plain } else { Kind::Damaged })
}

/// Where a 64-bit program ends: its table of sections is the last thing in it.
fn program_end(f: &mut File) -> Result<Option<u64>> {
    let mut head = [0; 64];
    if f.read_exact(&mut head).is_err() || !head.starts_with(b"\x7fELF\x02\x01") {
        return Ok(None);
    }
    let table = u64::from_le_bytes(head[40..48].try_into()?);
    let (size, number) = (u16::from_le_bytes([head[58], head[59]]), u16::from_le_bytes([head[60], head[61]]));
    Ok(table.checked_add(u64::from(size) * u64::from(number)))
}

/// Whether everything in it is as it was made.
pub fn check(file: &Path) -> Result<()> {
    let mut f = File::open(file)?;
    let len = f.metadata()?.len().checked_sub(SUM).context(DAMAGED)?;
    let mut sum = Command::new("sha256sum")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("sha256sum is missing: install it first (package coreutils)")?;
    let copied = std::io::copy(&mut (&mut f).take(len), &mut sum.stdin.take().unwrap());
    let out = sum.wait_with_output()?;
    copied?;
    let mut said = String::new();
    f.read_to_string(&mut said).ok().context(DAMAGED)?;
    if String::from_utf8_lossy(&out.stdout).split_whitespace().next() != Some(said.as_str()) {
        bail!(DAMAGED);
    }
    Ok(())
}

/// Puts the archive's files into an empty folder: the program, and what comes after it.
pub fn unpack(file: &Path, program: u64, to: &Path) -> Result<()> {
    check(file)?;
    let own = to.join(program::NAME);
    std::io::copy(&mut File::open(file)?.take(program), &mut File::create(&own)?)?;
    std::fs::set_permissions(&own, PermissionsExt::from_mode(0o755))?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(File::open(file)?))?;
    for i in 0..zip.len() {
        let mut e = zip.by_index(i)?;
        let name = e.enclosed_name().with_context(|| format!("{}: a name that leads elsewhere", String::from_utf8_lossy(e.name_raw())))?;
        let at = to.join(name);
        if e.is_dir() {
            std::fs::create_dir_all(&at)?;
            continue;
        }
        std::fs::create_dir_all(at.parent().unwrap())?;
        std::io::copy(&mut e, &mut File::create_new(&at)?).with_context(|| format!("unpacking {}", at.display()))?;
        let mode = if e.unix_mode().is_some_and(|m| m & 0o100 != 0) { 0o755 } else { 0o644 };
        std::fs::set_permissions(&at, PermissionsExt::from_mode(mode))?;
    }
    Ok(())
}

/// Makes the one file from the folder of the archive, or from where that was installed. Everything in the folder goes in.
pub fn pack(folder: &Path, to: &Path) -> Result<()> {
    let mut names = Vec::new();
    list(folder, "", &mut names)?;
    names.sort();
    let mut out = std::io::BufWriter::new(File::create(to)?);
    std::io::copy(&mut File::open(folder.join(program::NAME))?, &mut out)?;
    let mut zip = zip::ZipWriter::new(out);
    for name in names.iter().filter(|n| *n != program::NAME) {
        let mut file = File::open(folder.join(name))?;
        let mode = if file.metadata()?.permissions().mode() & 0o100 != 0 { 0o755 } else { 0o644 };
        let how = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(9));
        zip.start_file(name, how.last_modified_time(zip::DateTime::default()).unix_permissions(mode))?;
        std::io::copy(&mut file, &mut zip)?;
    }
    zip.set_raw_comment([MARK, &[b'0'; SUM as usize]].concat().into())?;
    zip.finish()?.into_inner().map_err(|e| e.into_error())?;
    let mut whole = std::fs::read(to)?;
    let end = whole.len() - SUM as usize;
    let sum: String = Sha256::digest(&whole[..end]).iter().map(|b| format!("{b:02x}")).collect();
    whole[end..].copy_from_slice(sum.as_bytes());
    std::fs::write(to, whole)?;
    Ok(std::fs::set_permissions(to, PermissionsExt::from_mode(0o755))?)
}

fn list(folder: &Path, under: &str, names: &mut Vec<String>) -> Result<()> {
    for e in std::fs::read_dir(folder.join(under))? {
        let e = e?;
        let name = format!("{under}{}", e.file_name().to_str().context("a name that isn't text")?);
        let kind = e.file_type()?;
        if kind.is_dir() {
            list(folder, &format!("{name}/"), names)?;
        } else if kind.is_file() {
            names.push(name);
        } else {
            bail!("{name} is a link");
        }
    }
    Ok(())
}

/// The licences of everything in the release, from the one file as well as from the folder.
pub fn licenses() -> Result<()> {
    let own = std::env::current_exe()?;
    let mut texts = Vec::new();
    if let Kind::One { .. } = kind(&own)? {
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(File::open(&own)?)).context(DAMAGED)?;
        for i in 0..zip.len() {
            let mut e = zip.by_index(i)?;
            let name = e.name()?.into_owned();
            if e.is_file() && is_licence(&name) {
                let mut text = Vec::new();
                e.read_to_end(&mut text)?;
                texts.push((name, text));
            }
        }
    } else {
        let folder = own.parent().context("folder")?;
        collect(folder, "", &mut texts)?;
    }
    if texts.is_empty() {
        bail!("the licences aren't beside the program: they are in the release's files");
    }
    texts.sort_by_key(|(name, _)| (name.contains('/'), name.clone()));
    let mut out = std::io::stdout().lock();
    for (name, text) in texts {
        // (a pager that was left early is no error)
        if write!(out, "\n==== {name} ====\n\n").and_then(|_| out.write_all(&text)).is_err() {
            break;
        }
    }
    Ok(())
}

fn is_licence(name: &str) -> bool {
    ["LICENSE", "NOTICE", "THIRD-PARTY.md"].contains(&name) || name.starts_with("licenses/")
}

fn collect(folder: &Path, under: &str, texts: &mut Vec<(String, Vec<u8>)>) -> Result<()> {
    for e in std::fs::read_dir(folder.join(under))?.flatten() {
        let name = format!("{under}{}", e.file_name().to_string_lossy());
        if e.path().is_dir() {
            if name.starts_with("licenses") {
                collect(folder, &format!("{name}/"), texts)?;
            }
        } else if is_licence(&name) {
            texts.push((name, std::fs::read(e.path())?));
        }
    }
    Ok(())
}

/// What the one file does itself. Everything else needs what is packed in it, so it is installed first. None: go on.
pub fn before(args: &[String]) -> Result<Option<i32>> {
    let own = std::env::current_exe()?;
    let kind = kind(&own)?;
    if kind == Kind::Plain {
        return Ok(None);
    }
    let desktop = unsafe { libc::isatty(2) } != 1;
    let cmd = args.first().map(String::as_str);
    let refuse = |why: String| {
        if desktop && matches!(cmd, None | Some("open")) && window::open(program::NAME) {
            window::message(why.clone());
            window::done();
        }
        Err(anyhow::anyhow!(why))
    };
    if kind == Kind::Damaged {
        return refuse(DAMAGED.into());
    }
    match cmd {
        Some("help" | "--help" | "licenses" | "version" | "--version" | "__updated") => Ok(None),
        Some("install") if args[1..].iter().all(|a| a == "--force") => Ok(None),
        Some("update") => check(&own).map(|_| None),
        // (for scripts/release.sh)
        Some("__unpack") if args.len() == 2 => {
            let Kind::One { program } = kind else { unreachable!() };
            unpack(&own, program, Path::new(&args[1])).map(|()| Some(0))
        }
        Some("setup") => check(&own).map(|_| None),
        // (a double click on it)
        None if desktop && window::open(program::NAME) => {
            let about = text("Play Android games with a double click. waydroid-pogue is installed for you alone, and Android is downloaded (about 520 MB).");
            let yes = window::question(about, text("Install"));
            window::done();
            if !yes {
                return Ok(Some(0));
            }
            let (session, paths) = crate::here()?;
            let r = program::install(&session, &paths, true, false);
            if let Err(e) = &r {
                if window::open(program::NAME) {
                    window::message(format!("{e:#}"));
                    window::done();
                }
            }
            r.map(Some)
        }
        None => Ok(None),
        Some(_) => refuse(format!("install it first: {} install", program::word(&own.to_string_lossy()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program of no use, as long as its head says.
    fn program() -> Vec<u8> {
        let mut p = vec![7; 300];
        p[..6].copy_from_slice(b"\x7fELF\x02\x01");
        p[40..48].copy_from_slice(&172u64.to_le_bytes());
        p[58..62].copy_from_slice(&[64, 0, 2, 0]);
        p
    }

    #[test]
    fn whole_cut_off_and_changed() {
        let dir = crate::sys::test_dir("onefile");
        let tree = dir.join("tree");
        std::fs::create_dir_all(tree.join("licenses/a")).unwrap();
        for (name, text) in [(program::NAME, program()), ("pasta", b"p".into()), ("NOTICE", b"n".into()), ("licenses/a/x.txt", b"x".into())] {
            std::fs::write(tree.join(name), text).unwrap();
        }
        std::fs::set_permissions(tree.join("pasta"), PermissionsExt::from_mode(0o755)).unwrap();
        let one = dir.join("one");
        pack(&tree, &one).unwrap();

        assert_eq!(kind(&tree.join(program::NAME)).unwrap(), Kind::Plain);
        assert_eq!(kind(&one).unwrap(), Kind::One { program: 300 });
        let to = dir.join("to");
        std::fs::create_dir(&to).unwrap();
        unpack(&one, 300, &to).unwrap();
        assert_eq!(std::fs::read(to.join(program::NAME)).unwrap(), program());
        assert_eq!(std::fs::read(to.join("licenses/a/x.txt")).unwrap(), b"x");
        let mode = |f: &str| std::fs::metadata(to.join(f)).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(program::NAME), mode("pasta"), mode("NOTICE")), (0o755, 0o755, 0o644));

        // what was installed from it makes the same file again
        let whole = std::fs::read(&one).unwrap();
        pack(&to, &dir.join("again")).unwrap();
        assert!(std::fs::read(dir.join("again")).unwrap() == whole);
        std::os::unix::fs::symlink("pasta", to.join("link")).unwrap();
        assert!(pack(&to, &dir.join("again")).is_err());

        let bad = dir.join("bad");
        for len in 0..whole.len() {
            std::fs::write(&bad, &whole[..len]).unwrap();
            // (cut off exactly where the program ends, it is the program alone)
            assert_eq!(kind(&bad).unwrap(), if len == 300 { Kind::Plain } else { Kind::Damaged }, "{len}");
        }
        for at in (100..whole.len()).step_by(37).chain(whole.len() - 90..whole.len()) {
            let mut other = whole.clone();
            other[at] ^= 1;
            std::fs::write(&bad, other).unwrap();
            assert!(kind(&bad).unwrap() == Kind::Damaged || check(&bad).is_err(), "{at}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
