//! A small window that says what is being done, for games opened with a double click. X11 has it, Wayland desktops' own too.
//! Where there is none, messages on the desktop do (open.rs).

use crate::texts::{language, text};
use crate::{bar, x11};
use anyhow::{bail, Context, Result};
use pogue_overlay::draw::{Canvas, Rect};
use pogue_overlay::text::{is_cjk, is_mark, Align, Fonts, Style};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// In the desktop's units (of 1/96 inch).
const WIDTH: f32 = 460.0;
const EDGE: f32 = 24.0;
const SIZE: f32 = 15.0;
const LINE: f32 = 22.0;
const BAR: f32 = 6.0;
const BUTTON: f32 = 34.0;
const PULSE: Duration = Duration::from_millis(1600);

/// What it shows.
#[derive(Clone, Default, PartialEq)]
struct View {
    title: String,
    text: String,
    /// How much is done, or None when that can't be told.
    part: Option<f32>,
    /// A question or a message, rather than work: the buttons, the one that says yes first.
    buttons: Vec<String>,
}

enum Say {
    Show(View),
    End,
}

struct Window {
    say: Sender<Say>,
    /// Which button was pressed.
    pressed: Receiver<usize>,
    thread: std::thread::JoinHandle<()>,
    now: View,
}

static WINDOW: Mutex<Option<Window>> = Mutex::new(None);
static CLOSED: AtomicBool = AtomicBool::new(false);
/// The window is another program's (`window`): closing it only tells that one.
static ANOTHERS: AtomicBool = AtomicBool::new(false);
/// A program that works for us while the window is open: it ends with it.
static HELPER: AtomicI32 = AtomicI32::new(0);

/// Shows the window. False: there can't be one here.
pub fn open(title: &str) -> bool {
    let mut window = WINDOW.lock().unwrap();
    if window.is_some() {
        return true;
    }
    let (say, said) = std::sync::mpsc::channel();
    let (press, pressed) = std::sync::mpsc::channel();
    let (tell, told) = std::sync::mpsc::channel();
    let now = View { title: title.into(), text: text("One moment…"), ..View::default() };
    let first = now.clone();
    let thread = std::thread::spawn(move || match Shown::new(first, &Look::default()) {
        Ok(mut shown) => {
            let _ = tell.send(true);
            if let Err(e) = shown.run(&said, &press) {
                crate::container::log::warn(&format!("window: {e:#}"));
            }
        }
        Err(e) => {
            crate::container::log::info(&format!("no window: {e:#}"));
            let _ = tell.send(false);
        }
    });
    let there = told.recv().unwrap_or(false);
    if there {
        *window = Some(Window { say, pressed, thread, now });
    }
    there
}

fn show(change: impl FnOnce(&mut View)) {
    if let Some(w) = WINDOW.lock().unwrap().as_mut() {
        let before = w.now.clone();
        change(&mut w.now);
        if w.now != before {
            let _ = w.say.send(Say::Show(w.now.clone()));
        }
    }
}

/// What is being done now.
pub fn step(text: String) {
    show(|v| (v.text, v.part, v.buttons) = (text, None, vec![]));
}

/// How much of it is done.
pub fn part(done: u64, of: u64) {
    if of > 0 {
        // (in steps that can be seen)
        show(|v| v.part = Some((done.min(of) * 400 / of) as f32 / 400.0));
    }
}

/// Waits for an answer: true for the first button. The others, and closing the window, are a no.
fn ask(text: String, buttons: Vec<String>) -> bool {
    show(|v| (v.text, v.part, v.buttons) = (text, None, buttons));
    let window = WINDOW.lock().unwrap();
    window.as_ref().is_some_and(|w| w.pressed.recv() == Ok(0))
}

pub fn question(about: String, yes: String) -> bool {
    ask(about, vec![yes, text("Cancel")])
}

/// Shows a message until it is closed. False: there is no window.
pub fn message(about: String) -> bool {
    let there = WINDOW.lock().unwrap().is_some() && !CLOSED.load(Ordering::SeqCst);
    if there {
        ask(about, vec![text("Close")]);
    }
    there
}

