//! Icons for games on the desktop and in its menu of programs, for playing without Pogue.

use crate::android::App;
use crate::paths::{real, Paths, Session};
use anyhow::{bail, Context, Result};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// In every file written here, so that no other is ever replaced or removed.
const OURS: &str = "X-Waydroid-Pogue=true";

/// Writes the game's shortcuts and returns where they are. `options` go to `launch`.
pub fn create(session: &Session, paths: &Paths, app: &App, options: &[&str]) -> Result<Vec<PathBuf>> {
    let mut command = this_program()?;
    command.extend(["launch".into(), app.package.clone()]);
    command.extend(options.iter().map(|o| o.to_string()));
    let text = entry(app, &command);
    let places = files(session, &app.package, paths.tag(session).as_deref());
    for p in &places {
        if p.exists() && !ours(p) {
            bail!("{} is there already, and not from waydroid-pogue", p.display());
        }
    }
    for p in &places {
        crate::paths::ensure_dir(p.parent().context("folder")?)?;
        let new = p.with_extension("new");
        std::fs::write(&new, &text).with_context(|| format!("writing {}", new.display()))?;
        // (desktops ask before they start one that isn't a program)
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&new, p)?;
    }
    // (as versions up to 6 named them)
    for old in files(session, &app.package, None).iter().filter(|p| !places.contains(p) && starts(p, session, paths)) {
        let _ = std::fs::remove_file(old);
    }
    Ok(places)
}

/// The command that starts this program again, with the folders it was told to use.
pub fn this_program() -> Result<Vec<String>> {
    let exe = std::env::current_exe()?;
    let folders = ["WAYDROID_POGUE_HOME", "WAYDROID_POGUE_IMAGES", "WAYDROID_POGUE_SYSTEM"]
        .iter()
        .filter_map(|v| std::env::var(v).ok().map(|to| format!("{v}={to}")));
    let mut command: Vec<String> = folders.collect();
    if !command.is_empty() {
        command.insert(0, "env".into());
    }
    command.push(exe.to_str().context("the program's path is not text")?.into());
    Ok(command)
}

/// Removes the game's shortcuts, but not those of the same game in another home. Returns those that were there.
pub fn remove(session: &Session, paths: &Paths, package: &str) -> Vec<PathBuf> {
    let tag = paths.tag(session);
    let mut all = files(session, package, None);
    all.extend(tag.iter().flat_map(|t| files(session, package, Some(t))));
    all.into_iter().filter(|p| starts(p, session, paths) && std::fs::remove_file(p).is_ok()).collect()
}

/// Whether it is a shortcut of ours, to a game in this home.
fn starts(file: &Path, session: &Session, paths: &Paths) -> bool {
    let Some(text) = std::fs::read_to_string(file).ok().filter(|_| ours(file)) else { return false };
    match home_in(&text) {
        Some(home) => real(&home) == real(&paths.root),
        None => paths.tag(session).is_none(),
    }
}

/// The home an entry names, as `entry` wrote it.
fn home_in(entry: &str) -> Option<PathBuf> {
    let line = entry.lines().find_map(|l| l.strip_prefix("Exec="))?.replace("\\\\", "\\");
    let (before, rest) = line.split_once("WAYDROID_POGUE_HOME=")?;
    let quoted = before.ends_with('"');
    let (mut home, mut rest) = (String::new(), rest.chars());
    while let Some(c) = rest.next() {
        match c {
            '\\' if quoted => home.extend(rest.next()),
            '"' if quoted => break,
            ' ' if !quoted => break,
            c => home.push(c),
        }
    }
    Some(home.replace("%%", "%").into())
}

/// Every file of ours, for any game.
fn all(session: &Session) -> Vec<PathBuf> {
    let folders = [Some(data(session).join("applications")), desktop(session)];
    let files = folders.into_iter().flatten().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path());
    files.filter(|p| p.extension().is_some_and(|e| e == "desktop") && ours(p)).collect()
}

