//! Which of several Androids has the controllers: the one whose window is in front, or was last. Each Android's title bar
//! process notes in a folder they share whether its window is, and hears of the others' notes there.
//!
//! Where that can't be known (one Android alone, no window yet, a desktop that doesn't tell or calls all of them the one in
//! front) an Android has them.

use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Of an Android's window.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Place {
    front: bool,
    /// When it last came to the front, or 0.
    since: u64,
}

impl Place {
    fn read(text: &str) -> Option<Place> {
        let (front, since) = text.strip_suffix('\n')?.split_once(' ')?;
        Some(Place { front: front == "1", since: since.parse().ok()? })
    }
}

/// Whether the controllers are for the Android with this window (None: it has none).
fn has_them(own: Option<Place>, others: &[Place]) -> bool {
    let Some(own) = own.filter(|o| !o.front) else { return true };
    others.iter().all(|o| !o.front && o.since <= own.since)
}

#[derive(Default)]
struct Own {
    place: Option<Place>,
    /// Locked for as long as this process lives. (Linux also tells the others when it is closed, however that came about.)
    note: Option<File>,
}

pub struct Front {
    folder: PathBuf,
    name: String,
    own: Mutex<Own>,
    ours: AtomicBool,
}

impl Front {
    /// `folder`: the same for all of the player's Androids. `name`: this one's.
    pub fn new(folder: impl Into<PathBuf>, name: impl Into<String>) -> Front {
        let folder = folder.into();
        let _ = std::fs::DirBuilder::new().mode(0o700).create(&folder);
        Front { folder, name: name.into(), own: Mutex::default(), ours: AtomicBool::new(true) }
    }

    /// What tells of a change in who has the controllers, for `look` to be called then: this folder, by these events.
    pub fn news(&self) -> (&Path, u32) {
        (&self.folder, libc::IN_MODIFY | libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_DELETE)
    }

    /// Whether the controllers are this Android's, as of the last `look`.
    pub fn ours(&self) -> bool {
        self.ours.load(Ordering::Relaxed)
    }

    /// Notes whether this Android's window is in front. None: it has no window, or it isn't known yet.
    pub fn say(&self, front: Option<bool>) {
        let mut own = self.own.lock().unwrap();
        if own.place.map(|p| p.front) == front {
            return;
        }
        let since = own.place.map_or(0, |p| p.since);
        own.place = front.map(|front| Place { front, since: if front { now() } else { since } });
        if let Err(e) = self.write(&mut own) {
            crate::container::log::warn(&format!("the other Androids don't hear which is in front: {e}"));
        }
        self.decide(&own);
    }

    fn write(&self, own: &mut Own) -> std::io::Result<()> {
        let text = own.place.map_or(String::new(), |p| format!("{} {:020}\n", p.front as u8, p.since));
        if let Some(note) = &own.note {
            // (always of the same length, or empty)
            return if text.is_empty() { note.set_len(0) } else { note.write_all_at(text.as_bytes(), 0) };
        }
        // Nobody looks at it before it is locked: one that isn't is taken for a dead process's.
        let new = self.folder.join(format!(".{}", self.name));
        let note = File::create(&new)?;
        note.write_all_at(text.as_bytes(), 0)?;
        if unsafe { libc::flock(note.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        std::fs::rename(new, self.folder.join(&self.name))?;
        own.note = Some(note);
        Ok(())
    }

    /// Looks at what the others noted.
    pub fn look(&self) {
        self.decide(&self.own.lock().unwrap());
    }

    fn decide(&self, own: &Own) {
        self.ours.store(has_them(own.place, &self.others()), Ordering::Relaxed);
    }

    fn others(&self) -> Vec<Place> {
        let mut all = Vec::new();
        for e in std::fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let name = e.file_name();
            if name == *self.name || name.to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(mut note) = File::open(e.path()) else { continue };
            if unsafe { libc::flock(note.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
                let _ = std::fs::remove_file(e.path()); // its process has ended
                continue;
            }
            let mut text = String::new();
            if note.read_to_string(&mut text).is_ok() {
                all.extend(Place::read(&text));
            }
        }
        all
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        if self.own.get_mut().is_ok_and(|o| o.note.is_some()) {
            let _ = std::fs::remove_file(self.folder.join(&self.name));
        }
    }
}

/// The same clock for every process.
fn now() -> u64 {
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_has_the_controllers() {
        let place = |front, since| Place { front, since };
        // alone, whatever its window is
        for own in [None, Some(place(true, 5)), Some(place(false, 5)), Some(place(false, 0))] {
            assert!(has_them(own, &[]), "{own:?}");
        }
        // the one in front, and no other that has a window
        assert!(has_them(Some(place(true, 5)), &[place(false, 3)]));
        assert!(!has_them(Some(place(false, 3)), &[place(true, 5)]));
        assert!(has_them(None, &[place(true, 5)]));
        // none of them is in front: the last that was
        assert!(has_them(Some(place(false, 5)), &[place(false, 3), place(false, 0)]));
        assert!(!has_them(Some(place(false, 3)), &[place(false, 5)]));
        assert!(!has_them(Some(place(false, 0)), &[place(false, 5)]));
        // it can't be known: none ever was, or all are
        assert!(has_them(Some(place(false, 0)), &[place(false, 0)]));
        assert!(has_them(Some(place(true, 3)), &[place(true, 5)]) && has_them(Some(place(true, 5)), &[place(true, 3)]));
    }

    #[test]
    fn they_hear_of_each_other() {
        let dir = crate::sys::test_dir("front");
        let (one, two) = (Front::new(dir.join("all"), "1"), Front::new(dir.join("all"), "2"));
        let files = crate::notify::Files::new().unwrap();
        let (folder, kind) = two.news();
        assert!(files.watch(folder, kind));
        let ours = || {
            one.look();
            two.look();
            (one.ours(), two.ours())
        };
        assert_eq!(ours(), (true, true));
        one.say(Some(true));
        assert!(files.changed());
        assert_eq!(ours(), (true, true)); // (the second has no window yet)
        two.say(Some(false));
        assert_eq!(ours(), (true, false));
        // from one to the other, in either order: never both without them
        one.say(Some(false));
        assert_eq!(ours(), (true, false));
        files.changed();
        two.say(Some(true));
        assert!(files.changed());
        assert_eq!(ours(), (false, true));
        one.say(Some(true));
        assert_eq!(ours(), (true, true));
        two.say(Some(false));
        assert_eq!(ours(), (true, false));
        // the same again is no news
        files.changed();
        one.say(Some(true));
        assert!(!files.changed());
        // both behind something else, then the one's window goes
        one.say(Some(false));
        assert_eq!(ours(), (true, false));
        one.say(None);
        assert_eq!(ours(), (true, true));
        one.say(Some(true));
        assert_eq!(ours(), (true, false));
        // it ends
        files.changed();
        drop(one);
        assert!(files.changed());
        two.look();
        assert!(two.ours());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_dead_ones_note_is_nothing() {
        let dir = crate::sys::test_dir("front-dead");
        let own = Front::new(&dir, "1");
        own.say(Some(false));
        // (its lock went with its process, its note didn't)
        std::fs::write(dir.join("7"), "1 00000000000000000009\n").unwrap();
        own.look();
        assert!(own.ours() && !dir.join("7").exists());
        // without the folder it is as if alone
        let nowhere = Front::new("/nonexistent/front", "1");
        nowhere.say(Some(false));
        assert!(nowhere.ours());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
