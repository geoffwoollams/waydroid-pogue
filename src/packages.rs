//! `packages`: what is installed, with its name, internet access and size; `clearcache` and `cleardata`. Android isn't
//! started for them.

use crate::access::{Level, Private, Settings};
use crate::android::{check_package_name, known_apps, Android};
use crate::paths::{Paths, Session};
use crate::{apk, container, userns};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Where a package's files are in Android's /data, besides its APKs.
const PLACES: [&str; 5] = ["data", "user_de/0", "media/0/Android/data", "media/0/Android/media", OBB];
/// Files that came with a game: it doesn't run without them.
const OBB: &str = "media/0/Android/obb";
/// The folders in those that a game can do without.
pub const CACHES: [&str; 2] = ["cache", "code_cache"];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Package {
    package: String,
    version_code: String,
    label: String,
    /// "enabled", "disabled" or "default"
    internet: &'static str,
    /// What it comes to.
    internet_allowed: bool,
    /// Whether that is all it may reach: nothing on this computer or in its networks.
    internet_only: bool,
    microphone: bool,
    clipboard: bool,
    /// On the disk, saves and all, in bytes
    size: u64,
    /// How much of that is cache
    cache: u64,
}

/// In bytes
#[derive(Serialize, Deserialize, Default, Clone, Copy)]
struct Size {
    all: u64,
    cache: u64,
}

/// The packages in data/app.
pub fn installed(paths: &Paths) -> Result<Vec<String>> {
    let mut v = Vec::new();
    for dir in app_folders(&paths.data())? {
        v.extend(owner(&dir).map(String::from));
    }
    v.sort();
    v.dedup();
    Ok(v)
}

/// data/app/~~xx==/com.example.game-yy==
fn app_folders(data: &Path) -> Result<Vec<PathBuf>> {
    let outer = match std::fs::read_dir(data.join("app")) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).context("reading what is installed"),
    };
    Ok(outer.flatten().filter_map(|e| std::fs::read_dir(e.path()).ok()).flatten().flatten().map(|e| e.path()).collect())
}

/// A game's APKs, by name. None: it isn't installed.
pub fn apks(paths: &Paths, package: &str) -> Result<Vec<PathBuf>> {
    // (an update can leave the old folder there for a moment)
    let mine = app_folders(&paths.data())?.into_iter().filter(|d| owner(d) == Some(package));
    let Some(dir) = mine.max_by_key(|d| std::fs::metadata(d).and_then(|m| m.modified()).ok()) else { return Ok(Vec::new()) };
    let files = std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))?;
    let mut v: Vec<PathBuf> = files.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "apk")).collect();
    v.sort();
    Ok(v)
}

/// Whether these are the same files, by name and by what is in them.
pub fn same(a: &[PathBuf], b: &[PathBuf]) -> Result<bool> {
    use std::io::Read;
    let size = |p: &PathBuf| std::fs::metadata(p).map(|m| m.len());
    for (a, b) in a.iter().zip(b) {
        if a.file_name() != b.file_name() || size(a)? != size(b)? {
            return Ok(false);
        }
    }
    for (a, b) in a.iter().zip(b) {
        let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
        let (mut one, mut two) = (Vec::new(), Vec::new());
        loop {
            one.clear();
            two.clear();
            (&mut a).take(1 << 20).read_to_end(&mut one)?;
            (&mut b).take(1 << 20).read_to_end(&mut two)?;
            if one != two {
                return Ok(false);
            }
            if one.is_empty() {
                break;
            }
        }
    }
    Ok(a.len() == b.len())
}

fn owner(folder: &Path) -> Option<&str> {
    let (package, _) = folder.file_name()?.to_str()?.split_once('-')?;
    check_package_name(package).is_ok().then_some(package)
}

pub fn all(session: &Session, paths: &Paths) -> Result<Vec<Package>> {
    let packages = installed(paths)?;
    if packages.is_empty() {
        return Ok(Vec::new());
    }
    let settings = Settings::load(paths)?;
    let apps = known_apps(paths)?;
    let sizes = userns::ask(session, &["sizes".as_ref(), paths.data().as_os_str()]).context("adding up sizes")?;
    let sizes: BTreeMap<String, Size> = serde_json::from_str(&sizes)?;
    let mut v: Vec<Package> = packages
        .into_iter()
        .map(|p| Package {
            version_code: apk::installed(paths, &p).map(|a| a.version.to_string()).unwrap_or_default(),
            label: apps.iter().find(|a| a.package == p).map_or_else(|| p.clone(), |a| a.label.clone()),
            internet: settings.own(&p).map_or("default", Level::word),
            internet_allowed: settings.level(&p) != Level::No,
            internet_only: settings.level(&p) == Level::Remote,
            microphone: settings.may(Private::Microphone, &p),
            clipboard: settings.may(Private::Clipboard, &p),
            size: sizes.get(&p).map_or(0, |s| s.all),
            cache: sizes.get(&p).map_or(0, |s| s.cache),
            package: p,
        })
        .collect();
    v.sort_by_key(|p| p.label.to_lowercase());
    Ok(v)
}

