//! Which controllers are this Android's. pogue-controllers has the rule, which all of Pogue's programs keep to: those that a start
//! was given (`launch --controller`) are its own, whatever window is in front, and all others are for the window used last.

use crate::paths::Paths;
use crate::sys;
use anyhow::{Context, Result};
use pogue_controllers::Controllers;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Noted by `launch` for the title bar's process.
#[derive(Serialize, Deserialize, PartialEq, Clone, Debug)]
struct Given {
    /// Whose note it is: the launch's process, and when that began.
    by: (i32, u64),
    ids: Vec<String>,
}

impl Given {
    fn read(note: &Path) -> Option<Given> {
        serde_json::from_slice(&std::fs::read(note).ok()?).ok()
    }
}

fn this_process() -> (i32, u64) {
    let pid = std::process::id() as i32;
    (pid, sys::start_time(pid).unwrap_or(0))
}

/// What `--controller` names in a command, each time it is there. None: no controller was asked for.
pub fn asked(args: &[String]) -> Result<Option<Vec<String>>> {
    let mut ids = Vec::new();
    for (i, _) in args.iter().enumerate().filter(|(_, a)| *a == "--controller") {
        let id = args.get(i + 1).filter(|id| !id.is_empty() && !id.starts_with("--"));
        ids.push(id.context("--controller takes an id: `controllers` lists them")?.clone());
    }
    Ok(Some(ids).filter(|i| !i.is_empty()))
}

/// The command without that.
pub fn others(args: &[String]) -> impl Iterator<Item = &str> {
    let named = |i: usize| i > 0 && args[i - 1] == "--controller";
    args.iter().enumerate().filter(move |(i, a)| *a != "--controller" && !named(*i)).map(|(_, a)| a.as_str())
}

/// Android's controllers are these from now on, also while it runs. None: whichever are for it.
pub fn note(paths: &Paths, ids: Option<&[String]>) -> Result<()> {
    let note = paths.controllers();
    let Some(ids) = ids else {
        let _ = std::fs::remove_file(note);
        return Ok(());
    };
    crate::paths::ensure_dir(&paths.run)?;
    let new = note.with_extension("new");
    std::fs::write(&new, serde_json::to_vec(&Given { by: this_process(), ids: ids.to_vec() })?)?;
    std::fs::rename(new, note).context("noting whose the controllers are")
}

/// The game that this process started has ended: its controllers are free, unless a later launch has noted others.
pub fn free(paths: &Paths) {
    if Given::read(&paths.controllers()).is_some_and(|g| g.by == this_process()) {
        let _ = std::fs::remove_file(paths.controllers());
    }
}

/// `controllers`: those that are plugged in, as the console runners have it.
pub fn list() -> serde_json::Value {
    let there: Vec<PathBuf> = crate::pads::all(Path::new("/dev/input"));
    let c = Controllers::alone();
    c.plugged(&there);
    let mut all: Vec<(String, String)> = there.iter().filter_map(|p| Some((c.id(p)?, crate::pads::name(p)))).collect();
    all.sort();
    all.into_iter().map(|(id, name)| serde_json::json!({ "id": id, "name": name })).collect()
}

/// This Android among all of Pogue's programs.
pub struct Whose {
    all: Controllers,
    shared: PathBuf,
    note: PathBuf,
    given: Mutex<Option<Given>>,
}

impl Whose {
    /// `runtime`: the player's folder for what runs. `note`: what `launch` writes to.
    pub fn new(runtime: &Path, note: PathBuf) -> Whose {
        let all = Controllers::new(Some(runtime));
        // (each Android is one by itself, whichever start of a game it came with)
        all.start(None);
        let whose = Whose { all, shared: runtime.join("pogue-controllers"), note, given: Mutex::default() };
        whose.look();
        whose
    }

    /// What tells of a change in whose they are, for `look` to be called then: these folders, by these events.
    pub fn news(&self) -> [(&Path, u32); 2] {
        let noted = libc::IN_MOVED_TO | libc::IN_DELETE;
        [(&self.shared, noted | libc::IN_MODIFY | libc::IN_CLOSE_WRITE), (self.note.parent().unwrap_or(Path::new("/")), noted)]
    }

    /// How long until it may have changed without that, as of the last `mine`.
    pub fn wait(&self) -> Option<Duration> {
        self.all.wait()
    }

    /// Whether this Android's window is in front. None: it has no window, or it isn't known yet.
    pub fn say(&self, front: Option<bool>) {
        self.all.window(front);
    }

    /// Hears the news.
    pub fn look(&self) {
        let now = Given::read(&self.note);
        let mut given = self.given.lock().unwrap();
        if *given != now {
            self.all.give(now.as_ref().map(|g| &g.ids[..]));
            *given = now;
        }
        drop(given);
        self.all.changed();
    }

    /// Those that are plugged in.
    pub fn plugged(&self, devices: &[PathBuf]) {
        self.all.plugged(devices);
    }

    /// Whether the controller is this Android's.
    pub fn mine(&self, device: &Path) -> bool {
        self.all.mine(device)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(all: &[&str]) -> Vec<String> {
        all.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn what_a_launch_asks_for() {
        assert_eq!(asked(&words(&["launch", "a.b", "--menu"])).unwrap(), None);
        let two = ["launch", "a.b", "--controller", "0300#2", "--menu", "--controller", "0500"];
        assert_eq!(asked(&words(&two)).unwrap(), Some(words(&["0300#2", "0500"])));
        assert_eq!(others(&words(&two)).collect::<Vec<_>>(), ["launch", "a.b", "--menu"]);
        assert!(asked(&words(&["launch", "a.b", "--controller"])).is_err());
        assert!(asked(&words(&["launch", "a.b", "--controller", "--menu"])).is_err());
    }

    #[test]
    fn who_has_the_controllers() {
        let dir = sys::test_dir("whose");
        let (one, two) = (Whose::new(&dir, dir.join("one/controllers")), Whose::new(&dir, dir.join("two/controllers")));
        let files = crate::notify::Files::new().unwrap();
        for (folder, kind) in two.news() {
            files.watch(folder, kind);
        }
        let device = Path::new("/dev/input/event99999");
        let mine = || {
            one.look();
            two.look();
            (one.mine(device), two.mine(device))
        };
        assert_eq!(mine(), (true, true));
        one.say(Some(true));
        assert!(files.changed());
        assert_eq!(mine(), (true, true)); // (the second has no window yet)
        two.say(Some(false));
        assert_eq!(mine(), (true, false));
        // from one to the other, in either order: never both without them
        one.say(Some(false));
        assert_eq!(mine(), (true, false));
        files.changed();
        two.say(Some(true));
        assert!(files.changed());
        assert_eq!(mine(), (false, true));
        two.say(Some(false));
        assert_eq!(mine(), (false, true));
        // the same again is no news
        files.changed();
        two.say(Some(false));
        assert!(!files.changed());
        // one is given some, and has no others; the other's are still all that nobody was given
        std::fs::create_dir(dir.join("one")).unwrap();
        std::fs::write(dir.join("one/controllers"), r#"{"by":[1,2],"ids":["03000000091200000100000001000000"]}"#).unwrap();
        one.say(Some(true));
        assert_eq!(mine(), (false, true));
        std::fs::remove_file(dir.join("one/controllers")).unwrap();
        assert_eq!(mine(), (true, false));
        // it ends
        files.changed();
        drop(one);
        assert!(files.changed());
        two.look();
        assert!(two.mine(device));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
