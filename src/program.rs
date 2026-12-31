//! This program put in place for good, without root: its files in the player's own folder for programs, the command, its entry in
//! the menu of programs, and files opened with a double click. And all of that taken away again.

use crate::container::{self, log};
use crate::paths::{ensure_dir, Paths, Session};
use crate::texts::{text, with};
use crate::{addon, download, onefile, open, setup, shell, shortcut, sys, update, window};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const NAME: &str = "waydroid-pogue";
/// What a release holds. Nothing else is taken from the folder it was unpacked in, which may be anyone's.
const FILES: [&str; 9] = [NAME, "pasta", "nvidia", "icu70-arm", "midi", "licenses", "LICENSE", "NOTICE", "THIRD-PARTY.md"];

struct Places {
    /// ~/.local/lib/waydroid-pogue
    folder: PathBuf,
    /// ~/.local/bin/waydroid-pogue
    command: PathBuf,
}

fn places(session: &Session) -> Places {
    // (for root, by way of sudo, it may be root's)
    let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute() && !sys::is_root()).unwrap_or_else(|| session.home.clone());
    Places { folder: home.join(".local/lib").join(NAME), command: home.join(".local/bin").join(NAME) }
}

/// Where the installed program is, or will be. Links on the way there are followed.
pub fn installed_at(session: &Session) -> PathBuf {
    let folder = places(session).folder;
    let home = folder.ancestors().nth(3).unwrap();
    let rest = folder.strip_prefix(home).unwrap();
    folder.canonicalize().unwrap_or_else(|_| home.canonicalize().unwrap_or_else(|_| home.into()).join(rest)).join(NAME)
}

/// Whether this is the copy that was put in place.
pub fn is_installed(session: &Session) -> bool {
    let own = std::env::current_exe().ok();
    own.is_some() && own == places(session).folder.join(NAME).canonicalize().ok()
}

/// What to write in a terminal for the one part that needs root. (sudo doesn't look in the player's own folders.)
pub fn setup_command() -> String {
    let own = std::env::current_exe().unwrap_or_else(|_| NAME.into());
    format!("sudo {} setup", word(&own.to_string_lossy()))
}

pub fn word(path: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/._-+".contains(c);
    if path.chars().all(plain) { path.into() } else { format!("'{}'", path.replace('\'', "'\\''")) }
}

/// Puts a release's one file in place of the installed program.
pub fn put_one(session: &Session, file: &Path) -> Result<()> {
    let onefile::Kind::One { program } = onefile::kind(file)? else { bail!("{} isn't a whole release", file.display()) };
    put(&places(session), |new| onefile::unpack(file, program, new))
}

/// `shown`: with a window that says how far it is. `force`: also in place of a newer one.
pub fn install(session: &Session, paths: &Paths, shown: bool, force: bool) -> Result<i32> {
    if !is_installed(session) {
        let to = places(session);
        let there = Some(installed_at(session)).filter(|p| p.is_file()).and_then(|p| update::version_of(&p));
        if let Some(there) = there.filter(|t| !force && update::newer(t, download::version())) {
            let own = std::env::current_exe()?;
            bail!("{there} is installed, which is newer than this {}. To put this one in its place: {} install --force", download::version(), word(&own.to_string_lossy()));
        }
        container::stopped(paths, &[&installed_at(session)])?;
        let own = std::env::current_exe()?;
        match onefile::kind(&own)? {
            onefile::Kind::One { program } => put(&to, |new| onefile::unpack(&own, program, new))?,
            _ => put(&to, |new| copy_files(own.parent().context("folder")?, new))?,
        }
        log::info(&format!("installed in {}", to.folder.display()));
        let new = to.folder.join(NAME);
        for f in shortcut::now_at(session, &own, &new) {
            log::info(&format!("{} starts the installed one now", f.display()));
        }
        // The rest is done by the copy: what it writes down leads to itself, and what a computer allows can go by its path.
        let status = Command::new(new).arg("install").args(shown.then_some("--window")).status().context("starting the installed waydroid-pogue")?;
        return Ok(status.code().unwrap_or(1));
    }
    if !shown || !window::open(NAME) {
        return finish(session, paths, false);
    }
    let r = finish(session, paths, false);
    if !window::closed() {
        window::message(match &r {
            Ok(_) if !setup::missing(session).is_empty() => setup_needed(),
            Ok(_) if setup::copy_wanted() => format!("{}\n\n{}", open::how(), icons_wanted()),
            Ok(_) => open::how(),
            Err(e) => format!("{e:#}"),
        });
    }
    window::done();
    r
}

