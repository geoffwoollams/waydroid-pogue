//! The controllers. Android reads them itself, by the links to them made here; the menu's part is read here. While the
//! menu is open, it alone has them. With several Androids open, only one has them (front.rs).

use crate::container::log;
use crate::front::Front;
use crate::notify::Files;
use pogue_overlay::overlay::pad;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// How often to look for new ones where Linux doesn't tell of them.
const LOOK_EVERY: Duration = Duration::from_secs(2);

// linux/input-event-codes.h
const EV_SYN: u16 = 0;
const SYN_DROPPED: u16 = 3;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const KEY_A: u16 = 30;
const BTN_SOUTH: u16 = 0x130;
const KEYS: [(u16, u32); 9] = [
    (BTN_SOUTH, pad::A),
    (0x131, pad::B),
    (0x13a, pad::BACK),
    (0x13b, pad::START),
    (0x220, pad::UP),
    (0x221, pad::DOWN),
    (0x222, pad::LEFT),
    (0x223, pad::RIGHT),
    (0x13c, 1 << 5), // the maker's button
];
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;

const fn read_ioctl(number: libc::c_ulong, size: usize) -> libc::c_ulong {
    2 << 30 | (size as libc::c_ulong) << 16 | (b'E' as libc::c_ulong) << 8 | number
}

/// _IOW('E', 0x90, int)
const EVIOCGRAB: libc::c_ulong = 0x4004_4590;

#[derive(Default)]
struct State {
    buttons: u32,
    x: i32,
    y: i32,
    /// Lowest and highest of each direction of the stick.
    range: [(i32, i32); 2],
}

impl State {
    fn event(&mut self, kind: u16, code: u16, value: i32) {
        let stick = |(low, high): (i32, i32)| {
            let whole = (high as i64 - low as i64).max(1);
            (((value as i64 - low as i64) * 65535 / whole) - 32768).clamp(-32768, 32767) as i32
        };
        match (kind, code) {
            (EV_KEY, _) => {
                if let Some((_, bit)) = KEYS.iter().find(|k| k.0 == code) {
                    self.buttons = if value != 0 { self.buttons | bit } else { self.buttons & !bit };
                }
            }
            (EV_ABS, ABS_X) => self.x = stick(self.range[0]),
            (EV_ABS, ABS_Y) => self.y = stick(self.range[1]),
            (EV_ABS, ABS_HAT0X | ABS_HAT0Y) => {
                let (less, more) = if code == ABS_HAT0X { (pad::LEFT, pad::RIGHT) } else { (pad::UP, pad::DOWN) };
                self.buttons &= !(less | more);
                self.buttons |= if value < 0 { less } else if value > 0 { more } else { 0 };
            }
            _ => {}
        }
    }
}

struct Device {
    file: File,
    id: u32,
    state: State,
    /// Whether Android is kept from it.
    held: bool,
}

impl Device {
    fn change(&self) -> Change {
        (self.id, Some((self.state.buttons, self.state.x, self.state.y)))
    }

    /// Whether Linux had room for all that happened: if not, what is left of it is no use.
    fn events(&mut self, bytes: &[u8], changes: &mut Vec<Change>) -> bool {
        for e in bytes.chunks_exact(24) {
            let half = |at: usize| u16::from_ne_bytes([e[at], e[at + 1]]);
            let (kind, code) = (half(16), half(18));
            if (kind, code) == (EV_SYN, SYN_DROPPED) {
                return false;
            }
            self.state.event(kind, code, i32::from_ne_bytes(e[20..24].try_into().unwrap()));
            // One by one, so that a short press isn't lost.
            if kind == EV_SYN {
                changes.push(self.change());
            }
        }
        true
    }
}

pub struct Pads {
    /// Where the devices are: /dev/input
    folder: PathBuf,
    front: Arc<Front>,
    /// Tells of new ones, and of the right to read one.
    news: Option<Files>,
    devices: HashMap<PathBuf, Device>,
    /// Those that are none, or not ours to read, by when they came.
    others: HashMap<PathBuf, SystemTime>,
    next: u32,
    looked: Option<Instant>,
}

/// What a controller did: its number, buttons and stick; or None when it is gone.
pub type Change = (u32, Option<(u32, i32, i32)>);

impl Pads {
    pub fn new(folder: impl Into<PathBuf>, front: Arc<Front>) -> Pads {
        Pads { folder: folder.into(), front, news: None, devices: HashMap::new(), others: HashMap::new(), next: 0, looked: None }
    }

