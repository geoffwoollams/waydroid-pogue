//! Icons for games on the desktop and in its menu of programs, for playing without Pogue.

use crate::android::App;
use crate::paths::Session;
use anyhow::{bail, Context, Result};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// In every file written here, so that no other is ever replaced or removed.
const OURS: &str = "X-Waydroid-Pogue=true";

/// Writes the game's shortcuts and returns where they are. `options` go to `launch`.
pub fn create(session: &Session, app: &App, options: &[&str]) -> Result<Vec<PathBuf>> {
    let mut command = this_program()?;
    command.extend(["launch".into(), app.package.clone()]);
    command.extend(options.iter().map(|o| o.to_string()));
    let text = entry(app, &command);
    let places = files(session, &app.package);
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
    Ok(places)
}

/// The command that starts this program again, with the folders it was told to use.
pub fn this_program() -> Result<Vec<String>> {
    let exe = std::env::current_exe()?;
    let folders = ["WAYDROID_POGUE_HOME", "WAYDROID_POGUE_IMAGES"]
        .iter()
        .filter_map(|v| std::env::var(v).ok().map(|to| format!("{v}={to}")));
    let mut command: Vec<String> = folders.collect();
    if !command.is_empty() {
        command.insert(0, "env".into());
    }
    command.push(exe.to_str().context("the program's path is not text")?.into());
    Ok(command)
}

/// Removes the game's shortcuts. Returns those that were there.
pub fn remove(session: &Session, package: &str) -> Vec<PathBuf> {
    files(session, package).into_iter().filter(|p| ours(p) && std::fs::remove_file(p).is_ok()).collect()
}

fn ours(file: &Path) -> bool {
    std::fs::read_to_string(file).is_ok_and(|t| t.lines().any(|l| l == OURS))
}

fn files(session: &Session, package: &str) -> Vec<PathBuf> {
    let name = format!("waydroid-pogue-{package}.desktop");
    let mut v = vec![data(session).join("applications").join(&name)];
    v.extend(desktop(session).map(|d| d.join(&name)));
    v
}

/// Where desktops look for the player's own programs, types and icons.
pub fn data(session: &Session) -> PathBuf {
    folder("XDG_DATA_HOME").unwrap_or_else(|| session.home.join(".local/share"))
}

fn folder(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute())
}

/// The folder whose files are shown on the desktop, whatever it is called in the player's language.
fn desktop(session: &Session) -> Option<PathBuf> {
    let config = folder("XDG_CONFIG_HOME").unwrap_or_else(|| session.home.join(".config"));
    let dir = std::fs::read_to_string(config.join("user-dirs.dirs"))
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
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\n{icon}Terminal=false\nCategories=Game;\nStartupWMClass={}\n{OURS}\n",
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
    fn the_desktop_folder() {
        let home = Path::new("/home/player");
        let dirs = |v: &str| desktop_in(&format!("# x\nXDG_DESKTOP_DIR=\"{v}\"\nXDG_MUSIC_DIR=\"$HOME/M\"\n"), home);
        assert_eq!(dirs("$HOME/Schreibtisch"), Some("/home/player/Schreibtisch".into()));
        assert_eq!(dirs("$HOME/"), Some(home.into()));
        assert_eq!(dirs("/data/Desktop"), Some("/data/Desktop".into()));
        assert_eq!(dirs("odd"), None);
    }
}