pub fn done() {
    let window = WINDOW.lock().unwrap().take();
    if let Some(w) = window {
        let _ = w.say.send(Say::End);
        let _ = w.thread.join();
    }
}

/// Whether the player closed it.
pub fn closed() -> bool {
    CLOSED.load(Ordering::SeqCst)
}

/// Runs a program that ends when the window is closed. `look` is called now and then while it runs.
pub fn run(c: &mut std::process::Command, mut look: impl FnMut()) -> Result<std::process::ExitStatus> {
    run_while(c, || {
        look();
        true
    })
}

/// The same, ended too once `look` says no.
pub fn run_while(c: &mut std::process::Command, mut look: impl FnMut() -> bool) -> Result<std::process::ExitStatus> {
    let mut child = c.spawn().with_context(|| format!("running {}", c.get_program().to_string_lossy()))?;
    HELPER.store(child.id() as i32, Ordering::SeqCst);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if !look() {
            let _ = child.kill();
            break child.wait()?;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    HELPER.store(0, Ordering::SeqCst);
    Ok(status)
}

/// The player closed the window while something was being done: that ends.
fn give_up() {
    CLOSED.store(true, Ordering::SeqCst);
    if ANOTHERS.load(Ordering::SeqCst) {
        return;
    }
    unsafe {
        let helper = HELPER.load(Ordering::SeqCst);
        if helper > 0 {
            libc::kill(helper, libc::SIGTERM);
        }
        // (once Android is there, this has it stopped: ending.rs)
        libc::kill(libc::getpid(), libc::SIGTERM);
    }
}

// ---------------------------------------------------------------------------------------
// The window for a program that uses this one

/// A line of what that program writes: everything the window shows from then on.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Line {
    title: String,
    text: String,
    part: Option<f32>,
    buttons: Vec<String>,
}

impl From<Line> for View {
    fn from(l: Line) -> View {
        View { title: l.title, text: l.text, part: l.part.map(|p| if p.is_finite() { p.clamp(0.0, 1.0) } else { 0.0 }), buttons: l.buttons }
    }
}

/// Whose window it is for the desktop: the class, which leads to an entry in its menu, and a PNG for where none does.
struct Look {
    class: String,
    icon: Option<std::path::PathBuf>,
}

impl Default for Look {
    // (as the menu's entry is called, whose icon it gets)
    fn default() -> Look {
        Look { class: "waydroid-pogue-open".into(), icon: None }
    }
}

/// `window [--class <name>] [--icon <png>]`: shows what comes in as lines of JSON, and prints what the player does.
pub fn main(args: &[String]) -> Result<i32> {
    use std::io::BufRead;
    let mut look = Look::default();
    for option in args.chunks(2) {
        match option {
            [o, class] if o == "--class" => look.class = class.replace('\0', ""),
            [o, icon] if o == "--icon" => look.icon = Some(icon.into()),
            _ => bail!("window [--class <name>] [--icon <png>]"),
        }
    }
    ANOTHERS.store(true, Ordering::SeqCst);
    let tell = |what: serde_json::Value| {
        use std::io::Write;
        let mut out = std::io::stdout();
        // (the other program may have ended)
        let _ = writeln!(out, "{what}").and_then(|()| out.flush());
    };
    // It isn't seen before the first line.
    let mut shown = match Shown::new(View::default(), &look) {
        Ok(shown) => shown,
        Err(e) => {
            crate::container::log::info(&format!("no window: {e:#}"));
            tell(serde_json::json!({ "shown": false }));
            return Ok(0);
        }
    };
    tell(serde_json::json!({ "shown": true }));
    let (say, said) = std::sync::mpsc::channel();
    let (press, pressed) = std::sync::mpsc::channel::<usize>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            match serde_json::from_str::<Line>(&line) {
                Ok(l) => {
                    let _ = say.send(Say::Show(l.into()));
                }
                Err(e) => crate::container::log::warn(&format!("window: {e}")),
            }
        }
        let _ = say.send(Say::End);
    });
    let answers = std::thread::spawn(move || {
        for n in pressed {
            tell(serde_json::json!({ "pressed": n }));
        }
    });
    let r = shown.run(&said, &press);
    drop(press);
    let _ = answers.join();
    if closed() {
        tell(serde_json::json!({ "closed": true }));
    }
    r.map(|()| 0)
}