/// Has the shortcuts that start the program at `old` start the one at `new`. Returns those.
pub fn now_at(session: &Session, old: &Path, new: &Path) -> Vec<PathBuf> {
    let word = |p: &Path| p.to_str().map(|p| value(&argument(p)));
    let (Some(old), Some(new)) = (word(old), word(new)) else { return vec![] };
    let change = |p: &PathBuf| {
        let text = std::fs::read_to_string(p).ok()?;
        let changed = moved(&text, &old, &new)?;
        let at = p.with_extension("new");
        std::fs::write(&at, changed).ok()?;
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).ok()?;
        std::fs::rename(&at, p).ok()
    };
    all(session).into_iter().filter(|p| change(p).is_some()).collect()
}

/// The entry with one program in place of another, if it has that.
fn moved(entry: &str, old: &str, new: &str) -> Option<String> {
    let line = entry.lines().find(|l| l.starts_with("Exec="))?;
    let (before, after) = line.split_once(&format!("{old} launch "))?;
    before.ends_with(['=', ' ']).then(|| entry.replacen(line, &format!("{before}{new} launch {after}"), 1))
}

/// Removes the shortcuts that start this program. Returns those.
pub fn remove_all(session: &Session, program: &Path) -> Vec<PathBuf> {
    let Some(word) = program.to_str().map(|p| value(&argument(p))) else { return vec![] };
    let mine = |p: &PathBuf| std::fs::read_to_string(p).is_ok_and(|t| moved(&t, &word, "").is_some());
    all(session).into_iter().filter(|p| mine(p) && std::fs::remove_file(p).is_ok()).collect()
}

fn ours(file: &Path) -> bool {
    std::fs::read_to_string(file).is_ok_and(|t| t.lines().any(|l| l == OURS))
}

/// `tag`: the home's (Paths::tag). The same game can be in several.
fn files(session: &Session, package: &str, tag: Option<&str>) -> Vec<PathBuf> {
    let name = format!("waydroid-pogue-{package}{}.desktop", tag.map(|t| format!("-{t}")).unwrap_or_default());
    let mut v = vec![data(session).join("applications").join(&name)];
    v.extend(desktop(session).map(|d| d.join(&name)));
    v
}

/// Where desktops look for the player's own programs, types and icons.
pub fn data(session: &Session) -> PathBuf {
    folder("XDG_DATA_HOME").unwrap_or_else(|| session.home.join(".local/share"))
}

pub fn config(session: &Session) -> PathBuf {
    folder("XDG_CONFIG_HOME").unwrap_or_else(|| session.home.join(".config"))
}

fn folder(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute())
}

/// The folder whose files are shown on the desktop, whatever it is called in the player's language.
fn desktop(session: &Session) -> Option<PathBuf> {
    let dir = std::fs::read_to_string(config(session).join("user-dirs.dirs"))
        .ok()
        .and_then(|t| desktop_in(&t, &session.home))
        .unwrap_or_else(|| session.home.join("Desktop"));
    // (the home folder itself: the player has none)
    (dir.is_dir() && dir != session.home).then_some(dir)
}

fn desktop_in(user_dirs: &str, home: &Path) -> Option<PathBuf> {
    let value = user_dirs.lines().find_map(|l| l.trim().strip_prefix("XDG_DESKTOP_DIR="))?.trim().trim_matches('"');
    match value.strip_prefix("$HOME") {
        Some(rest) => Some(home.join(rest.trim_matches('/')).components().collect()),
        None => Some(PathBuf::from(value)).filter(|p| p.is_absolute()),
    }
}

fn entry(app: &App, command: &[String]) -> String {
    let icon = app.icon.as_ref().and_then(|i| i.to_str()).map(|i| format!("Icon={}\n", value(i))).unwrap_or_default();
    let exec: Vec<_> = command.iter().map(|a| argument(a)).collect();
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\n{icon}Terminal=false\nCategories=Game;\nStartupWMClass=waydroid.{}\n{OURS}\n",
        value(&app.label),
        value(&exec.join(" ")),
        app.package
    )
}

/// A text as desktop entries have it, on one line.
pub fn value(text: &str) -> String {
    let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    text.trim().replace('\\', "\\\\")
}