/// What is left to do after an update, by the new program.
pub fn updated(session: &Session, paths: &Paths) -> Result<i32> {
    if is_installed(session) {
        return finish(session, paths, true);
    }
    if ["system.img", "vendor.img"].iter().any(|i| paths.images().join(i).exists() || container::unpacked(paths, &paths.images().join(i))) {
        download::run(paths, &[])?;
    }
    log::info(&format!("not installed yet: {} install", word(&std::env::current_exe()?.to_string_lossy())));
    Ok(0)
}

fn finish(session: &Session, paths: &Paths, update: bool) -> Result<i32> {
    open::register(session, update)?;
    log::info("Android games open with a double click now, and waydroid-pogue is in the menu of programs");
    if update {
        // (with the translator only where there is one)
        download::run(paths, &[])?;
    } else {
        get(paths)?;
    }
    let to = places(session);
    if let Some(advice) = to.command.ancestors().nth(3).and_then(|home| shell::advice(home, &to.command)) {
        log::info(&advice);
    }
    let icons = setup::copy_wanted();
    if setup::missing(session).is_empty() {
        log::info("ready: double-click an Android game, or `waydroid-pogue open FILE`");
        if icons {
            log::info(&format!("for GNOME's file manager to show the games' own icons, once: {}", setup_command()));
        }
    } else {
        let why = if icons { "for Android to run here, and for GNOME's file manager to show the games' own icons" } else { "for Android to run here" };
        log::info(&format!("one thing left, once, {why}: {}", setup_command()));
    }
    Ok(0)
}

/// Android, and what runs games made for ARM phones, which most are.
pub fn get(paths: &Paths) -> Result<()> {
    download::run(paths, &[])?;
    if addon::translator_for_cpu().is_some() {
        if let Err(e) = download::run(paths, &["arm".into()]) {
            // (it comes from somewhere else, and the other games run without it)
            if window::closed() {
                return Err(e);
            }
            log::warn(&format!("games made only for ARM phones won't run yet ({e:#}): `waydroid-pogue download arm` tries again"));
        }
    }
    Ok(())
}

/// Copies the program. The one that was there stays until the new one is whole.
fn put(to: &Places, fill: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    if to.folder.exists() && !to.folder.join(NAME).is_file() {
        bail!("{} is there already, and not from waydroid-pogue", to.folder.display());
    }
    if to.command.symlink_metadata().is_ok() && !leads_here(to) {
        bail!("{} is there already: move it away first", to.command.display());
    }
    let folder = to.folder.canonicalize().unwrap_or_else(|_| to.folder.clone());
    let (new, old) = (folder.with_extension("new"), folder.with_extension("old"));
    // (stopped between the two steps below, the last time)
    if !folder.exists() && old.exists() {
        std::fs::rename(&old, &folder)?;
    }
    for d in [&new, &old] {
        if d.exists() {
            std::fs::remove_dir_all(d)?;
        }
    }
    ensure_dir(&new)?;
    if let Err(e) = fill(&new) {
        let _ = std::fs::remove_dir_all(&new);
        return Err(e);
    }
    sys::sync(&new)?;
    // (some file systems can't have them change places in one go)
    let gone = if folder.exists() && sys::exchange(&new, &folder).is_ok() {
        &new
    } else {
        if folder.exists() {
            std::fs::rename(&folder, &old)?;
        }
        if let Err(e) = std::fs::rename(&new, &folder) {
            let _ = std::fs::rename(&old, &folder);
            return Err(e.into());
        }
        &old
    };
    sys::sync_folder_of(&folder);
    let _ = std::fs::remove_dir_all(gone);
    if to.command.symlink_metadata().is_err() {
        ensure_dir(to.command.parent().unwrap())?;
        std::os::unix::fs::symlink(to.folder.join(NAME), &to.command).with_context(|| format!("making {}", to.command.display()))?;
    }
    Ok(())
}

