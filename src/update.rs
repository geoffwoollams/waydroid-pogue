//! `waydroid-pogue update`: gets the newest release, only when asked. The file that was started and the installed program are
//! both replaced, so that neither goes on being an old one. The new program then does the rest.

use crate::container::{self, log, which};
use crate::paths::{ensure_dir, Paths, Session};
use crate::newer::{self, Here};
use crate::{download, onefile, program, show};
use anyhow::{bail, Context, Result};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const RELEASES: &str = "https://github.com/geoffwoollams/waydroid-pogue/releases";
/// The one file's name in a release
const FILE: &str = if cfg!(target_arch = "aarch64") { "waydroid-pogue-aarch64" } else { "waydroid-pogue" };

/// The version of a waydroid-pogue somewhere, as it says itself. Those before there was `version` are older than all others.
pub fn version_of(program: &Path) -> Option<String> {
    let out = Command::new(program).arg("version").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && is_version(&said)).then_some(said)
}

fn is_version(tag: &str) -> bool {
    tag.strip_prefix("waydroid-pogue").is_some_and(|n| !n.is_empty() && n.len() < 9 && n.bytes().all(|b| b.is_ascii_digit()))
}

pub fn newer(a: &str, b: &str) -> bool {
    download::number(a) > download::number(b)
}