    pub fn fds(&self) -> impl Iterator<Item = RawFd> + '_ {
        self.news.iter().map(|n| n.as_raw_fd()).chain(self.devices.values().map(|d| d.file.as_raw_fd()))
    }

    /// Keeps them from Android, or no longer. Each is taken once nothing on it is held, or Android would never hear of its
    /// being let go. Another Android that is in front isn't kept from them. Returns whether all are as asked.
    pub fn keep(&mut self, on: bool) -> bool {
        let ours = self.front.ours();
        let on = on && ours;
        for (path, d) in self.devices.iter_mut().filter(|(_, d)| d.held != on) {
            // (looked at through another file: Linux drops what a file has yet to tell of the buttons when it is asked)
            if (!on || File::open(path).is_ok_and(|f| at_rest(&f))) && unsafe { libc::ioctl(d.file.as_raw_fd(), EVIOCGRAB, on as libc::c_int) } == 0 {
                d.held = on;
            }
        }
        !ours || self.devices.values().all(|d| d.held == on)
    }

    /// How long until `read` has something to do without being told.
    pub fn wait(&self) -> Option<Duration> {
        match (self.looked, &self.news) {
            (None, _) => Some(Duration::ZERO),
            (Some(_), Some(_)) => None,
            (Some(t), None) => Some((t + LOOK_EVERY).saturating_duration_since(Instant::now())),
        }
    }

    /// The number of each.
    pub fn ids(&self) -> Vec<u32> {
        self.devices.values().map(|d| d.id).collect()
    }

    /// Reads what they did since, and looks for new ones. `told`: whether any of `fds` has something.
    pub fn read(&mut self, told: bool) -> Vec<Change> {
        let mut changes = Vec::new();
        let due = self.wait() == Some(Duration::ZERO);
        if !told && !due {
            return changes;
        }
        if self.looked.is_none() {
            // (before looking, so that none is missed in between)
            self.news = watch(&self.folder, Some(&self.front));
        }
        if self.news.as_ref().is_some_and(|n| n.changed()) || due {
            self.looked = Some(Instant::now());
            self.front.look();
            self.look(&mut changes);
        }
        let before = self.devices.len();
        self.devices.retain(|_, d| {
            let mut buf = [0u8; 24 * 64];
            let mut lost = false;
            loop {
                match d.file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => lost = lost || !d.events(&buf[..n], &mut changes),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => {
                        changes.push((d.id, None));
                        return false;
                    }
                }
            }
            if lost {
                // (the rest of them is older than this)
                d.state = now(&d.file);
                changes.push(d.change());
            }
            true
        });
        if self.devices.len() < before {
            // Another may have its name already, and have been told of before this one was gone.
            self.look(&mut changes);
        }
        changes
    }

    fn look(&mut self, changes: &mut Vec<Change>) {
        let mut there = Vec::new();
        for (path, since) in events(&self.folder) {
            there.push(path.clone());
            let Some(since) = since else { continue };
            if self.devices.contains_key(&path) || self.others.get(&path) == Some(&since) {
                continue;
            }
            match open(&path) {
                Some((file, state)) => {
                    self.next += 1;
                    changes.push((self.next, Some((state.buttons, state.x, state.y))));
                    self.devices.insert(path, Device { file, id: self.next, state, held: false });
                }
                None => {
                    self.others.insert(path, since);
                }
            }
        }
        self.others.retain(|p, _| there.contains(p));
    }
}

/// The controllers as Android gets them: links in its folder of devices, which it watches. While they are another Android's
/// there are none: it lets go of all that is held then, as when a controller is unplugged.
pub struct Shared {
    folder: PathBuf,
    front: Option<Arc<Front>>,
    /// Android's folder of devices, and what `folder` is called there.
    android: PathBuf,
    there: PathBuf,
    news: Option<Files>,
    /// By when they came.
    links: HashMap<PathBuf, SystemTime>,
    looked: Option<Instant>,
}

/// Whether Android has its folder of devices, for `Shared` to write to. (Until it has a root of its own, the
/// computer's is there: that has no /dev/pads.)
pub fn ready(container: i32) -> bool {
    let dev = PathBuf::from(format!("/proc/{container}/root/dev"));
    let Ok(input) = std::ffi::CString::new(dev.join("input").into_os_string().into_encoded_bytes()) else { return false };
    dev.join("pads/input").is_dir() && unsafe { libc::access(input.as_ptr(), libc::W_OK | libc::X_OK) } == 0
}