/// A PNG as the desktop takes it: its size, and its pixels.
fn picture(file: &std::path::Path) -> Result<Vec<u32>> {
    let p = crate::icon_draw::picture(&std::fs::read(file)?)?;
    let pixels = p.pixels().iter().map(|c| {
        let c = c.demultiply();
        u32::from_be_bytes([c.alpha(), c.red(), c.green(), c.blue()])
    });
    Ok([p.width(), p.height()].into_iter().chain(pixels).collect())
}

// ---------------------------------------------------------------------------------------

struct Colours {
    ground: u32,
    text: u32,
    faint: u32,
    accent: u32,
    on_accent: u32,
}

fn colours(dark: bool) -> Colours {
    if dark {
        Colours { ground: 0x202124, text: 0xf1f1f1, faint: 0x4a4c50, accent: 0x5fb878, on_accent: 0x10231a }
    } else {
        Colours { ground: 0xfafafa, text: 0x1d1d1f, faint: 0xd5d6d9, accent: 0x2b7d46, on_accent: 0xffffff }
    }
}

/// The text in lines no wider than `room`. Words stay whole where they can.
fn wrap(text: &str, room: f32, width: &mut dyn FnMut(&str) -> f32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for piece in pieces(paragraph) {
            let longer = format!("{line}{piece}");
            if width(longer.trim_end()) <= room {
                line = longer;
                continue;
            }
            if !line.trim().is_empty() {
                lines.push(std::mem::take(&mut line).trim_end().to_string());
            }
            // One that is too wide by itself, such as a file's path, goes on in the next line.
            for c in piece.chars() {
                if !is_mark(c) && !line.is_empty() && width(&format!("{line}{c}")) > room {
                    lines.push(std::mem::take(&mut line));
                }
                line.push(c);
            }
        }
        lines.push(line.trim_end().to_string());
    }
    lines
}

/// Where a line may end: after a space, and between the characters of Chinese and Japanese.
fn pieces(text: &str) -> Vec<&str> {
    const NOT_FIRST: &str = "。、，．！？）」』：；…ー";
    let mut out = Vec::new();
    let mut from = 0;
    let mut last = None;
    for (i, c) in text.char_indices() {
        let split = last.is_some_and(|l: char| (l.is_whitespace() && !c.is_whitespace()) || ((is_cjk(l) || is_cjk(c)) && !NOT_FIRST.contains(c)));
        if split {
            out.push(&text[from..i]);
            from = i;
        }
        last = Some(c);
    }
    out.push(&text[from..]);
    out
}