/// As Android's root: the bytes each package takes, as JSON.
pub fn sizes(data: &Path) -> Result<String> {
    let mut v = BTreeMap::<String, Size>::new();
    for dir in app_folders(data)? {
        if let Some(p) = owner(&dir) {
            v.entry(p.into()).or_default().all += size(&dir);
        }
    }
    for (p, n) in &mut v {
        n.all += PLACES.iter().map(|at| size(&data.join(at).join(p))).sum::<u64>();
        n.cache = caches(data, p).iter().flat_map(|c| inside(c)).map(|f| size(&f)).sum();
    }
    Ok(serde_json::to_string(&v)?)
}

/// What is in a folder. Nothing for a link: a game can make one to anywhere, the player's own files too.
fn inside(folder: &Path) -> Vec<PathBuf> {
    let there = std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir());
    there.then(|| std::fs::read_dir(folder).ok()).flatten().into_iter().flatten().flatten().map(|e| e.path()).collect()
}

/// A package's folders for its cache.
fn caches(data: &Path, package: &str) -> Vec<PathBuf> {
    let own = PLACES.iter().map(|at| data.join(at).join(package)).filter(|d| std::fs::symlink_metadata(d).is_ok_and(|m| m.is_dir()));
    own.flat_map(|d| CACHES.map(|c| d.join(c))).collect()
}

/// As Android's root: empties a package's cache, or takes away all it has saved. The folders themselves stay, as Android
/// made them.
pub fn clear(data: &Path, package: &str, what: &str) -> Result<()> {
    check_package_name(package)?;
    let mut files: Vec<PathBuf> = caches(data, package).iter().flat_map(|c| inside(c)).collect();
    if what == "data" {
        let all = PLACES.iter().filter(|at| **at != OBB).flat_map(|at| inside(&data.join(at).join(package)));
        files.extend(all.filter(|f| !(CACHES.iter().any(|c| f.ends_with(c)) && std::fs::symlink_metadata(f).is_ok_and(|m| m.is_dir()))));
    }
    for f in files {
        // (a link goes, not what it leads to)
        let gone = if std::fs::symlink_metadata(&f)?.is_dir() { std::fs::remove_dir_all(&f) } else { std::fs::remove_file(&f) };
        gone.with_context(|| format!("deleting {}", f.display()))?;
    }
    Ok(())
}

/// As Android's root: deletes what a game that was uninstalled had on the shared storage, where Android leaves it.
pub fn clear_shared(data: &Path, package: &str) -> Result<()> {
    check_package_name(package)?;
    // (a part of the path that is empty or only dots would be a folder of all games, or the one above)
    if !package.contains('.') || package.split('.').any(str::is_empty) {
        bail!("not a game's name: {package}");
    }
    let mut failed = Ok(());
    for at in PLACES.iter().filter(|at| at.starts_with("media/")) {
        let f = data.join(at).join(package);
        let gone = match std::fs::symlink_metadata(&f) {
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(&f),
            // (a link goes, not what it leads to)
            Ok(_) => std::fs::remove_file(&f),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        };
        failed = failed.and(gone.with_context(|| format!("deleting {}", f.display())));
    }
    failed
}

/// `clearcache [package]`: of all of them, without one.
pub fn clear_cache(session: &Session, paths: &Paths, package: Option<&str>) -> Result<()> {
    let _lock = container::lock(paths)?;
    let all = all(session, paths)?;
    if let Some(p) = package {
        find(&all, p)?;
    }
    let mut freed = 0;
    for p in all.iter().filter(|p| package.map_or(p.cache > 0, |only| p.package == only)) {
        if runs(paths, &p.package) {
            if package.is_some() {
                bail!("{} is running: quit it first", p.label);
            }
            container::log::info(&format!("{} is running: its cache stays", p.label));
            continue;
        }
        userns::run(session, &["clear".as_ref(), paths.data().as_os_str(), p.package.as_ref(), "cache".as_ref()])?;
        freed += p.cache;
    }
    container::log::info(&format!("cache cleared: {}", human(freed)));
    Ok(())
}