impl Shared {
    /// `container`: Android's first process. `front`: None when it has no windows.
    pub fn new(folder: impl Into<PathBuf>, container: i32, front: Option<Arc<Front>>) -> Shared {
        Shared::between(folder.into(), front, format!("/proc/{container}/root/dev/input").into(), "/dev/pads/input".into())
    }

    fn between(folder: PathBuf, front: Option<Arc<Front>>, android: PathBuf, there: PathBuf) -> Shared {
        let news = watch(&folder, front.as_deref());
        Shared { folder, front, android, there, news, links: HashMap::new(), looked: None }
    }

    /// What tells of a new one, and of whose they are.
    pub fn fd(&self) -> Option<RawFd> {
        self.news.as_ref().map(|n| n.as_raw_fd())
    }

    /// How long until `look` has something to do without being told.
    pub fn wait(&self) -> Option<Duration> {
        self.looked.filter(|_| self.news.is_none()).map(|t| (t + LOOK_EVERY).saturating_duration_since(Instant::now()))
    }

    pub fn look(&mut self, told: bool) {
        let news = told && self.news.as_ref().is_some_and(|n| n.changed());
        if !news && self.looked.is_some() && self.wait() != Some(Duration::ZERO) {
            return;
        }
        self.looked = Some(Instant::now());
        let ours = self.front.as_ref().is_none_or(|f| {
            f.look();
            f.ours()
        });
        let there = if ours { events(&self.folder) } else { vec![] };
        let there: HashMap<PathBuf, SystemTime> = there.into_iter().filter_map(|(path, since)| Some((path, since?))).collect();
        // (or another came under its name: Android notices when the link is a new one)
        let gone: Vec<PathBuf> = self.links.iter().filter(|(p, since)| there.get(*p) != Some(*since)).map(|(p, _)| p.clone()).collect();
        for path in gone {
            self.links.remove(&path);
            let _ = std::fs::remove_file(self.link(&path));
        }
        for (path, since) in there {
            if self.links.contains_key(&path) || open(&path).is_none() {
                continue;
            }
            match std::os::unix::fs::symlink(self.there.join(path.file_name().unwrap_or_default()), self.link(&path)) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => log::warn(&format!("games don't get a controller: {e}")),
                _ => drop(self.links.insert(path, since)),
            }
        }
    }

    fn link(&self, device: &Path) -> PathBuf {
        self.android.join(device.file_name().unwrap_or_default())
    }
}

fn watch(folder: &Path, front: Option<&Front>) -> Option<Files> {
    let news = Files::new().filter(|n| n.watch(folder, libc::IN_CREATE | libc::IN_DELETE | libc::IN_ATTRIB | libc::IN_MOVED_TO))?;
    if let Some((folder, kind)) = front.map(|f| f.news()) {
        news.watch(folder, kind);
    }
    Some(news)
}

/// The devices in this folder, and since when each is as it is: that changes when the player is given the right to read it.
fn events(folder: &Path) -> Vec<(PathBuf, Option<SystemTime>)> {
    use std::os::unix::fs::MetadataExt;
    let since = |m: std::fs::Metadata| std::time::UNIX_EPOCH + Duration::new(m.ctime().max(0) as u64, m.ctime_nsec() as u32);
    let events = std::fs::read_dir(folder).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("event"));
    events.map(|e| (e.path(), std::fs::metadata(e.path()).ok().map(since))).collect()
}

/// The device, if it is a controller.
fn open(path: &Path) -> Option<(File, State)> {
    let file = File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(path).ok()?;
    let mut keys = [0u8; 0x300 / 8];
    // EVIOCGBIT(EV_KEY)
    let asked = unsafe { libc::ioctl(file.as_raw_fd(), read_ioctl(0x20 + EV_KEY as libc::c_ulong, keys.len()), keys.as_mut_ptr()) };
    // (a made-up keyboard can have every key there is, but its letters give it away)
    if asked < 0 || !has(&keys, BTN_SOUTH) || has(&keys, KEY_A) {
        return None;
    }
    let state = now(&file);
    Some((file, state))
}