/// The window's picture, and where its buttons are.
fn draw(view: &View, fonts: &mut Fonts, colours: &Colours, scale: f32, pulse: f32, hot: Option<usize>) -> (Canvas, Vec<Rect>) {
    let px = |v: f32| (v * scale).round() as i32;
    let size = SIZE * scale;
    let room = (WIDTH - 2.0 * EDGE) * scale;
    let title = fonts.fit_name(&view.title, size * 1.15, true, room, true);
    let lines = wrap(&view.text, room, &mut |t| fonts.line(t, size, false).width);
    let words = EDGE + LINE * 1.5 + LINE * lines.len() as f32;
    let height = words + if view.buttons.is_empty() { 14.0 + BAR } else { 18.0 + BUTTON } + EDGE;
    let mut canvas = Canvas::new(px(WIDTH), px(height));
    canvas.mirrored = language().rtl;
    let whole = Rect::new(0, 0, canvas.width, canvas.height);
    canvas.set(whole, colours.ground);
    let style = |rgb, bold, size| Style { size, bold, rgb, alpha: 1.0 };
    let left = EDGE * scale;
    fonts.draw(&mut canvas, &title, left, (EDGE + LINE / 2.0) * scale, Align::Left, style(colours.text, true, size * 1.15));
    for (i, line) in lines.iter().enumerate() {
        let line = fonts.line(line, size, false);
        fonts.draw(&mut canvas, &line, left, (EDGE + LINE * (i as f32 + 2.0)) * scale, Align::Left, style(colours.text, false, size));
    }
    let mut buttons = Vec::new();
    if view.buttons.is_empty() {
        let (top, right) = (words + 14.0, WIDTH - EDGE);
        let bar = |from: f32, to: f32| Rect::new(px(EDGE + (right - EDGE) * from), px(top), px(EDGE + (right - EDGE) * to), px(top + BAR));
        canvas.set(bar(0.0, 1.0), colours.faint);
        let (from, to) = view.part.map_or(((pulse * 1.3 - 0.3).max(0.0), (pulse * 1.3).min(1.0)), |p| (0.0, p));
        canvas.set(bar(from, to), colours.accent);
    } else {
        // From the right.
        let mut right = (WIDTH - EDGE) * scale;
        for (i, name) in view.buttons.iter().enumerate() {
            let line = fonts.fit(name, size, i == 0, room / 2.0 - 32.0 * scale, true);
            let wide = (line.width + 32.0 * scale).max(88.0 * scale);
            let at = Rect::new((right - wide) as i32, px(words + 18.0), right as i32, px(words + 18.0 + BUTTON));
            let (ground, letters) = if i == 0 { (colours.accent, colours.on_accent) } else { (colours.faint, colours.text) };
            canvas.set(at, ground);
            if hot == Some(i) {
                canvas.fill(at, letters, 0.12);
            }
            fonts.draw(&mut canvas, &line, right - wide + (wide - line.width) / 2.0, at.middle(), Align::Left, style(letters, i == 0, size));
            buttons.push(canvas.place(at));
            right -= wide + 10.0 * scale;
        }
    }
    (canvas, buttons)
}

struct Shown {
    x: RustConnection,
    id: u32,
    gc: u32,
    delete: Atom,
    keys: GetKeyboardMappingReply,
    first_key: u8,
    monitor: x11::Monitor,
    scale: f32,
    fonts: Fonts,
    colours: Colours,
    view: View,
    size: (u16, u16),
    seen: bool,
    buttons: Vec<Rect>,
    hot: Option<usize>,
    pressed: Option<usize>,
    started: Instant,
}

