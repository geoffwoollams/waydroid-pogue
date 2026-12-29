//! The clipboard of an X11 desktop, for x11.rs: what the player copied is offered to the game when its window gets the
//! keyboard, and what the game copies is the desktop's. Text only. Whether the game may have any of it is bar.rs's to say.

use crate::wire::*;
use crate::x11::{Kind, Server};
use anyhow::{Context, Result};
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::mpsc::Receiver;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

/// The kinds of text the other side is offered; X11 is always asked for the last.
const KINDS: [&str; 2] = ["text/plain;charset=utf-8", "UTF8_STRING"];
/// The most the game can copy: it has to fit in one message to X11.
const MOST: usize = 200_000;
/// The most it can be given.
const MOST_IN: usize = 16 << 20;
/// The first of the numbers for what a Wayland desktop makes.
const OFFERS: u32 = 0xff00_0000;

#[derive(Default)]
pub struct Clipboard {
    /// Never shown: X11 gives a clipboard to windows only.
    window: Window,
    /// The window that had the keyboard when this was last looked at: a surface, or 0.
    front: u32,
    /// Who wants what the player copied, and what has come of it so far, when it comes in parts.
    wanted: Option<(OwnedFd, Option<Vec<u8>>)>,
    /// What the game copied: its number there, and the text, once it is here.
    source: u32,
    coming: Option<Receiver<Vec<u8>>>,
    text: Vec<u8>,
}

impl Clipboard {
    /// The text the game copied. (It was asked for at once, so this hardly ever waits.)
    fn text(&mut self) -> &[u8] {
        if let Some(c) = self.coming.take() {
            self.text = c.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
        }
        &self.text
    }
}

/// Writes it without anybody waiting for that: the reader may never read.
fn give(to: OwnedFd, text: Vec<u8>) {
    std::thread::spawn(move || {
        let _ = std::fs::File::from(to).write_all(&text);
    });
}

impl Server {
    pub fn clipboard_request(&mut self, id: u32, kind: Kind, op: u32, a: Args) -> Result<()> {
        match (kind, op) {
            (Kind::DataManager, 0) => drop(self.kinds.insert(a.u(0), Kind::DataSource)),
            (Kind::DataManager, 1) => {
                self.kinds.insert(a.u(0), Kind::DataDevice);
                self.clipboard.front = 0;
            }
            // (which kinds of text it has: it always has the first of ours)
            (Kind::DataSource, 1) => {
                if self.clipboard.source == id {
                    self.clipboard.source = 0;
                }
                self.gone(id);
            }
            (Kind::DataDevice, 1) => self.copied_there(a.u(0))?,
            (Kind::DataOffer, 1) => {
                let to = self.files.pop_front().context("a clipboard without a way to give it")?;
                let window = self.clipboard_window()?;
                self.x.convert_selection(window, self.atoms.CLIPBOARD, self.atoms.UTF8_STRING, self.atoms.POGUE_CLIPBOARD, x11rb::CURRENT_TIME)?;
                self.clipboard.wanted = Some((to, None));
            }
            // (not `gone`: the number was ours)
            (Kind::DataOffer, 2) => drop(self.kinds.remove(&id)),
            _ => {}
        }
        Ok(())
    }

    fn clipboard_window(&mut self) -> Result<Window> {
        if self.clipboard.window == 0 {
            let id = self.x.generate_id()?;
            let how = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
            self.x.create_window(0, id, self.root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, x11rb::COPY_FROM_PARENT, &how)?;
            self.clipboard.window = id;
        }
        Ok(self.clipboard.window)
    }