/// Whether nothing on it is held: no button, stick or trigger.
fn at_rest(file: &File) -> bool {
    let mut held = [0u8; 0x300 / 8];
    let asked = unsafe { libc::ioctl(file.as_raw_fd(), read_ioctl(0x18, held.len()), held.as_mut_ptr()) }; // EVIOCGKEY
    asked >= 0 && held.iter().all(|b| *b == 0) && (0..=ABS_HAT0Y).all(|axis| absolute(file, axis).is_none_or(|(at, low, high)| rests(at, low, high)))
}

/// Whether an axis is about in its middle, or, of one that has nothing below zero, at its low end, as a trigger.
fn rests(at: i32, low: i32, high: i32) -> bool {
    let (at, whole) = (at as i64 - low as i64, (high as i64 - low as i64).max(1));
    (at * 2 - whole).abs() * 4 <= whole || low >= 0 && at * 8 <= whole
}

/// Where this axis is, its lowest and its highest, if there is one.
fn absolute(file: &File, axis: u16) -> Option<(i32, i32, i32)> {
    // struct input_absinfo: value, minimum, maximum, fuzz, flat, resolution
    let mut info = [0i32; 6];
    let asked = unsafe { libc::ioctl(file.as_raw_fd(), read_ioctl(0x40 + axis as libc::c_ulong, 24), info.as_mut_ptr()) };
    (asked >= 0 && info[2] > info[1]).then_some((info[0], info[1], info[2]))
}

fn has(bits: &[u8], code: u16) -> bool {
    bits[code as usize / 8] >> (code % 8) & 1 != 0
}

