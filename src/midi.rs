//! MIDI keyboards, as Android's MIDI service offers them to games. Its side of this is a program of ours
//! (agent/midi), which runs while there are any. It is told of them through a socket and gets one's files when a game
//! opens it: only then, since whoever has a keyboard open keeps all others from it.

use crate::android::Android;
use crate::bar::poll_in;
use crate::container::{beside, log};
use crate::notify::Files;
use crate::paths::Paths;
use crate::{pads, sys};
use anyhow::Result;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Android's side, a folder beside this program: its root/ is laid over the system image.
pub const FOLDER: &str = "midi";

/// How long until Android's side is started again, if it isn't there.
const AGAIN: Duration = Duration::from_secs(20);
const SOON: Duration = Duration::from_millis(500);

/// Gives them to this Android (its first process) from a thread, until this program ends.
pub fn start(container: i32, paths: Paths) {
    if beside(FOLDER).is_none() {
        return;
    }
    std::thread::spawn(move || {
        if let Err(e) = (Keyboards { container, paths, all: vec![], next: 0 }).run() {
            log::warn(&format!("games get no MIDI keyboards: {e:#}"));
        }
    });
}

#[derive(Debug, Clone, PartialEq)]
struct Keyboard {
    device: PathBuf,
    /// Another that comes under the same name has another.
    inode: u64,
    name: String,
    /// What it plays, and what it is played.
    inputs: usize,
    outputs: usize,
}

struct Keyboards {
    container: i32,
    paths: Paths,
    /// By the number Android's side knows each by.
    all: Vec<(u32, Keyboard)>,
    next: u32,
}

impl Keyboards {
    fn run(&mut self) -> Result<()> {
        // (for tests: a folder with snd/ and asound/ of its own)
        let own = std::env::var_os("WAYDROID_POGUE_MIDI").map(PathBuf::from);
        let (dev, about) = own.map_or(("/dev".into(), "/proc/asound".into()), |d| (d.clone(), d.join("asound")));
        let news = Files::new();
        let mut listener: Option<UnixListener> = None;
        let mut android: Option<(UnixStream, Vec<u8>)> = None;
        let mut asked: Option<Instant> = None;
        loop {
            if let Some(n) = &news {
                // (/dev/snd is only there while there is any sound card, and a keyboard is one)
                n.watch(&dev, libc::IN_CREATE);
                n.watch(&dev.join("snd"), libc::IN_CREATE | libc::IN_DELETE | libc::IN_ATTRIB);
                n.changed();
            }
            let (told, unsure) = self.look(&dev.join("snd"), &about);
            if let Some((socket, _)) = &mut android {
                if socket.write_all(told.as_bytes()).is_err() {
                    android = None;
                }
            }
            if self.all.is_empty() {
                android = None; // its side ends then
                asked = None;
            } else if android.is_none() {
                if listener.is_none() && pads::ready(self.container) {
                    listener = Some(UnixListener::bind(format!("/proc/{}/root/dev/pads/midi", self.container))?);
                }
                if listener.is_some() && asked.is_none_or(|t| t.elapsed() >= AGAIN) {
                    // (init waits with it until Android has started)
                    let done = Android::attach(&self.paths).and_then(|a| a.sh("setprop pogue.midi 0; setprop pogue.midi 1"));
                    asked = done.is_ok().then(Instant::now);
                }
            }
            let wait = match () {
                _ if unsure || !self.all.is_empty() && asked.is_none() && android.is_none() => Some(SOON),
                _ if news.is_none() => Some(Duration::from_secs(2)),
                _ if !self.all.is_empty() && android.is_none() => Some(AGAIN),
                _ => None,
            };
            let fd = |f: Option<i32>| poll_in(f.unwrap_or(-1));
            let mut fds = [
                fd(news.as_ref().map(|n| n.as_raw_fd())),
                fd(listener.as_ref().map(|l| l.as_raw_fd())),
                fd(android.as_ref().map(|a| a.0.as_raw_fd())),
            ];
            unsafe { libc::poll(fds.as_mut_ptr(), 3, wait.map_or(-1, |d| d.as_millis() as i32)) };
            if fds[2].revents != 0 && !android.as_mut().is_some_and(|(socket, text)| self.answer(socket, text)) {
                android = None;
            }
            if let Some(l) = listener.as_ref().filter(|_| fds[1].revents != 0) {
                let mut socket = l.accept()?.0;
                let all: String = self.all.iter().map(|(n, k)| k.line(*n)).collect();
                android = socket.write_all(all.as_bytes()).is_ok().then_some((socket, vec![]));
            }
        }
    }