    /// The game copied something: 0 is nothing.
    fn copied_there(&mut self, source: u32) -> Result<()> {
        let old = std::mem::replace(&mut self.clipboard.source, source);
        if old != 0 && old != source {
            self.say(old, 2, &[]);
        }
        if source == 0 {
            if old != 0 {
                self.x.set_selection_owner(x11rb::NONE, self.atoms.CLIPBOARD, x11rb::CURRENT_TIME)?;
            }
            return Ok(());
        }
        let mut ends = [0; 2];
        crate::sys::check(unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) }, "a pipe for the clipboard")?;
        let [read, write] = ends.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) });
        self.sending.push(write);
        put_bytes(&mut self.out, source, 1, &string_arg(KINDS[0]));
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut text = Vec::new();
            let whole = std::fs::File::from(read).take(MOST as u64 + 1).read_to_end(&mut text).is_ok() && text.len() <= MOST;
            let _ = tell.send(if whole { text } else { vec![] });
        });
        self.clipboard.coming = Some(told);
        let window = self.clipboard_window()?;
        self.x.set_selection_owner(window, self.atoms.CLIPBOARD, x11rb::CURRENT_TIME)?;
        Ok(())
    }

    /// Offers the game what was copied, when its window has got the keyboard.
    pub fn look_at_clipboard(&mut self) -> Result<()> {
        let devices = self.all(Kind::DataDevice);
        if devices.is_empty() {
            return Ok(());
        }
        let front = self.input.focus;
        if std::mem::replace(&mut self.clipboard.front, front) == front || front == 0 {
            return Ok(());
        }
        // (its own is not news to it)
        let owner = self.x.get_selection_owner(self.atoms.CLIPBOARD)?.reply()?.owner;
        if owner == self.clipboard.window && owner != x11rb::NONE {
            return Ok(());
        }
        for device in devices {
            if owner == x11rb::NONE {
                self.say(device, 5, &[0]);
                continue;
            }
            // (without a gap: the other side takes them in order only)
            let offer = (OFFERS..).find(|n| !self.kinds.contains_key(n)).unwrap();
            self.kinds.insert(offer, Kind::DataOffer);
            self.say(device, 0, &[offer]);
            for k in KINDS {
                put_bytes(&mut self.out, offer, 0, &string_arg(k));
            }
            self.say(device, 5, &[offer]);
        }
        Ok(())
    }

    pub fn clipboard_event(&mut self, e: Event) -> Result<()> {
        match e {
            Event::SelectionNotify(n) if n.requestor == self.clipboard.window => {
                if n.property == x11rb::NONE {
                    self.clipboard.wanted = None;
                    return Ok(());
                }
                let Some((kind, part)) = self.clipboard_part()? else { return Ok(()) };
                if kind == self.atoms.INCR {
                    if let Some(w) = &mut self.clipboard.wanted {
                        w.1 = Some(vec![]);
                    }
                } else if let Some((to, _)) = self.clipboard.wanted.take() {
                    give(to, part);
                }
            }
            // The next part of something long. An empty one is the end.
            Event::PropertyNotify(p) if p.window == self.clipboard.window && p.state == Property::NEW_VALUE => {
                if !matches!(self.clipboard.wanted, Some((_, Some(_)))) {
                    return Ok(());
                }
                let Some((_, part)) = self.clipboard_part()? else { return Ok(()) };
                let Some((to, Some(mut all))) = self.clipboard.wanted.take() else { return Ok(()) };
                if part.is_empty() {
                    give(to, all);
                } else if all.len() + part.len() <= MOST_IN {
                    all.extend(part);
                    self.clipboard.wanted = Some((to, Some(all)));
                }
            }
            Event::SelectionRequest(r) => {
                // (old programs leave out where to put it)
                let at = if r.property == x11rb::NONE { r.target } else { r.property };
                let done = if self.clipboard.source == 0 {
                    false
                } else if r.target == self.atoms.TARGETS {
                    self.x.change_property32(PropMode::REPLACE, r.requestor, at, AtomEnum::ATOM, &[self.atoms.TARGETS, self.atoms.UTF8_STRING])?;
                    true
                } else if r.target == self.atoms.UTF8_STRING {
                    let text = self.clipboard.text().to_vec();
                    self.x.change_property8(PropMode::REPLACE, r.requestor, at, r.target, &text)?;
                    true
                } else {
                    false
                };
                let answer = SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: r.time,
                    requestor: r.requestor,
                    selection: r.selection,
                    target: r.target,
                    property: if done { at } else { x11rb::NONE },
                };
                self.x.send_event(false, r.requestor, EventMask::NO_EVENT, answer)?;
            }
            Event::SelectionClear(c) if c.owner == self.clipboard.window => {
                let source = std::mem::take(&mut self.clipboard.source);
                if source != 0 {
                    self.say(source, 2, &[]);
                }
                (self.clipboard.coming, self.clipboard.text) = (None, vec![]);
            }
            _ => {}
        }
        Ok(())
    }

    /// Takes what X11 has put there for us: its kind and itself.
    fn clipboard_part(&mut self) -> Result<Option<(Atom, Vec<u8>)>> {
        let got = self.x.get_property(true, self.clipboard.window, self.atoms.POGUE_CLIPBOARD, AtomEnum::ANY, 0, (MOST_IN / 4) as u32)?.reply();
        Ok(got.ok().map(|p| (p.type_, p.value)))
    }
}
