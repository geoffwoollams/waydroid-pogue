//! One unpacked Android for several homes: the others take the main one's as it is (Paths::system).
//!
//! Only the main home's start unpacks it, and nothing may change it while an Android runs from it, whichever home that one
//! is of. Every Android is noted in the main home for that, with the time it started: a note of one that is gone counts
//! for nothing.

use crate::paths::{ensure_dir, real, Paths};
use crate::sys;
use anyhow::{bail, Context, Result};
use std::fs::File;
use std::path::{Path, PathBuf};

/// In the main home
const LOCK: &str = "system.lock";
const USING: &str = "using";
pub const FILES: [&str; 2] = [LOCK, USING];

/// Kept while the unpacked system may not change, or while it is changing.
pub struct Held(#[allow(dead_code)] File);

/// (A lock of this kind isn't passed on to child processes, and goes when the process closes the file anywhere: never two
/// at once in one process.)
fn hold(home: &Path, kind: libc::c_int) -> Result<Held> {
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(home.join(LOCK))?;
    let mut whole: libc::flock = unsafe { std::mem::zeroed() };
    whole.l_type = kind as _;
    let done = unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&file), libc::F_SETLKW, &whole) };
    sys::check(done, "waiting for another Android's start")?;
    Ok(Held(file))
}

/// While an Android is being started: until it is noted.
pub fn reading(paths: &Paths) -> Result<Held> {
    hold(paths.system_home(), libc::F_RDLCK as _)
}

/// To change the unpacked system or its add-ons. An error while an Android uses it; `but_own`: the home's own may.
pub fn changing(paths: &Paths, but_own: bool) -> Result<Held> {
    if let Some(home) = &paths.system {
        bail!("this Android uses the one in {}: change it there", home.display());
    }
    ensure_dir(&paths.root)?;
    let held = hold(&paths.root, libc::F_WRLCK as _)?;
    match users(&paths.root).into_iter().find(|(_, home)| !but_own || *home != real(&paths.root)) {
        Some((_, home)) => bail!("{} is in use by the Android with the games in {}: close it first", paths.root.display(), home.display()),
        None => Ok(held),
    }
}

/// Notes that this Android runs from there.
pub fn note(paths: &Paths, pid: i32) -> Result<()> {
    let dir = paths.system_home().join(USING);
    ensure_dir(&dir)?;
    let text = serde_json::to_vec(&(sys::start_time(pid), real(&paths.root)))?;
    sys::replace(&dir.join(pid.to_string()), &text).context("noting that Android uses its system")
}

/// The Androids that run from this home's system, with the homes they are of.
fn users(home: &Path) -> Vec<(i32, PathBuf)> {
    let mut found = Vec::new();
    for e in std::fs::read_dir(home.join(USING)).into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        let noted = std::fs::read(e.path()).ok().and_then(|t| serde_json::from_slice::<(Option<u64>, PathBuf)>(&t).ok());
        match noted {
            Some((Some(began), of)) if sys::start_time(pid) == Some(began) => found.push((pid, of)),
            _ => drop(std::fs::remove_file(e.path())),
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_changes_under_a_running_android() {
        let dir = sys::test_dir("shared");
        let main = Paths { root: dir.join("one"), run: dir.join("run1"), system: None };
        let second = Paths { root: dir.join("two"), run: dir.join("run2"), system: Some(main.root.clone()) };
        assert!(changing(&main, false).is_ok() && changing(&second, false).is_err());
        let mut android = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let pid = android.id() as i32;
        note(&second, pid).unwrap();
        for but_own in [false, true] {
            let e = changing(&main, but_own).err().unwrap().to_string();
            assert!(e.contains("two"), "{e}");
        }
        note(&main, pid).unwrap();
        assert!(changing(&main, false).is_err() && changing(&main, true).is_ok());
        let _ = (android.kill(), android.wait());
        assert!(changing(&main, false).is_ok());
        assert_eq!(std::fs::read_dir(main.root.join(USING)).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