    /// Looks for those that came or went. Returns what to tell Android's side, and whether one isn't quite there yet.
    fn look(&mut self, folder: &Path, about: &Path) -> (String, bool) {
        let there: Vec<(PathBuf, u64)> = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| card_and_device(&e.path()).is_some())
            .filter_map(|e| Some((e.path(), e.metadata().ok()?.ino())))
            .collect();
        let mut text = String::new();
        self.all.retain(|(n, k)| {
            let stays = there.iter().any(|(p, i)| (p, i) == (&k.device, &k.inode));
            if !stays {
                text += &format!("-{n}\n");
            }
            stays
        });
        let mut unsure = false;
        for (device, inode) in there {
            // (the player is given the right to it a moment after it is there: that is told of)
            if self.all.iter().any(|(_, k)| k.device == device) || unsafe { libc::access(sys::cstr(&device).as_ptr(), libc::R_OK | libc::W_OK) } != 0 {
                continue;
            }
            match describe(&device, about) {
                Some((name, inputs, outputs)) => {
                    let k = Keyboard { device, inode, name, inputs, outputs };
                    self.next += 1;
                    text += &k.line(self.next);
                    self.all.push((self.next, k));
                }
                None => unsure = true,
            }
        }
        (text, unsure)
    }

    /// What Android's side asks for: a number each line, of one to open. False when it has ended.
    fn answer(&self, socket: &mut UnixStream, text: &mut Vec<u8>) -> bool {
        let mut buf = [0u8; 256];
        let n = match socket.read(&mut buf) {
            Ok(n) if n > 0 => n,
            _ => return false,
        };
        text.extend(&buf[..n]);
        while let Some(end) = text.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = text.drain(..=end).collect();
            let number = std::str::from_utf8(&line[..end]).ok().and_then(|l| l.parse::<u32>().ok());
            let Some((n, k)) = self.all.iter().find(|(n, _)| Some(*n) == number) else { continue };
            let sent = match k.open() {
                Ok(files) => sys::send_fds(socket.as_raw_fd(), format!("={n}\n").as_bytes(), &files).is_ok(),
                Err(e) => {
                    log::info(&format!("{} can't be opened now: {e}", k.name));
                    socket.write_all(format!("!{n}\n").as_bytes()).is_ok()
                }
            };
            if !sent {
                return false;
            }
        }
        true
    }
}

impl Keyboard {
    fn line(&self, number: u32) -> String {
        format!("+{number} {} {} {}\n", self.inputs, self.outputs, self.name)
    }

    /// Its files: one for each it plays, then one for each it is played. Linux gives each that is opened the next one free.
    fn open(&self) -> std::io::Result<Vec<OwnedFd>> {
        let one = |write: bool| -> std::io::Result<OwnedFd> {
            // (without O_NONBLOCK Linux would wait until no one else has it open)
            let f = std::fs::File::options().read(!write).write(write).custom_flags(libc::O_NONBLOCK).open(&self.device)?;
            if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETFL, 0) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(f.into())
        };
        (0..self.inputs).map(|_| one(false)).chain((0..self.outputs).map(|_| one(true))).collect()
    }
}

