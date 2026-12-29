//! `packages`: what is installed, with its name, internet access and size. Android isn't started for it.

use crate::access::Settings;
use crate::android::{check_package_name, known_apps};
use crate::paths::{Paths, Session};
use crate::{apk, userns};
use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Where a package's files are in Android's /data, besides its APKs.
const PLACES: [&str; 5] = ["data", "user_de/0", "media/0/Android/data", "media/0/Android/obb", "media/0/Android/media"];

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
    /// On the disk, saves and all, in bytes
    size: u64,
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
fn app_folders(data: &Path) -> Result<Vec<std::path::PathBuf>> {
    let outer = match std::fs::read_dir(data.join("app")) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).context("reading what is installed"),
    };
    Ok(outer.flatten().filter_map(|e| std::fs::read_dir(e.path()).ok()).flatten().flatten().map(|e| e.path()).collect())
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
    let sizes: BTreeMap<String, u64> = serde_json::from_str(&sizes)?;
    let mut v: Vec<Package> = packages
        .into_iter()
        .map(|p| Package {
            version_code: apk::installed(paths, &p).map(|a| a.version.to_string()).unwrap_or_default(),
            label: apps.iter().find(|a| a.package == p).map_or_else(|| p.clone(), |a| a.label.clone()),
            internet: match settings.own(&p) {
                Some(true) => "enabled",
                Some(false) => "disabled",
                None => "default",
            },
            internet_allowed: settings.allows(&p),
            size: sizes.get(&p).copied().unwrap_or(0),
            package: p,
        })
        .collect();
    v.sort_by_key(|p| p.label.to_lowercase());
    Ok(v)
}

/// As Android's root: the bytes each package takes, as JSON.
pub fn sizes(data: &Path) -> Result<String> {
    let mut v = BTreeMap::<String, u64>::new();
    for dir in app_folders(data)? {
        if let Some(p) = owner(&dir) {
            *v.entry(p.into()).or_default() += size(&dir);
        }
    }
    for (p, n) in &mut v {
        *n += PLACES.iter().map(|at| size(&data.join(at).join(p))).sum::<u64>();
    }
    Ok(serde_json::to_string(&v)?)
}

/// What a file or folder takes on the disk. (Links aren't followed, and what goes away meanwhile counts for nothing.)
fn size(path: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(path) else { return 0 };
    let inside = m.is_dir().then(|| std::fs::read_dir(path).ok()).flatten().into_iter().flatten().flatten();
    m.blocks() * 512 + inside.map(|e| size(&e.path())).sum::<u64>()
}

/// For people to read.
pub fn table(packages: &[Package], enabled: bool) -> String {
    let word = |on: bool| if on { "enabled" } else { "disabled" };
    let default = format!("default ({})", word(enabled));
    let mut rows = vec![["NAME", "PACKAGE", "INTERNET", "SIZE"].map(String::from)];
    rows.extend(packages.iter().map(|p| {
        let internet = if p.internet == "default" { &default } else { p.internet };
        // (a game chooses its own name: nothing in it is for the terminal)
        [p.label.chars().filter(|c| !c.is_control()).collect(), p.package.clone(), internet.into(), human(p.size)]
    }));
    let width = |n: usize| rows.iter().map(|r| r[n].chars().count()).max().unwrap_or(0);
    let w = [width(0), width(1), width(2), width(3)];
    let mut out = String::new();
    for [name, package, internet, size] in &rows {
        out += &format!("{name:<0$}  {package:<1$}  {internet:<2$}  {size:>3$}\n", w[0], w[1], w[2], w[3]);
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
            package: "a.b".into(), version_code: "1".into(), label: label.into(), internet, internet_allowed: true, size,
        };
        let t = table(&[one("Kōwhai\x1b[2J", "default", 1_240_000_000), one("B", "disabled", 90_000)], true);
        assert_eq!(t, "NAME       PACKAGE  INTERNET             SIZE\n\
                       Kōwhai[2J  a.b      default (enabled)  1.2 GB\n\
                       B          a.b      disabled           0.1 MB\n");
        assert_eq!((human(9_900_000), human(45_600_000)), ("9.9 MB".into(), "46 MB".into()));
    }

    #[test]
    fn packages_and_sizes() {
        let dir = crate::sys::test_dir("packages");
        let paths = Paths { root: dir.clone(), run: dir.join("run") };
        assert!(installed(&paths).unwrap().is_empty());
        for d in ["app/~~x==/b.game-y-z==", "app/~~w==/a.game-v==", "app/vmdl1.tmp", "data/a.game"] {
            std::fs::create_dir_all(paths.data().join(d)).unwrap();
        }
        assert_eq!(installed(&paths).unwrap(), ["a.game", "b.game"]);
        std::fs::write(paths.data().join("data/a.game/save"), vec![1; 100_000]).unwrap();
        let v: BTreeMap<String, u64> = serde_json::from_str(&sizes(&paths.data()).unwrap()).unwrap();
        assert!(v["a.game"] >= 100_000 && v["b.game"] < 100_000, "{v:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
