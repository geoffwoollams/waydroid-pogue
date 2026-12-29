//! A game with its saves in one ZIP file, and back again.
//!
//! The files belong to Android's users, so `save` and `load` run as Android's root (userns.rs), Android running or not.

use crate::android::{App, check_package_name};
use crate::packages::CACHES;
use crate::paths::{Paths, Session};
use crate::userns;
use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use zip::write::SimpleFileOptions;

/// In the ZIP, in Android's /data, and the group of what others may read there (none: the game's own).
const PLACES: [(&str, &str, Option<u32>); 5] = [
    ("data", "data", None),
    ("device", "user_de/0", None),
    ("files", "media/0/Android/data", Some(1078)),
    ("obb", "media/0/Android/obb", Some(1079)),
    ("media", "media/0/Android/media", Some(1023)),
];
const ABOUT: &str = "backup.json";
const APKS: &str = "apk/";
/// Android's program for the media folder, by whichever name: everything in there is its own, or games can't change it.
const MEDIA: [&str; 2] = ["com.android.providers.media.module", "com.google.android.providers.media.module"];

pub fn create(session: &Session, paths: &Paths, app: &App, to: &Path) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    let file = options.write(true).create_new(true).open(to).with_context(|| format!("writing {}", to.display()))?;
    let result = (|| {
        let mut zip = zip::ZipWriter::new(file.try_clone()?);
        zip.start_file(ABOUT, SimpleFileOptions::default())?;
        zip.write_all(&serde_json::to_vec_pretty(&serde_json::json!({ "package": app.package, "name": app.label, "version": app.version }))?)?;
        zip.finish()?;
        with_file(&file, |fd| userns::run(session, &["save".as_ref(), paths.data().as_os_str(), app.package.as_ref(), fd.as_ref()]))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(to);
    }
    result
}

/// The package a backup is of.
pub fn package(file: &Path) -> Result<String> {
    let mut zip = zip::ZipArchive::new(File::open(file).with_context(|| format!("opening {}", file.display()))?)?;
    let mut text = String::new();
    zip.by_name(ABOUT).with_context(|| format!("{} is not a backup", file.display()))?.take(65536).read_to_string(&mut text)?;
    let about: serde_json::Value = serde_json::from_str(&text)?;
    let package = about["package"].as_str().context("a backup of nothing")?.to_owned();
    check_package_name(&package)?;
    for i in 0..zip.len() {
        let e = zip.by_index(i)?;
        let name = e.name()?;
        if name != ABOUT && !name.starts_with(APKS) {
            place(&name)?;
        }
    }
    Ok(package)
}

/// Replaces the saves of the game, which has to be installed and not running, with those in the backup.
pub fn put_back(session: &Session, paths: &Paths, package: &str, file: &Path) -> Result<()> {
    let file = File::open(file)?;
    with_file(&file, |fd| userns::run(session, &["load".as_ref(), paths.data().as_os_str(), package.as_ref(), fd.as_ref()]))
}

/// Hands an open file on to the program started in `f`: Android's root may not be able to open it.
fn with_file(file: &File, f: impl FnOnce(&str) -> Result<()>) -> Result<()> {
    let fd = file.as_raw_fd();
    let inherit = |on: bool| crate::sys::check(unsafe { libc::fcntl(fd, libc::F_SETFD, if on { 0 } else { libc::FD_CLOEXEC }) }, "handing a file on");
    inherit(true)?;
    let r = f(&fd.to_string());
    inherit(false)?;
    r
}

fn handed(fd: &str) -> Result<File> {
    Ok(unsafe { File::from_raw_fd(fd.parse()?) })
}

/// As Android's root: adds the game's files to the ZIP.
pub fn save(data: &Path, package: &str, fd: &str) -> Result<()> {
    check_package_name(package)?;
    let mut file = handed(fd)?;
    std::io::Seek::rewind(&mut file)?;
    // (what is there is read from the start of the file, and it goes on after that)
    let file = std::fs::OpenOptions::new().read(true).write(true).open(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
    let mut zip = zip::ZipWriter::new_append(file)?;
    // data/app/~~xx==/com.example.game-yy==/base.apk
    let mut apks = 0;
    for outer in std::fs::read_dir(data.join("app"))?.flatten() {
        for dir in std::fs::read_dir(outer.path()).into_iter().flatten().flatten() {
            if !dir.file_name().to_string_lossy().starts_with(&format!("{package}-")) {
                continue;
            }
            for e in std::fs::read_dir(dir.path())?.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "apk")) {
                add(&mut zip, &e.path(), &format!("{APKS}{}", e.file_name().to_string_lossy()), &e.metadata()?)?;
                apks += 1;
            }
        }
    }
    if apks == 0 {
        bail!("{package}: no APK there");
    }
    for (name, place, _) in PLACES {
        let dir = data.join(place).join(package);
        if dir.is_dir() {
            add_folder(&mut zip, &dir, name, true)?;
        }
    }
    zip.finish()?.sync_all()?;
    Ok(())
}