/// `cleardata <package>`: the player is asked first, unless `sure`.
pub fn clear_data(session: &Session, paths: &Paths, package: &str, sure: bool) -> Result<()> {
    let all = all(session, paths)?;
    let p = find(&all, package)?;
    if !sure {
        if unsafe { libc::isatty(0) } != 1 {
            bail!("this deletes the saves of {}: add --yes if that is wanted", p.label);
        }
        eprint!(
            "This deletes the saves and settings of {}, for good. The game itself stays.\n\
             To keep a copy of them, answer no and write: waydroid-pogue backup {package}\n\
             Delete them? [y/N] ",
            p.label.chars().filter(|c| !c.is_control()).collect::<String>()
        );
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !["y", "yes"].contains(&answer.trim().to_lowercase().as_str()) {
            container::log::info("nothing was deleted");
            return Ok(());
        }
    }
    let _lock = container::lock(paths)?;
    if runs(paths, package) {
        bail!("{} is running: quit it first", p.label);
    }
    userns::run(session, &["clear".as_ref(), paths.data().as_os_str(), package.as_ref(), "data".as_ref()])?;
    container::log::info(&format!("{package}: saves and settings deleted"));
    Ok(())
}

fn find<'a>(all: &'a [Package], package: &str) -> Result<&'a Package> {
    all.iter().find(|p| p.package == package).with_context(|| format!("{package} is not installed: `packages` lists what is"))
}

fn runs(paths: &Paths, package: &str) -> bool {
    Android::attach(paths).is_ok_and(|a| !a.game_pids(package).is_empty())
}

/// What a file or folder takes on the disk. (Links aren't followed, and what goes away meanwhile counts for nothing.)
fn size(path: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(path) else { return 0 };
    let inside = m.is_dir().then(|| std::fs::read_dir(path).ok()).flatten().into_iter().flatten().flatten();
    m.blocks() * 512 + inside.map(|e| size(&e.path())).sum::<u64>()
}

/// For people to read.
pub fn table(packages: &[Package], all: Level) -> String {
    let word = |on: bool| if on { "enabled" } else { "disabled" };
    let default = format!("default ({})", all.word());
    let mut rows = vec![["NAME", "PACKAGE", "INTERNET", "MIC", "CLIPBOARD", "SIZE", "CACHE"].map(String::from)];
    rows.extend(packages.iter().map(|p| {
        let internet = if p.internet == "default" { &default } else { p.internet };
        // (a game chooses its own name: nothing in it is for the terminal)
        let name = p.label.chars().filter(|c| !c.is_control()).collect();
        [name, p.package.clone(), internet.into(), word(p.microphone).into(), word(p.clipboard).into(), human(p.size), human(p.cache)]
    }));
    let width = |n: usize| rows.iter().map(|r| r[n].chars().count()).max().unwrap_or(0);
    let w: [usize; 7] = std::array::from_fn(width);
    let mut out = String::new();
    for r in &rows {
        // (sizes to the right)
        let cells = r.iter().zip(w).enumerate().map(|(n, (cell, w))| if n < 5 { format!("{cell:<w$}") } else { format!("{cell:>w$}") });
        out += &(cells.collect::<Vec<_>>().join("  ") + "\n");
    }
    out
}

