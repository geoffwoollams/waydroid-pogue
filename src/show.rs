//! How a game is shown. By itself, this program shows it in a window and has no menu; Pogue's players get theirs as Pogue has it
//! for all its games: full screen, with the menu.

use crate::paths::Paths;
use std::path::Path;

pub const OPTIONS: [&str; 3] = ["--windowed", "--fullscreen", "--menu"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Show {
    pub windowed: bool,
    pub menu: bool,
}

/// What the options of a command say, and nothing where they don't.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Asked {
    windowed: Option<bool>,
    menu: bool,
}

impl Asked {
    /// The last of them counts.
    pub fn of(args: &[String]) -> Asked {
        let windowed = args.iter().rev().find_map(|a| match a.as_str() {
            "--windowed" => Some(true),
            "--fullscreen" => Some(false),
            _ => None,
        });
        Asked { windowed, menu: args.iter().any(|a| a == "--menu") }
    }

    fn over(self, usual: Show) -> Show {
        Show { windowed: self.windowed.unwrap_or(usual.windowed), menu: self.menu || usual.menu }
    }

    /// With what is usual here filled in.
    pub fn complete(self) -> Show {
        let vars: Vec<_> = std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).collect();
        self.over(usual(&vars, &std::env::current_exe().unwrap_or_default()))
    }

    /// For a game started in an Android that runs already: its window is made by the title bar's process, which reads this.
    pub fn note(self, paths: &Paths) {
        let words = [self.windowed.map(|w| if w { "windowed" } else { "fullscreen" }), self.menu.then_some("menu")];
        let _ = std::fs::write(paths.shown(), words.into_iter().flatten().collect::<Vec<_>>().join(" "));
    }

    fn noted(text: &str) -> Asked {
        let has = |word| text.split_whitespace().any(|w| w == word);
        Asked { windowed: if has("windowed") { Some(true) } else { has("fullscreen").then_some(false) }, menu: has("menu") }
    }
}

impl Show {
    /// As Android was started, or as the last game was asked for since.
    pub fn now(self, paths: &Paths) -> Show {
        Asked::noted(&std::fs::read_to_string(paths.shown()).unwrap_or_default()).over(self)
    }

    pub fn to_arg(self) -> &'static str {
        match (self.windowed, self.menu) {
            (true, false) => "windowed",
            (true, true) => "windowed-menu",
            (false, false) => "fullscreen",
            (false, true) => "fullscreen-menu",
        }
    }

    pub fn from_arg(arg: &str) -> Show {
        Show { windowed: arg.starts_with("windowed"), menu: arg.ends_with("-menu") }
    }
}

fn usual(vars: &[(String, String)], program: &Path) -> Show {
    let pogue = by_pogue(vars, program);
    let menu = vars.iter().any(|(k, v)| k == "POGUE_OVERLAY" && !v.is_empty() && v != "0");
    Show { windowed: !pogue, menu: pogue || menu }
}

/// Whether Pogue started this. Its versions up to 0.9.1 say nothing of it to Android games' runner, but have always kept that
/// in a folder of their own: .../pogue/android/runtime. Later ones may say it with the menu's settings.
fn by_pogue(vars: &[(String, String)], program: &Path) -> bool {
    is_pogues(program) || vars.iter().any(|(k, v)| k.starts_with("POGUE_OVERLAY_") && !v.is_empty())
}

/// Whether this is the copy Pogue keeps for itself.
pub fn is_pogues(program: &Path) -> bool {
    program.parent().is_some_and(|d| d.ends_with("android/runtime"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: &str = "/home/player/.local/lib/waydroid-pogue/waydroid-pogue";
    const POGUES: &str = "/home/player/.local/share/pogue/android/runtime/waydroid-pogue";

    fn show(vars: &[(&str, &str)], program: &str, args: &[&str]) -> (bool, bool) {
        let vars: Vec<_> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let args: Vec<_> = args.iter().map(|a| a.to_string()).collect();
        let s = Asked::of(&args).over(usual(&vars, Path::new(program)));
        assert_eq!(Show::from_arg(s.to_arg()), s);
        (s.windowed, s.menu)
    }

    #[test]
    fn by_itself_in_a_window_without_a_menu() {
        assert_eq!(show(&[], OWN, &["launch", "a.b"]), (true, false));
        assert_eq!(show(&[("WAYDROID_POGUE_HOME", "/data")], OWN, &["--windowed"]), (true, false));
        assert_eq!(show(&[], OWN, &["--fullscreen"]), (false, false));
        assert_eq!(show(&[], OWN, &["--menu"]), (true, true));
        assert_eq!(show(&[], OWN, &["--menu", "--fullscreen", "--no-network"]), (false, true));
        assert_eq!(show(&[], OWN, &["--windowed", "--fullscreen"]), (false, false));
        assert_eq!(show(&[("POGUE_OVERLAY", "0")], OWN, &[]), (true, false));
        assert_eq!(show(&[("POGUE_OVERLAY", "1")], OWN, &[]), (true, true));
    }

    #[test]
    fn with_pogue_full_screen_with_the_menu() {
        // 0.9.0 and 0.9.1: `launch PACKAGE [--no-network] [--windowed]`, and only the folder in the environment
        let old = [("WAYDROID_POGUE_HOME", "/home/player/.local/share/waydroid-pogue")];
        assert_eq!(show(&old, POGUES, &["launch", "a.b"]), (false, true));
        assert_eq!(show(&old, POGUES, &["launch", "a.b", "--no-network", "--windowed"]), (true, true));
        assert_eq!(show(&[], "/games/data/android/runtime/waydroid-pogue", &[]), (false, true));
        assert_eq!(show(&[("POGUE_OVERLAY_LANGUAGE", "de")], OWN, &[]), (false, true));
        assert_eq!(show(&[("POGUE_OVERLAY_LANGUAGE", "")], OWN, &[]), (true, false));
        assert_eq!(show(&[], "/home/player/pogue/waydroid-pogue", &[]), (true, false));
    }

    #[test]
    fn a_game_in_an_android_that_runs() {
        let dir = crate::sys::test_dir("show");
        let paths = Paths { root: dir.clone(), run: dir.clone(), system: None };
        let started = Show { windowed: true, menu: false };
        assert_eq!(started.now(&paths), started);
        Asked::of(&["--fullscreen".into(), "--menu".into()]).note(&paths);
        assert_eq!(started.now(&paths), Show { windowed: false, menu: true });
        Asked::default().note(&paths);
        assert_eq!(started.now(&paths), started);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