/// One word of a command.
pub fn argument(word: &str) -> String {
    let word = word.replace('%', "%%");
    if !word.is_empty() && word.chars().all(|c| c.is_alphanumeric() || "/._-=%+:,@".contains(c)) {
        return word;
    }
    let mut s = String::from("\"");
    for c in word.chars() {
        if "\"`$\\".contains(c) {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('"');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_of_a_command() {
        assert_eq!(argument("/opt/a/waydroid-pogue"), "/opt/a/waydroid-pogue");
        assert_eq!(argument("/opt/my games/100%"), "\"/opt/my games/100%%\"");
        assert_eq!(argument("a$b\"c"), "\"a\\$b\\\"c\"");
        assert_eq!(value("Two\nlines \\ here\n"), "Two lines \\\\ here");
    }

    #[test]
    fn a_shortcut_follows_the_program() {
        let app = App { package: "a.b".into(), label: "Game".into(), version: "1".into(), updated: 0, icon: None, resize: None };
        let from = |program: &str| entry(&app, &["env".into(), "WAYDROID_POGUE_HOME=/data/x".into(), program.into(), "launch".into(), "a.b".into(), "--windowed".into()]);
        let word = |p: &str| value(&argument(p));
        let (old, new) = ("/home/player/my games/waydroid-pogue", "/home/player/.local/lib/waydroid-pogue/waydroid-pogue");
        assert_eq!(moved(&from(old), &word(old), &word(new)), Some(from(new)));
        assert_eq!(moved(&from(new), &word(old), &word(new)), None);
        assert_eq!(moved(&from("/opt/waydroid-pogue"), "waydroid-pogue", "x"), None);
    }

    #[test]
    fn the_same_game_in_two_homes() {
        let app = App { package: "a.b".into(), label: "Game".into(), version: "1".into(), updated: 0, icon: None, resize: None };
        let dir = crate::sys::test_dir("shortcuts");
        let session = Session { uid: 0, gid: 0, user: "player".into(), home: dir.clone(), runtime_dir: dir.clone(), wayland_display: None };
        let of = |home: PathBuf| Paths { root: home, run: dir.join("run"), system: None };
        let write = |name: &str, home: Option<&Path>| {
            let mut command: Vec<String> = home.map(|h| vec!["env".into(), format!("WAYDROID_POGUE_HOME={}", h.display())]).unwrap_or_default();
            command.extend(["/opt/waydroid-pogue".into(), "launch".into(), "a.b".into()]);
            let file = dir.join(name);
            std::fs::write(&file, entry(&app, &command)).unwrap();
            file
        };
        let usual = of(dir.join(".local/share/waydroid-pogue"));
        for name in ["plain", "with space", "odd \\ \"100%\" $x"] {
            let other = of(dir.join(name));
            let file = write("x.desktop", Some(&other.root));
            assert_eq!(home_in(&std::fs::read_to_string(&file).unwrap()).as_ref(), Some(&other.root));
            assert!(starts(&file, &session, &other) && !starts(&file, &session, &usual));
        }
        for file in [write("y.desktop", None), write("z.desktop", Some(&usual.root))] {
            assert!(starts(&file, &session, &usual) && !starts(&file, &session, &of(dir.join("plain"))));
        }
        let names = |p: &Paths| files(&session, "a.b", p.tag(&session).as_deref());
        assert!(names(&usual)[0].ends_with("waydroid-pogue-a.b.desktop") && names(&usual) != names(&of(dir.join("plain"))));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_desktop_folder() {
        let home = Path::new("/home/player");
        let dirs = |v: &str| desktop_in(&format!("# x\nXDG_DESKTOP_DIR=\"{v}\"\nXDG_MUSIC_DIR=\"$HOME/M\"\n"), home);
        assert_eq!(dirs("$HOME/Schreibtisch"), Some("/home/player/Schreibtisch".into()));
        assert_eq!(dirs("$HOME/"), Some(home.into()));
        assert_eq!(dirs("/data/Desktop"), Some("/data/Desktop".into()));
        assert_eq!(dirs("odd"), None);
    }
}