/// midiC2D0: device 0 of card 2.
fn card_and_device(path: &Path) -> Option<(u32, u32)> {
    let (card, device) = path.file_name()?.to_str()?.strip_prefix("midiC")?.split_once('D')?;
    Some((card.parse().ok()?, device.parse().ok()?))
}

/// Its name, and how many it plays and is played, as ALSA tells them.
fn describe(device: &Path, about: &Path) -> Option<(String, usize, usize)> {
    let (card, number) = card_and_device(device)?;
    let text = std::fs::read(about.join(format!("card{card}/midi{number}"))).ok()?;
    let text = String::from_utf8_lossy(&text);
    let count = |kind: &str| text.lines().skip(1).filter(|l| l.strip_prefix(kind).is_some_and(|n| n.trim().parse::<u32>().is_ok())).count();
    let (inputs, outputs) = (count("Input "), count("Output "));
    let name = text.lines().next().map(str::trim).filter(|n| !n.is_empty()).unwrap_or("MIDI").to_string();
    (inputs + outputs > 0).then_some((name, inputs, outputs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboards_come_and_go() {
        let dir = sys::test_dir("midi");
        let (snd, about) = (dir.join("snd"), dir.join("asound"));
        std::fs::create_dir_all(about.join("card2")).unwrap();
        let mut k = Keyboards { container: 0, paths: Paths { root: dir.clone(), run: dir.clone(), system: None }, all: vec![], next: 0 };
        // (no sound card at all)
        assert_eq!(k.look(&snd, &about), (String::new(), false));
        std::fs::create_dir(&snd).unwrap();
        for f in ["pcmC2D0c", "controlC2", "seq", "midiC2D0"] {
            std::fs::write(snd.join(f), "").unwrap();
        }
        // ALSA doesn't tell of it yet.
        assert_eq!(k.look(&snd, &about), (String::new(), true));
        std::fs::write(about.join("card2/midi0"), "Grand Piano 88\n\nType: Legacy\nOutput 0\n  Tx bytes     : 0\nInput 0\n  Rx bytes     : 0\nInput 1\n  Rx bytes     : 0\n").unwrap();
        assert_eq!(k.look(&snd, &about), ("+1 2 1 Grand Piano 88\n".into(), false));
        assert_eq!(k.look(&snd, &about), (String::new(), false));
        // Another in its place, before anyone looked.
        std::fs::write(snd.join("new"), "").unwrap();
        std::fs::rename(snd.join("new"), snd.join("midiC2D0")).unwrap();
        assert_eq!(k.look(&snd, &about), ("-1\n+2 2 1 Grand Piano 88\n".into(), false));
        std::fs::remove_file(snd.join("midiC2D0")).unwrap();
        assert_eq!(k.look(&snd, &about), ("-2\n".into(), false));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn its_files_are_handed_over() {
        let dir = sys::test_dir("midi-open");
        let device = dir.join("midiC1D0");
        std::fs::write(&device, "note").unwrap();
        let one = Keyboard { device, inode: 1, name: "Piano".into(), inputs: 1, outputs: 1 };
        let k = Keyboards { container: 0, paths: Paths { root: dir.clone(), run: dir.clone(), system: None }, all: vec![(7, one)], next: 7 };
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        let ask = |text: &str, left: &mut Vec<u8>, ours: &mut UnixStream| {
            (&theirs).write_all(text.as_bytes()).unwrap();
            assert!(k.answer(ours, left));
        };
        let mut left = vec![];
        ask("7", &mut left, &mut ours);
        assert_eq!(left, b"7");
        ask("\n", &mut left, &mut ours);
        let file = sys::receive_fd(&theirs).unwrap().unwrap();
        let mut text = String::new();
        std::fs::File::from(file).read_to_string(&mut text).unwrap();
        assert_eq!(text, "note");
        drop(theirs);
        assert!(!k.answer(&mut ours, &mut left));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