/// The release's files out of the folder it was unpacked in.
fn copy_files(from: &Path, to: &Path) -> Result<()> {
    for name in FILES {
        let file = from.join(name);
        if file.symlink_metadata().is_ok() {
            copy(&file, &to.join(name)).with_context(|| format!("copying {}", file.display()))?;
        }
    }
    Ok(())
}

fn leads_here(to: &Places) -> bool {
    std::fs::read_link(&to.command).is_ok_and(|l| l == to.folder.join(NAME))
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    let m = from.symlink_metadata()?;
    if m.is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
    } else if m.is_dir() {
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy(&e.path(), &to.join(e.file_name()))?;
        }
    } else {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

/// Takes away what `install` made. The games, their saves and Android stay for another time, unless `all`.
pub fn uninstall(session: &Session, paths: &Paths, all: bool) -> Result<()> {
    container::stopped(paths, &[&installed_at(session)])?;
    if all && pogues(session) {
        bail!("Pogue keeps its Android games in {} too: remove them in Pogue. (`uninstall` without --all removes the program alone)", paths.root.display());
    }
    let to = places(session);
    let there = to.folder.join(NAME).is_file();
    if !there && !all {
        bail!("waydroid-pogue isn't installed");
    }
    if all {
        remove_games(session, paths)?;
        log::info("the games, their saves and Android are deleted");
    }
    if there {
        open::unregister(session);
        for f in shortcut::remove_all(session, &to.folder.join(NAME)) {
            log::info(&format!("removed {}", f.display()));
        }
        if leads_here(&to) {
            std::fs::remove_file(&to.command)?;
        }
        std::fs::remove_dir_all(&to.folder)?;
        log::info("waydroid-pogue is removed");
        if let Some(copy) = setup::copies() {
            log::info(&format!("its copy for GNOME's file manager is still there: sudo rm -r {}", copy.display()));
        }
    }
    if !all && paths.root.exists() {
        log::info(&format!("your games and their saves are still in {}, for when you install it again", paths.root.display()));
    }
    Ok(())
}

/// Whether Pogue has Android games here, which are in the same folder.
fn pogues(session: &Session) -> bool {
    std::env::var_os("WAYDROID_POGUE_HOME").is_none() && pogues_own(session).is_some()
}

/// The one Pogue has for itself.
pub fn pogues_own(session: &Session) -> Option<PathBuf> {
    Some(shortcut::data(session).join("pogue/android/runtime").join(NAME)).filter(|p| p.exists())
}

fn remove_games(session: &Session, paths: &Paths) -> Result<()> {
    let apps = crate::android::known_apps(paths).unwrap_or_default();
    container::purge(session, paths)?;
    for a in apps {
        shortcut::remove(session, paths, &a.package);
    }
    // (only what is ours: the folder can be one the player chose. Pictures of games stay)
    for d in [paths.images(), paths.addons(), paths.root.join("downloads")] {
        if d.exists() {
            std::fs::remove_dir_all(&d).with_context(|| format!("deleting {}", d.display()))?;
        }
    }
    for f in ["downloaded.json", "x11-software", "unfinished", "network.json", crate::shared::FILES[0]] {
        let _ = std::fs::remove_file(paths.root.join(f));
    }
    let _ = std::fs::remove_dir_all(paths.root.join(crate::shared::FILES[1]));
    let _ = std::fs::remove_dir(&paths.root);
    Ok(())
}

fn icons_wanted() -> String {
    with("For GNOME's file manager to show the games' own icons, write this in a terminal, once:\n{command}", &[("command", &setup_command())])
}

fn setup_needed() -> String {
    with("This computer has to be set up for Android first, once. Write this in a terminal:\n{command}", &[("command", &setup_command())])
}

/// Before a game is opened: asks whether Android may be downloaded, if it isn't here. False: the player would rather not.
pub fn ready(session: &Session, paths: &Paths, desktop: bool) -> Result<bool> {
    if !setup::missing(session).is_empty() {
        bail!(setup_needed());
    }
    if ["system.img", "vendor.img"].iter().all(|i| paths.images().join(i).exists() || container::unpacked(paths, &paths.images().join(i))) {
        return Ok(true);
    }
    if !desktop || !window::open(NAME) {
        bail!(text("Android isn't here yet. Write this in a terminal: waydroid-pogue install"));
    }
    if !window::question(text("Android games need Android itself, which has to be downloaded once (about 520 MB)."), text("Download")) {
        return Ok(false);
    }
    get(paths)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_is_put_in_place_and_replaced() {
        let dir = crate::sys::test_dir("program");
        let from = dir.join("unpacked");
        let to = Places { folder: dir.join("lib/waydroid-pogue"), command: dir.join("bin/waydroid-pogue") };
        std::fs::create_dir_all(from.join("nvidia/root/lib")).unwrap();
        std::fs::create_dir_all(from.join(crate::midi::FOLDER).join("root")).unwrap();
        for (f, t) in [(NAME, "1"), ("pasta", "p"), ("nvidia/root/lib/a.so", "a"), ("midi/root/a.jar", "m"), ("holiday.jpg", "mine")] {
            std::fs::write(from.join(f), t).unwrap();
        }
        std::os::unix::fs::symlink("a.so", from.join("nvidia/root/lib/b.so")).unwrap();
        put(&to, |new| copy_files(&from, new)).unwrap();
        let read = |f: &str| std::fs::read_to_string(to.folder.join(f)).ok();
        assert_eq!((read(NAME), read("nvidia/root/lib/b.so"), read("holiday.jpg")), (Some("1".into()), Some("a".into()), None));
        assert_eq!(read("midi/root/a.jar").as_deref(), Some("m"));
        assert_eq!(std::fs::read_to_string(&to.command).unwrap(), "1");
        std::fs::write(from.join(NAME), "2").unwrap();
        std::fs::remove_file(from.join("pasta")).unwrap();
        put(&to, |new| copy_files(&from, new)).unwrap();
        assert_eq!((std::fs::read_to_string(&to.command).unwrap().as_str(), read("pasta")), ("2", None));
        assert_eq!(std::fs::read_dir(dir.join("lib")).unwrap().count(), 1);
        // one that isn't whole changes nothing
        assert!(put(&to, |new| std::fs::write(new.join(NAME), "3").map_err(Into::into).and_then(|_| bail!("damaged"))).is_err());
        assert_eq!(std::fs::read_to_string(&to.command).unwrap(), "2");
        assert_eq!(std::fs::read_dir(dir.join("lib")).unwrap().count(), 1);
        // somebody else's are left alone
        std::fs::remove_file(&to.command).unwrap();
        std::fs::write(&to.command, "other").unwrap();
        assert!(put(&to, |new| copy_files(&from, new)).is_err());
        assert_eq!(std::fs::read_to_string(&to.command).unwrap(), "other");
        std::fs::remove_file(&to.command).unwrap();
        std::fs::remove_file(to.folder.join(NAME)).unwrap();
        assert!(put(&to, |new| copy_files(&from, new)).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_path_in_a_terminal() {
        assert_eq!(word("/home/player/.local/lib/waydroid-pogue/waydroid-pogue"), "/home/player/.local/lib/waydroid-pogue/waydroid-pogue");
        assert_eq!(word("/home/player/my games/it's"), "'/home/player/my games/it'\\''s'");
    }
}