impl Shown {
    /// Without a title it isn't seen yet.
    fn new(view: View, look: &Look) -> Result<Shown> {
        let (x, n) = x11rb::connect(None).context("connecting to X11")?;
        let setup = x.setup().clone();
        let (screen, first_key) = (&setup.roots[n], setup.min_keycode);
        let order = setup.image_byte_order == ImageOrder::LSB_FIRST;
        if screen.root_depth != 24 || !order || !setup.pixmap_formats.iter().any(|f| f.depth == 24 && f.bits_per_pixel == 32) {
            bail!("a screen with other colours");
        }
        let dpi = x11rb::resource_manager::new_from_default(&x).ok().and_then(|r| r.get_value::<f32>("Xft.dpi", "").ok().flatten());
        let scale = dpi.map_or(1.0, |d| (d / 96.0).clamp(1.0, 4.0));
        let monitor = x11::monitor(&x, screen.root)?;
        let (id, gc) = (x.generate_id()?, x.generate_id()?);
        let events = EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION | EventMask::LEAVE_WINDOW | EventMask::KEY_PRESS;
        let dark = bar::dark();
        let colours = colours(dark);
        let aux = CreateWindowAux::new().background_pixel(colours.ground).event_mask(events);
        x.create_window(24, id, screen.root, 0, 0, 1, 1, 0, WindowClass::INPUT_OUTPUT, 0, &aux)?;
        x.create_gc(gc, id, &CreateGCAux::new())?;
        let atom = |name: &str| -> Result<Atom> { Ok(x.intern_atom(false, name.as_bytes())?.reply()?.atom) };
        let name = if ANOTHERS.load(Ordering::SeqCst) { "Pogue" } else { "waydroid-pogue" };
        let delete = atom("WM_DELETE_WINDOW")?;
        x.change_property32(PropMode::REPLACE, id, atom("WM_PROTOCOLS")?, AtomEnum::ATOM, &[delete])?;
        x.change_property8(PropMode::REPLACE, id, atom("_NET_WM_NAME")?, atom("UTF8_STRING")?, name.as_bytes())?;
        x.change_property8(PropMode::REPLACE, id, AtomEnum::WM_NAME, AtomEnum::STRING, name.as_bytes())?;
        x.change_property8(PropMode::REPLACE, id, AtomEnum::WM_CLASS, AtomEnum::STRING, format!("{0}\0{0}\0", look.class).as_bytes())?;
        if let Some(icon) = &look.icon {
            match picture(icon) {
                Ok(p) => drop(x.change_property32(PropMode::REPLACE, id, atom("_NET_WM_ICON")?, AtomEnum::CARDINAL, &p)?),
                Err(e) => crate::container::log::warn(&format!("{}: {e:#}", icon.display())),
            }
        }
        let keys = x.get_keyboard_mapping(first_key, setup.max_keycode - first_key + 1)?.reply()?;
        let fonts = Fonts::new(language().code, None, &|_| {});
        let mut shown = Shown {
            x, id, gc, delete, keys, first_key, monitor, scale, fonts, colours, view,
            size: (0, 0), seen: false, buttons: vec![], hot: None, pressed: None, started: Instant::now(),
        };
        shown.draw()?;
        Ok(shown)
    }

    fn draw(&mut self) -> Result<()> {
        if self.view == View::default() {
            return Ok(());
        }
        let pulse = (self.started.elapsed().as_millis() % PULSE.as_millis()) as f32 / PULSE.as_millis() as f32;
        let (canvas, buttons) = draw(&self.view, &mut self.fonts, &self.colours, self.scale, pulse, self.hot);
        self.buttons = buttons;
        let size = (canvas.width as u16, canvas.height as u16);
        if size != self.size {
            let first = self.size == (0, 0);
            self.size = size;
            let mut hints = WmSizeHints::new();
            hints.min_size = Some((size.0 as i32, size.1 as i32));
            hints.max_size = hints.min_size;
            let mut aux = ConfigureWindowAux::new().width(size.0 as u32).height(size.1 as u32);
            if first {
                let m = &self.monitor;
                let at = (m.x as i32 + (m.size.0 as i32 - size.0 as i32) / 2, m.y as i32 + (m.size.1 as i32 - size.1 as i32) / 2);
                hints.position = Some((x11rb::properties::WmSizeHintsSpecification::ProgramSpecified, at.0, at.1));
                aux = aux.x(at.0).y(at.1);
            }
            hints.set_normal_hints(&self.x, self.id)?;
            self.x.configure_window(self.id, &aux)?;
        }
        if !std::mem::replace(&mut self.seen, true) {
            self.x.map_window(self.id)?;
        }
        // (X11 takes no more than 256 KB at once)
        let rows = (200_000 / (size.0 as usize * 4)).max(1);
        for (i, some) in canvas.pixels.chunks(rows * size.0 as usize).enumerate() {
            let bytes: Vec<u8> = some.iter().flat_map(|p| p.to_le_bytes()).collect();
            let height = (some.len() / size.0 as usize) as u16;
            self.x.put_image(ImageFormat::Z_PIXMAP, self.id, self.gc, size.0, height, 0, (i * rows) as i16, 0, 24, &bytes)?;
        }
        Ok(self.x.flush()?)
    }

    fn button_at(&self, x: i16, y: i16) -> Option<usize> {
        self.buttons.iter().position(|b| b.contains(x as f32, y as f32))
    }