/// What a controller's buttons and stick are at now.
fn now(file: &File) -> State {
    let mut held = [0u8; 0x300 / 8];
    unsafe { libc::ioctl(file.as_raw_fd(), read_ioctl(0x18, held.len()), held.as_mut_ptr()) }; // EVIOCGKEY
    let mut state = State::default();
    for axis in [ABS_X, ABS_Y, ABS_HAT0X, ABS_HAT0Y] {
        if let Some((at, low, high)) = absolute(file, axis) {
            if let Some(range) = state.range.get_mut(axis as usize) {
                *range = (low, high);
            }
            state.event(EV_ABS, axis, at);
        }
    }
    for (code, _) in KEYS {
        if has(&held, code) {
            state.event(EV_KEY, code, 1);
        }
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alone() -> Arc<Front> {
        Arc::new(Front::new("/nonexistent/front", "1"))
    }

    #[test]
    fn new_devices_are_told_of() {
        let dir = crate::sys::test_dir("pads");
        let mut pads = Pads::new(&dir, alone());
        assert_eq!(pads.wait(), Some(Duration::ZERO));
        assert!(pads.read(false).is_empty());
        assert_eq!((pads.wait(), pads.fds().count()), (None, 1));
        let told = |pads: &Pads| {
            let mut on: Vec<_> = pads.fds().map(crate::bar::poll_in).collect();
            unsafe { libc::poll(on.as_mut_ptr(), on.len() as _, 0) > 0 }
        };
        assert!(!told(&pads));
        // (a plain file, so not a controller: remembered, and not opened again)
        std::fs::write(dir.join("event7"), "").unwrap();
        assert!(told(&pads));
        assert!(pads.read(true).is_empty());
        assert!(!told(&pads) && pads.others.len() == 1);
        std::fs::remove_file(dir.join("event7")).unwrap();
        assert!(told(&pads));
        pads.read(true);
        assert!(!told(&pads) && pads.others.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn after_events_were_lost_the_rest_is_not_used() {
        let event = |kind: u16, code: u16, value: i32| [&[0; 16][..], &kind.to_ne_bytes(), &code.to_ne_bytes(), &value.to_ne_bytes()].concat();
        let press = [event(EV_KEY, BTN_SOUTH, 1), event(EV_SYN, 0, 0)].concat();
        let mut d = Device { file: File::open("/dev/null").unwrap(), id: 3, state: State::default(), held: false };
        let mut changes = vec![];
        assert!(d.events(&press, &mut changes));
        assert_eq!(changes, [(3, Some((pad::A, 0, 0)))]);
        let release = event(EV_KEY, BTN_SOUTH, 0);
        assert!(!d.events(&[release, event(EV_SYN, SYN_DROPPED, 0), press].concat(), &mut changes));
        assert_eq!((changes.len(), d.state.buttons), (1, 0));
    }

    #[test]
    fn a_new_one_under_the_name_of_one_that_went_is_found() {
        let dir = crate::sys::test_dir("again");
        std::fs::write(dir.join("event7"), "").unwrap();
        let mut pads = Pads::new(&dir, alone());
        pads.read(false);
        // One that can no longer be read (a folder can't), and nothing more to be told of.
        pads.others.clear();
        pads.devices.insert(dir.join("event7"), Device { file: File::open(&dir).unwrap(), id: 1, state: State::default(), held: false });
        assert_eq!(pads.read(true), [(1, None)]);
        assert!(pads.devices.is_empty() && pads.others.len() == 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn without_being_told_it_looks_now_and_then() {
        let mut pads = Pads::new("/nonexistent", alone());
        pads.read(false);
        assert!(pads.fds().count() == 0 && pads.wait().is_some_and(|w| w > Duration::ZERO && w <= LOOK_EVERY));
    }

    #[test]
    fn android_has_links_to_controllers_alone() {
        let (dir, android) = (crate::sys::test_dir("shared"), crate::sys::test_dir("android"));
        std::fs::write(dir.join("event7"), "").unwrap();
        let mut shared = Shared::between(dir.clone(), None, android.clone(), "/dev/pads/input".into());
        shared.look(false);
        assert!(shared.links.is_empty() && shared.wait().is_none() && std::fs::read_dir(&android).unwrap().count() == 0);
        // one that went
        shared.links.insert(dir.join("event8"), SystemTime::now());
        std::fs::write(android.join("event8"), "").unwrap();
        std::fs::remove_file(dir.join("event7")).unwrap();
        shared.look(true);
        assert!(shared.links.is_empty() && !android.join("event8").exists());
        for d in [dir, android] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn an_android_behind_another_has_none() {
        let (dir, android, all) = (crate::sys::test_dir("behind"), crate::sys::test_dir("behind-android"), crate::sys::test_dir("behind-all"));
        std::fs::write(dir.join("event7"), "").unwrap();
        let (own, other) = (Arc::new(Front::new(&all, "1")), Front::new(&all, "2"));
        let mut shared = Shared::between(dir.clone(), Some(own.clone()), android.clone(), "/dev/pads/input".into());
        shared.look(false);
        // (a plain file isn't taken for a controller: one that was)
        let since = events(&dir)[0].1.unwrap();
        let linked = |shared: &mut Shared| {
            shared.links.insert(dir.join("event7"), since);
            std::fs::write(android.join("event7"), "").unwrap();
        };
        linked(&mut shared);
        let told = |shared: &Shared| unsafe { libc::poll(&mut crate::bar::poll_in(shared.fd().unwrap()), 1, 0) > 0 };
        own.say(Some(true));
        assert!(told(&shared));
        shared.look(true);
        assert!(android.join("event7").exists() && !told(&shared));
        // its window goes to the back, and only then the other's comes to the front
        own.say(Some(false));
        shared.look(true);
        assert!(android.join("event7").exists());
        other.say(Some(true));
        assert!(told(&shared));
        shared.look(true);
        assert!(!android.join("event7").exists() && shared.links.is_empty());
        // the other ends without a word
        drop(other);
        assert!(told(&shared));
        shared.look(true);
        assert!(own.ours());
        for d in [dir, android, all] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn sticks_and_triggers_at_rest() {
        assert!(rests(1200, -32768, 32767) && rests(0, -1, 1) && rests(130, 0, 255) && rests(0, 0, 1023));
        assert!(!rests(-32768, -32768, 32767) && !rests(20000, -32768, 32767) && !rests(1, -1, 1) && !rests(255, 0, 255));
    }

    #[test]
    fn buttons_and_sticks() {
        let mut s = State { range: [(0, 255), (-32768, 32767)], ..State::default() };
        s.event(EV_KEY, 0x13a, 1);
        s.event(EV_KEY, 0x131, 1);
        assert_eq!(s.buttons, pad::CHORD);
        s.event(EV_KEY, 0x131, 0);
        s.event(EV_ABS, ABS_HAT0Y, -1);
        assert_eq!(s.buttons, pad::BACK | pad::UP);
        s.event(EV_ABS, ABS_HAT0Y, 0);
        assert_eq!(s.buttons, pad::BACK);
        s.event(EV_ABS, ABS_X, 255);
        s.event(EV_ABS, ABS_Y, -32768);
        assert_eq!((s.x, s.y), (32767, -32768));
        s.event(EV_ABS, ABS_X, 128);
        assert!(s.x.abs() < 300);
        assert_eq!(read_ioctl(0x18, 96), 0x8060_4518);
    }
}