fn curl(url: &str, more: &[&str]) -> Result<String> {
    let mut c = Command::new("curl");
    c.args(["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "20", "--max-time", "60", "--max-filesize", "1000000"]);
    let out = c.args(more).arg("--").arg(url).stdin(Stdio::null()).output()?;
    if !out.status.success() {
        bail!("GitHub can't be reached, or has no release to give: try again later ({})", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The newest release's name, from where its address leads.
fn latest() -> Result<String> {
    let at = curl(&format!("{RELEASES}/latest"), &["-I", "-o", "/dev/null", "-w", "%{url_effective}"])?;
    let tag = at.rsplit('/').next().unwrap_or_default();
    if !is_version(tag) {
        bail!("GitHub's answer isn't a release of waydroid-pogue: {at}");
    }
    Ok(tag.into())
}

/// A file's checksum out of SHA256SUMS.
fn sum<'a>(sums: &'a str, file: &str) -> Option<&'a str> {
    sums.lines().find_map(|l| l.split_once(char::is_whitespace).filter(|(_, name)| name.trim_start().trim_start_matches('*') == file)).map(|(sum, _)| sum).filter(|s| s.len() == 64)
}

struct Copy {
    at: PathBuf,
    version: String,
    installed: bool,
}

pub fn run(session: &Session, paths: &Paths, args: &[String]) -> Result<i32> {
    let only_look = match args {
        [] => false,
        [a] if a == "--check" => true,
        _ => bail!("update [--check]"),
    };
    let own = std::env::current_exe()?;
    if show::is_pogues(&own) {
        bail!("this one belongs to Pogue, which updates it");
    }
    if let Some(tool) = ["curl", "sha256sum"].iter().find(|t| which(t).is_none()) {
        bail!("{tool} is missing: install it first");
    }
    let installed = program::installed_at(session);
    let stopped = || container::stopped(paths, &[&own, &installed]);
    if !only_look {
        stopped()?;
    }
    let mut copies = vec![Copy { at: own.clone(), version: download::version().into(), installed: own == installed }];
    if own != installed && installed.is_file() {
        let version = version_of(&installed).unwrap_or_else(|| "an older version".into());
        copies.push(Copy { at: installed.clone(), version, installed: true });
    }
    let latest = latest()?;
    if only_look {
        for c in &copies {
            let state = if newer(&latest, &c.version) { format!("{latest} is out") } else { "up to date".into() };
            println!("{}: {}, {state}", c.at.display(), c.version);
        }
        return Ok(0);
    }

    let mut failed = false;
    let (old, current): (Vec<&Copy>, Vec<&Copy>) = copies.iter().partition(|c| newer(&latest, &c.version));
    for c in &current {
        log::info(&format!("{} is up to date ({})", c.at.display(), c.version));
    }
    if !old.is_empty() {
        let new = fetch(paths, &latest, &old)?;
        // (nothing starts Android while they are being replaced)
        let _lock = container::lock(paths)?;
        stopped()?;
        for c in &old {
            match replace(session, c, &new) {
                Ok(()) => log::info(&format!("{}: {} is now {latest}", c.at.display(), c.version)),
                Err(e) => {
                    log::warn(&format!("{} was not updated: {e:#}", c.at.display()));
                    failed = true;
                }
            }
        }
        let _ = std::fs::remove_file(&new);
        let _ = std::fs::remove_dir(new.parent().unwrap());
    }

    // The images and all else belong to the version that starts the games.
    let main = if installed.is_file() { &installed } else { &own };
    if version_of(main).is_some_and(|v| !newer(&latest, &v)) {
        let status = Command::new(main).arg("__updated").status().with_context(|| format!("starting {}", main.display()))?;
        if !status.success() {
            log::warn("not everything is up to date yet: `waydroid-pogue update` tries again");
            failed = true;
        }
    }
    Ok(failed.into())
}

/// The one file that this copy is, or was installed from: that is made again from what was in it.
fn whole(copy: &Copy, to: &Path) -> Result<PathBuf> {
    if matches!(onefile::kind(&copy.at)?, onefile::Kind::One { .. }) {
        return Ok(copy.at.clone());
    }
    // (by the program that is there: each version packs in its own way)
    let made = Command::new(&copy.at).arg("__one").arg(copy.at.parent().context("folder")?).arg(to).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    if !made.success() {
        bail!("the file it was installed from can't be made again");
    }
    Ok(to.into())
}

/// The release's one file, checked, and seen to run here. It is made from one of the older ones if it can be.
fn fetch(paths: &Paths, tag: &str, old: &[&Copy]) -> Result<PathBuf> {
    let base = format!("{RELEASES}/download/{tag}");
    let sums = curl(&format!("{base}/SHA256SUMS"), &[])?;
    let sum = sum(&sums, FILE).with_context(|| format!("{tag} has no {FILE} to download"))?;
    let folder = paths.root.join("downloads");
    ensure_dir(&folder)?;
    let (url, to) = (format!("{base}/{FILE}"), download::place(&folder, FILE, sum));
    if download::hash(&to).as_deref() != Some(sum) {
        // (the .tar.xz unpacked somewhere may lie among other files, and isn't replaced)
        let bases: Vec<&Copy> = old.iter().copied().filter(|c| c.installed || matches!(onefile::kind(&c.at), Ok(onefile::Kind::One { .. }))).collect();
        let (made, again) = (folder.join("one.new"), folder.join("one.old"));
        let older = |version: &str| whole(bases.iter().find(|c| c.version == version).context("another version")?, &again);
        let r = newer::make(&download::Web::new(&folder), FILE, &url, sum, None, Here::Versions(bases.iter().map(|c| c.version.clone()).collect()), &older, &made);
        let _ = std::fs::remove_file(&again);
        if r? {
            std::fs::rename(&made, &to)?;
        }
    }
    let new = download::file(&folder, FILE, sum, &url)?;
    std::fs::set_permissions(&new, PermissionsExt::from_mode(0o755))?;
    if !matches!(onefile::kind(&new)?, onefile::Kind::One { .. }) || version_of(&new).as_deref() != Some(tag) {
        let _ = std::fs::remove_file(&new);
        bail!("what was downloaded doesn't run here, or isn't {tag}: nothing was changed");
    }
    Ok(new)
}

fn replace(session: &Session, copy: &Copy, new: &Path) -> Result<()> {
    if copy.installed {
        return program::put_one(session, new);
    }
    match onefile::kind(&copy.at)? {
        onefile::Kind::One { .. } => replace_file(&copy.at, new),
        _ => bail!("it is from the .tar.xz: unpack the new one over it, from {RELEASES}/latest"),
    }
}

/// The new file is whole before it takes the old one's place, in one go.
fn replace_file(old: &Path, new: &Path) -> Result<()> {
    let beside = old.with_file_name(".waydroid-pogue.update");
    let r = (|| -> Result<()> {
        let mode = std::fs::metadata(old)?.permissions();
        let _ = std::fs::remove_file(&beside);
        let mut to = std::fs::File::create_new(&beside)?;
        std::io::copy(&mut std::fs::File::open(new)?, &mut to)?;
        to.set_permissions(mode)?;
        Ok(crate::sys::switch(&beside, old)?)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_numbers() {
        assert!(newer("waydroid-pogue10", "waydroid-pogue9"));
        assert!(!newer("waydroid-pogue9", "waydroid-pogue10") && !newer("waydroid-pogue9", "waydroid-pogue9"));
        assert!(newer("waydroid-pogue1", "an older version"));
        assert!(is_version("waydroid-pogue6"));
        for no in ["", "latest", "waydroid-pogue", "waydroid-pogue6a", "waydroid-pogue-6", "android13-pogue4", "waydroid-pogue99999999999"] {
            assert!(!is_version(no), "{no}");
        }
    }

    #[test]
    fn the_checksum_of_the_one_file() {
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let sums = format!("{a}  waydroid-pogue-x86_64.tar.xz\n{b}  waydroid-pogue\n");
        assert_eq!(sum(&sums, "waydroid-pogue"), Some(b.as_str()));
        assert_eq!(sum(&sums, "waydroid"), None);
        assert_eq!(sum("abc  waydroid-pogue\n", "waydroid-pogue"), None);
        assert_eq!(sum("<html>", "waydroid-pogue"), None);
    }

    #[test]
    fn a_file_is_replaced_whole_or_not_at_all() {
        let dir = crate::sys::test_dir("update");
        let (old, new) = (dir.join("my waydroid"), dir.join("new"));
        std::fs::write(&old, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        std::fs::set_permissions(&old, PermissionsExt::from_mode(0o750)).unwrap();
        assert!(replace_file(&old, &dir.join("nothing")).is_err());
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "old");
        let is = { let old = old.clone(); move || std::fs::read_to_string(&old).unwrap() };
        crate::sys::switching::check(is, "old", "new", &|| replace_file(&old, &new));
        assert_eq!(std::fs::metadata(&old).unwrap().permissions().mode() & 0o777, 0o750);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