    fn run(&mut self, said: &Receiver<Say>, press: &Sender<usize>) -> Result<()> {
        loop {
            let mut stale = false;
            loop {
                match said.try_recv() {
                    Ok(Say::Show(view)) => (self.view, self.hot, self.pressed, stale) = (view, None, None, true),
                    Ok(Say::End) | Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(()),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                }
            }
            while let Some(e) = self.x.poll_for_event()? {
                let mut answer = None;
                match e {
                    Event::Expose(_) => stale = true,
                    Event::MotionNotify(m) => {
                        let hot = self.button_at(m.event_x, m.event_y);
                        stale |= hot != self.hot;
                        self.hot = hot;
                    }
                    Event::LeaveNotify(_) => stale |= self.hot.take().is_some(),
                    Event::ButtonPress(b) if b.detail == 1 => self.pressed = self.button_at(b.event_x, b.event_y),
                    Event::ButtonRelease(b) if b.detail == 1 => answer = self.pressed.take().filter(|p| self.button_at(b.event_x, b.event_y) == Some(*p)),
                    Event::KeyPress(k) if !self.view.buttons.is_empty() => {
                        let at = (k.detail - self.first_key) as usize * self.keys.keysyms_per_keycode as usize;
                        match self.keys.keysyms.get(at) {
                            Some(0xff0d | 0xff8d) => answer = Some(0), // Enter
                            Some(0xff1b) => answer = Some(self.view.buttons.len()), // Escape
                            _ => {}
                        }
                    }
                    Event::ClientMessage(m) if m.format == 32 && m.data.as_data32()[0] == self.delete => {
                        if self.view.buttons.is_empty() {
                            self.x.unmap_window(self.id)?;
                            self.x.flush()?;
                            give_up();
                            return Ok(());
                        }
                        answer = Some(self.view.buttons.len());
                    }
                    _ => {}
                }
                if let Some(n) = answer.filter(|_| !self.view.buttons.is_empty()) {
                    let closed = n >= self.view.buttons.len();
                    if closed && ANOTHERS.load(Ordering::SeqCst) {
                        CLOSED.store(true, Ordering::SeqCst);
                        return Ok(());
                    }
                    self.view.buttons.clear();
                    stale = true;
                    let _ = press.send(n);
                }
            }
            let moving = self.view.buttons.is_empty() && self.view.part.is_none();
            if stale || moving {
                self.draw()?;
            }
            crate::notify::wait(&[self.x.stream().as_raw_fd()], Duration::from_millis(if moving { 33 } else { 60 }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_no_wider_than_the_window() {
        let mut width = |t: &str| t.chars().count() as f32;
        assert_eq!(wrap("one two three", 7.0, &mut width), ["one two", "three"]);
        assert_eq!(wrap("a /very/long/path b", 8.0, &mut width), ["a", "/very/lo", "ng/path", "b"]);
        assert_eq!(wrap("one\n\ntwo", 9.0, &mut width), ["one", "", "two"]);
        assert_eq!(wrap("安装游戏。安装", 4.0, &mut width), ["安装游", "戏。安装"]);
        assert_eq!(wrap("", 4.0, &mut width), [""]);
    }

    #[test]
    fn buttons_are_inside_the_picture() {
        let mut fonts = Fonts::new("en", None, &|_| {});
        for (scale, dark) in [(1.0, true), (2.0, false)] {
            let mut view = View { title: "A game with a rather long name that has to be cut somewhere, surely.apk".into(), text: "Some text. ".repeat(20), ..View::default() };
            assert!(draw(&view, &mut fonts, &colours(dark), scale, 0.5, None).1.is_empty());
            view.buttons = vec!["Download".into(), "Cancel".into()];
            let (canvas, buttons) = draw(&view, &mut fonts, &colours(dark), scale, 0.5, Some(0));
            assert_eq!(buttons.len(), 2);
            assert!(buttons[1].right < buttons[0].left && buttons.iter().all(|b| b.left > 0 && b.right < canvas.width && b.bottom < canvas.height));
        }
    }
}