fn add(zip: &mut zip::ZipWriter<File>, file: &Path, name: &str, m: &std::fs::Metadata) -> Result<()> {
    let packed = name.starts_with(APKS) || name.starts_with("obb/");
    let how = if packed { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
    let options = SimpleFileOptions::default().compression_method(how).unix_permissions(m.mode() & 0o777).large_file(m.len() >= u32::MAX as u64);
    zip.start_file(name, options)?;
    std::io::copy(&mut File::open(file)?, zip).with_context(|| format!("reading {}", file.display()))?;
    Ok(())
}

fn add_folder(zip: &mut zip::ZipWriter<File>, dir: &Path, name: &str, top: bool) -> Result<()> {
    for e in std::fs::read_dir(dir)? {
        // (one that can't be read is an error: a file with a save missing must not count as a whole one)
        let e = e.with_context(|| format!("reading {}", dir.display()))?;
        // (links and pipes are not saves; what Android can make again isn't either)
        let (m, own) = (e.metadata()?, e.file_name());
        if top && CACHES.iter().chain(&["lib"]).any(|c| own == *c) {
            continue;
        }
        let own = own.to_str().with_context(|| format!("a file name that is not text in {}", dir.display()))?.to_owned();
        let inside = format!("{name}/{own}");
        if m.is_dir() {
            zip.add_directory(inside.as_str(), SimpleFileOptions::default().unix_permissions(m.mode() & 0o777))?;
            add_folder(zip, &e.path(), &inside, false)?;
        } else if m.is_file() {
            add(zip, &e.path(), &inside, &m)?;
        }
    }
    Ok(())
}

/// As Android's root: a game's OBB files, as they are in another home's data. (Both homes have the same users.)
pub fn copy_obb(from: &Path, data: &Path, package: &str) -> Result<()> {
    check_package_name(package)?;
    let (_, at, group) = PLACES[3];
    let (from, to) = (from.join(at).join(package), data.join(at).join(package));
    let own = std::fs::symlink_metadata(data.join("data").join(package)).with_context(|| format!("{package} is not installed"))?.uid();
    let there = |dir: &Path| -> Result<Vec<std::fs::DirEntry>> {
        match std::fs::read_dir(dir) {
            Ok(d) => Ok(d.collect::<std::io::Result<Vec<_>>>()?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e).with_context(|| format!("reading {}", dir.display())),
        }
    };
    let same = |a: &std::fs::Metadata, b: &std::fs::Metadata| a.len() == b.len() && a.mtime() == b.mtime();
    // (games have no folders in there)
    let wanted: Vec<_> = there(&from)?.into_iter().filter(|e| e.file_type().is_ok_and(|t| t.is_file())).collect();
    for old in there(&to)? {
        if old.file_type()?.is_file() && !wanted.iter().any(|e| e.file_name() == old.file_name()) {
            std::fs::remove_file(old.path())?;
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    if !to.exists() {
        std::fs::DirBuilder::new().mode(0o700).create(&to).with_context(|| to.display().to_string())?;
        std::os::unix::fs::chown(&to, Some(own), group)?;
        std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o2770))?;
    }
    for e in wanted {
        let (is, file) = (e.metadata()?, to.join(e.file_name()));
        if std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file() && same(&m, &is)) {
            continue;
        }
        let _ = std::fs::remove_file(&file);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&file).with_context(|| file.display().to_string())?;
        std::io::copy(&mut File::open(e.path())?, &mut f).with_context(|| format!("copying {}", e.path().display()))?;
        std::os::unix::fs::fchown(&f, Some(own), group)?;
        f.set_permissions(std::fs::Permissions::from_mode(0o660))?;
        // (last: it tells that the file is whole)
        f.set_modified(is.modified()?)?;
    }
    Ok(())
}

/// Which of PLACES an entry goes to, and where in it. Nothing gets out of there.
fn place(entry: &str) -> Result<(usize, PathBuf)> {
    let (first, rest) = entry.split_once('/').unwrap_or((entry, ""));
    let rest = Path::new(rest);
    let n = PLACES.iter().position(|p| p.0 == first).filter(|_| rest.components().all(|c| matches!(c, Component::Normal(_))) && !entry.contains('\0'));
    Ok((n.with_context(|| format!("not a proper backup ({entry:?})"))?, rest.into()))
}

