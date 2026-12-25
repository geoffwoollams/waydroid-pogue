//! The controllers, read for the menu alone: Android's side doesn't have them.

use crate::notify::Files;
use pogue_overlay::overlay::pad;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How often to look for new ones where Linux doesn't tell of them.
const LOOK_EVERY: Duration = Duration::from_secs(2);

// linux/input-event-codes.h
const EV_SYN: u16 = 0;
const SYN_DROPPED: u16 = 3;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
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
}

pub struct Pads {
    /// Where the devices are: /dev/input
    folder: PathBuf,
    /// Tells of new ones, and of the right to read one.
    news: Option<Files>,
    devices: HashMap<PathBuf, Device>,
    /// Those that are none, or not ours to read, by when they came.
    others: HashMap<PathBuf, std::time::SystemTime>,
    next: u32,
    looked: Option<Instant>,
}

/// What a controller did: its number, buttons and stick; or None when it is gone.
pub type Change = (u32, Option<(u32, i32, i32)>);

impl Pads {
    pub fn new(folder: impl Into<PathBuf>) -> Pads {
        Pads { folder: folder.into(), news: None, devices: HashMap::new(), others: HashMap::new(), next: 0, looked: None }
    }

    pub fn fds(&self) -> impl Iterator<Item = RawFd> + '_ {
        self.news.iter().map(|n| n.as_raw_fd()).chain(self.devices.values().map(|d| d.file.as_raw_fd()))
    }

    /// How long until `read` has something to do without being told.
    pub fn wait(&self) -> Option<Duration> {
        match (self.looked, &self.news) {
            (None, _) => Some(Duration::ZERO),
            (Some(_), Some(_)) => None,
            (Some(t), None) => Some((t + LOOK_EVERY).saturating_duration_since(Instant::now())),
        }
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
            self.news = Files::new().filter(|n| n.watch(&self.folder, libc::IN_CREATE | libc::IN_DELETE | libc::IN_ATTRIB | libc::IN_MOVED_TO));
        }
        if self.news.as_ref().is_some_and(|n| n.changed()) || due {
            self.looked = Some(Instant::now());
            self.look(&mut changes);
        }
        self.devices.retain(|_, d| {
            let mut buf = [0u8; 24 * 64];
            loop {
                match d.file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        for e in buf[..n].chunks_exact(24) {
                            let half = |at: usize| u16::from_ne_bytes([e[at], e[at + 1]]);
                            let (kind, code) = (half(16), half(18));
                            if (kind, code) == (EV_SYN, SYN_DROPPED) {
                                // Linux had no room for all of them: as it is now, then.
                                d.state = now(&d.file);
                            }
                            d.state.event(kind, code, i32::from_ne_bytes(e[20..24].try_into().unwrap()));
                            // One by one, so that a short press isn't lost.
                            if kind == EV_SYN {
                                changes.push((d.id, Some((d.state.buttons, d.state.x, d.state.y))));
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => {
                        changes.push((d.id, None));
                        return false;
                    }
                }
            }
            true
        });
        changes
    }

    fn look(&mut self, changes: &mut Vec<Change>) {
        let Ok(dir) = std::fs::read_dir(&self.folder) else { return };
        let mut there = Vec::new();
        for e in dir.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("event")) {
            let path = e.path();
            // (its time changes when the player is given the right to read it)
            let since = std::fs::metadata(&path).ok().map(|m| {
                use std::os::unix::fs::MetadataExt;
                std::time::UNIX_EPOCH + Duration::new(m.ctime().max(0) as u64, m.ctime_nsec() as u32)
            });
            there.push(path.clone());
            let Some(since) = since else { continue };
            if self.devices.contains_key(&path) || self.others.get(&path) == Some(&since) {
                continue;
            }
            match open(&path) {
                Some((file, state)) => {
                    self.next += 1;
                    changes.push((self.next, Some((state.buttons, state.x, state.y))));
                    self.devices.insert(path, Device { file, id: self.next, state });
                }
                None => {
                    self.others.insert(path, since);
                }
            }
        }
        self.others.retain(|p, _| there.contains(p));
    }
}

/// The device, if it is a controller.
fn open(path: &std::path::Path) -> Option<(File, State)> {
    let file = File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(path).ok()?;
    let mut keys = [0u8; 0x300 / 8];
    // EVIOCGBIT(EV_KEY)
    let asked = unsafe { libc::ioctl(file.as_raw_fd(), read_ioctl(0x20 + EV_KEY as libc::c_ulong, keys.len()), keys.as_mut_ptr()) };
    if asked < 0 || !has(&keys, BTN_SOUTH) {
        return None;
    }
    let state = now(&file);
    Some((file, state))
}

fn has(bits: &[u8], code: u16) -> bool {
    bits[code as usize / 8] >> (code % 8) & 1 != 0
}

/// What a controller's buttons and stick are at now.
fn now(file: &File) -> State {
    let mut held = [0u8; 0x300 / 8];
    unsafe { libc::ioctl(file.as_raw_fd(), read_ioctl(0x18, held.len()), held.as_mut_ptr()) }; // EVIOCGKEY
    let mut state = State::default();
    for axis in [ABS_X, ABS_Y] {
        // struct input_absinfo: value, minimum, maximum, fuzz, flat, resolution
        let mut info = [0i32; 6];
        if unsafe { libc::ioctl(file.as_raw_fd(), read_ioctl(0x40 + axis as libc::c_ulong, 24), info.as_mut_ptr()) } >= 0 {
            state.range[axis as usize] = (info[1], info[2]);
            state.event(EV_ABS, axis, info[0]);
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

    #[test]
    fn new_devices_are_told_of() {
        let dir = crate::sys::test_dir("pads");
        let mut pads = Pads::new(&dir);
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
    fn without_being_told_it_looks_now_and_then() {
        let mut pads = Pads::new("/nonexistent");
        pads.read(false);
        assert!(pads.fds().count() == 0 && pads.wait().is_some_and(|w| w > Duration::ZERO && w <= LOOK_EVERY));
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