fn human(bytes: u64) -> String {
    match bytes as f64 / 1e6 {
        mb if mb >= 1000.0 => format!("{:.1} GB", mb / 1000.0),
        mb if mb >= 10.0 => format!("{mb:.0} MB"),
        mb => format!("{mb:.1} MB"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table() {
        let one = |label: &str, internet, size| Package {
            package: "a.b".into(), version_code: "1".into(), label: label.into(), internet, internet_allowed: true, internet_only: false, microphone: size > 1_000_000,
            clipboard: false, size, cache: size / 2,
        };
        let t = table(&[one("Kōwhai\x1b[2J", "default", 1_240_000_000), one("B", "disabled", 90_000)], Level::Yes);
        assert_eq!(t, "NAME       PACKAGE  INTERNET           MIC       CLIPBOARD    SIZE   CACHE\n\
                       Kōwhai[2J  a.b      default (enabled)  enabled   disabled   1.2 GB  620 MB\n\
                       B          a.b      disabled           disabled  disabled   0.1 MB  0.0 MB\n");
        assert_eq!((human(9_900_000), human(45_600_000)), ("9.9 MB".into(), "46 MB".into()));
    }

    #[test]
    fn packages_and_sizes() {
        let dir = crate::sys::test_dir("packages");
        let paths = Paths { root: dir.clone(), run: dir.join("run"), system: None };
        assert!(installed(&paths).unwrap().is_empty());
        for d in ["app/~~x==/b.game-y-z==", "app/~~w==/a.game-v==", "app/vmdl1.tmp", "data/a.game"] {
            std::fs::create_dir_all(paths.data().join(d)).unwrap();
        }
        assert_eq!(installed(&paths).unwrap(), ["a.game", "b.game"]);
        std::fs::write(paths.data().join("data/a.game/save"), vec![1; 100_000]).unwrap();
        let sizes = || -> BTreeMap<String, Size> { serde_json::from_str(&sizes(&paths.data()).unwrap()).unwrap() };
        let v = sizes();
        assert!(v["a.game"].all >= 100_000 && v["a.game"].cache == 0 && v["b.game"].all < 100_000);
        std::fs::create_dir_all(paths.data().join("data/a.game/cache/x")).unwrap();
        std::fs::write(paths.data().join("data/a.game/cache/x/y"), vec![1; 50_000]).unwrap();
        let v = sizes();
        assert!(v["a.game"].all >= 150_000 && (50_000..100_000).contains(&v["a.game"].cache));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_is_left_of_a_game() {
        let dir = crate::sys::test_dir("shared");
        let (data, sd) = (dir.join("data"), dir.join("data/media/0/Android"));
        let write = |f: PathBuf| {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "x").unwrap();
        };
        for f in ["data/a.game/files/x", "data/a.game.two/x", "data/b/x", "obb/a.game/main.obb", "obb/b.game/x", "media/b.game/x", "x"] {
            write(sd.join(f));
        }
        for f in ["mine/x", "data/data/a.game/x", "data/x"] {
            write(dir.join(f));
        }
        std::os::unix::fs::symlink(dir.join("mine"), sd.join("media/a.game")).unwrap();
        std::os::unix::fs::symlink(dir.join("mine"), sd.join("data/a.game/link")).unwrap();
        let all = || {
            let mut v = vec![dir.clone()];
            let mut n = 0;
            while n < v.len() {
                let more = inside(&v[n]);
                v.extend(more);
                n += 1;
            }
            v.sort();
            v
        };
        let before = all();
        for bad in ["", ".", "..", "...", "/", "b", "a.", ".a", "a..game", "../data", "a.game/..", "a.game/../b.game", "/a.game", "a.game ", "*", "a.*", "a.game;x", "a.game\nb.game", "$x.y"] {
            assert!(clear_shared(&data, bad).is_err(), "{bad:?}");
            assert_eq!(all(), before, "{bad:?}");
        }
        clear_shared(&data, "c.game").unwrap();
        assert_eq!(all(), before);
        clear_shared(&data, "a.game").unwrap();
        let left: Vec<PathBuf> = before.into_iter().filter(|f| !["data", "obb", "media"].iter().any(|d| f.starts_with(sd.join(d).join("a.game")))).collect();
        assert_eq!(all(), left);
        assert!(left.contains(&dir.join("mine/x")) && left.contains(&dir.join("data/data/a.game/x")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_what_is_the_games_goes() {
        let dir = crate::sys::test_dir("clear");
        let data = dir.join("data");
        let write = |p: &str| {
            let f = dir.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "x").unwrap();
        };
        let there = |p: &str| dir.join(p).exists();
        let (game, sd) = ("data/data/a.game", "data/media/0/Android");
        for f in ["mine/file", "data/data/b.game/cache/x", "data/data/b.game/save"] {
            write(f);
        }
        for f in ["cache/x", "code_cache/d/x", "files/cache/save", "save"] {
            write(&format!("{game}/{f}"));
        }
        for f in ["data/a.game/cache/x", "data/a.game/save", "media/a.game/save", "obb/a.game/main.obb"] {
            write(&format!("{sd}/{f}"));
        }
        // links to elsewhere: in the cache, and as the cache
        let link = |to: &str, at: &str| std::os::unix::fs::symlink(dir.join(to), dir.join(at)).unwrap();
        link("mine", &format!("{game}/cache/link"));
        std::fs::create_dir_all(dir.join("data/user_de/0/a.game")).unwrap();
        link("mine", "data/user_de/0/a.game/cache");

        clear(&data, "a.game", "cache").unwrap();
        for f in ["cache/x", "cache/link", "code_cache/d"] {
            assert!(!there(&format!("{game}/{f}")), "{f}");
        }
        assert!(!there(&format!("{sd}/data/a.game/cache/x")));
        for f in ["save", "files/cache/save", "cache", "code_cache"] {
            assert!(there(&format!("{game}/{f}")), "{f}");
        }
        assert!(there(&format!("{sd}/data/a.game/save")) && there("mine/file"));

        clear(&data, "a.game", "data").unwrap();
        assert_eq!(inside(&dir.join(game)).len(), CACHES.len());
        assert!(!there(&format!("{sd}/data/a.game/save")) && !there(&format!("{sd}/media/a.game/save")));
        assert!(std::fs::symlink_metadata(dir.join("data/user_de/0/a.game/cache")).is_err());
        assert!(there(&format!("{sd}/obb/a.game/main.obb")) && there("mine/file"));
        assert!(there("data/data/b.game/cache/x") && there("data/data/b.game/save"));
        assert!(clear(&data, "../b", "data").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