/// As Android's root: the game's files out of the ZIP, in place of those there.
pub fn load(data: &Path, package: &str, fd: &str) -> Result<()> {
    check_package_name(package)?;
    let mut zip = zip::ZipArchive::new(handed(fd)?)?;
    let own = std::fs::symlink_metadata(data.join("data").join(package)).with_context(|| format!("{package} is not installed"))?.uid();
    let media = MEDIA.iter().find_map(|p| Some(std::fs::symlink_metadata(data.join("data").join(p)).ok()?.uid())).unwrap_or(own);
    for (_, at, group) in PLACES {
        let dir = data.join(at).join(package);
        match std::fs::read_dir(&dir) {
            Ok(old) => {
                for e in old.flatten() {
                    // (Android knows these by their numbers on the disk: another folder that got the number of one that was
                    // deleted would be taken for it)
                    if CACHES.iter().any(|c| e.file_name() == *c) && e.file_type()?.is_dir() {
                        for e in std::fs::read_dir(e.path())?.flatten() {
                            if e.file_type()?.is_dir() { std::fs::remove_dir_all(e.path())? } else { std::fs::remove_file(e.path())? }
                        }
                        continue;
                    }
                    if e.file_type()?.is_dir() { std::fs::remove_dir_all(e.path())? } else { std::fs::remove_file(e.path())? }
                }
            }
            Err(_) if group.is_some() => {} // made below, if there is something for it
            Err(e) => return Err(e).with_context(|| dir.display().to_string()),
        }
    }
    for i in 0..zip.len() {
        let mut e = zip.by_index(i)?;
        let name = e.name()?.into_owned();
        if name == ABOUT || name.starts_with(APKS) {
            continue;
        }
        let (n, rest) = place(&name)?;
        let (first, at, group) = PLACES[n];
        let own = if first == "media" { media } else { own };
        let gid = group.unwrap_or(own);
        let mode = e.unix_mode().unwrap_or(0o660) & 0o777;
        let base = data.join(at).join(package);
        // (each was empty, and only folders and files are made here, so there is no link to go through)
        let folder = |dir: &Path, mode: u32| -> Result<()> {
            if !dir.exists() {
                std::fs::DirBuilder::new().mode(0o700).create(dir)?;
                std::os::unix::fs::chown(dir, Some(own), Some(gid))?;
            }
            let shared = if group.is_some() { 0o2770 } else { mode };
            Ok(std::fs::set_permissions(dir, std::fs::Permissions::from_mode(shared))?)
        };
        if !base.exists() {
            folder(&base, 0o700)?;
        }
        let to = base.join(&rest);
        if e.is_dir() {
            folder(&to, mode)?;
            continue;
        }
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&to).with_context(|| to.display().to_string())?;
        std::io::copy(&mut e, &mut f)?;
        std::os::unix::fs::fchown(&f, Some(own), Some(gid))?;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places() {
        assert_eq!(place("data/shared_prefs/a.xml").unwrap(), (0, "shared_prefs/a.xml".into()));
        assert_eq!(place("obb/main.obb").unwrap(), (3, "main.obb".into()));
        for bad in ["data/../x", "data//etc/passwd", "etc/passwd", "data/a/../../x", "../data/x"] {
            assert!(place(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_game_without_obb_files() {
        let dir = crate::sys::test_dir("obb");
        let (a, b, p) = (dir.join("a"), dir.join("b"), "com.example.game");
        let obb = |home: &Path| home.join("media/0/Android/obb");
        std::fs::create_dir_all(b.join("data").join(p)).unwrap();
        copy_obb(&a, &b, p).unwrap();
        assert!(!obb(&b).exists());
        assert!(copy_obb(&a, &b, "a.b").is_err() && copy_obb(&a, &b, "../x").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn there_and_back() {
        let dir = std::env::temp_dir().join(format!("waydroid-pogue-backup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        let p = "com.example.game";
        let write = |f: PathBuf, text: &str| {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        };
        write(a.join("app/~~x==").join(format!("{p}-y==/base.apk")), "apk");
        write(a.join("app/~~z==/com.example.other-y==/base.apk"), "other");
        write(a.join("data").join(p).join("files/save one"), "42");
        write(a.join("data").join(p).join("cache/junk"), "junk");
        write(a.join("data/com.example.other/files/save"), "other");
        std::os::unix::fs::symlink("/etc/passwd", a.join("data").join(p).join("files/link")).unwrap();
        write(b.join("data").join(p).join("files/old"), "old");
        write(b.join("data").join(p).join("cache/junk"), "junk");
        let cache = |b: &Path| std::fs::metadata(b.join("data").join(p).join("cache")).unwrap().ino();
        let before = cache(&b);
        std::fs::create_dir_all(b.join("user_de/0").join(p)).unwrap();
        let file = dir.join("x.zip");
        let mut zip = zip::ZipWriter::new(File::create(&file).unwrap());
        zip.start_file(ABOUT, SimpleFileOptions::default()).unwrap();
        zip.write_all(format!("{{\"package\":\"{p}\"}}").as_bytes()).unwrap();
        zip.finish().unwrap();
        let fd = |f: File| std::os::fd::IntoRawFd::into_raw_fd(f).to_string();
        save(&a, p, &fd(std::fs::OpenOptions::new().read(true).write(true).open(&file).unwrap())).unwrap();
        assert_eq!(package(&file).unwrap(), p);
        load(&b, p, &fd(File::open(&file).unwrap())).unwrap();
        let files = b.join("data").join(p).join("files");
        assert_eq!(std::fs::read_to_string(files.join("save one")).unwrap(), "42");
        assert!(!files.join("old").exists() && !files.join("link").exists());
        assert!(cache(&b) == before && std::fs::read_dir(b.join("data").join(p).join("cache")).unwrap().count() == 0);
        let mut names: Vec<String> = zip::ZipArchive::new(File::open(&file).unwrap()).unwrap().file_names().map(|n| n.unwrap().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["apk/base.apk", "backup.json", "data/files/", "data/files/save one"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
