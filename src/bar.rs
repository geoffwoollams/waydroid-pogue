//! The game window's title bar, drawn like wine-pogue's (dlls/twinapi.appcore/core_gen.c there).
//!
//! Android's display driver (Waydroid's hwcomposer) gives its window no frame. So its Wayland
//! connection goes through this process, which passes everything on, and adds the bar as one more
//! layer (a subsurface) of the game's window. In a window the bar sits above the game. In full
//! screen it slides down when the pointer reaches the top, or after a swipe down from there.
//!
//! The menu over the game (menu.rs) is two more such layers, under the bar.
//!
//! What is changed on the way: the size the desktop asks for (less the bar), the window's outline
//! (plus the bar), its app id, and input meant for the bar or the menu.

use crate::access::{Private, Settings};
use crate::android::Android;
use crate::bar_draw::{self, Art, Button, Look, HEIGHT};
use crate::container::{self, log};
use crate::controllers::Whose;
use crate::menu::{key_for, Menu};
use crate::pads::{Now, Pads, Shared};
use crate::show::Show;
use crate::paths::{Display, Paths, Session};
use crate::wire::*;
use crate::x11;
use anyhow::{bail, Context, Result};
use pogue_overlay::overlay::{Action, LayerId};
use std::collections::{HashMap, HashSet};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

const ZONE: i32 = 8; // the pointer this close to the top brings the bar down
const EDGE: i32 = 6; // a window is resized by this much of its edges
const TICK: Duration = Duration::from_millis(15);
const STEP: i32 = 8;
const HIDE_STEP: i32 = 16;
const LINGER: Duration = Duration::from_millis(750);
const DRAG: i32 = 4;
const DOUBLE_CLICK: u32 = 500;
/// The longest Android may take to leave a game.
const CLOSING: Duration = Duration::from_secs(6);
const LEFT_BUTTON: u32 = 0x110;
/// A new window that isn't in front after this long was opened behind another. (X11 desktops can take it back and forth first.)
const ARRIVAL: Duration = Duration::from_secs(2);

/// The desktop only takes object ids in order, and Android's side counts its own up from 2. Ids up
/// to here are used once and given back, which leaves them to Android's side and the next to us.
const OURS: u32 = 8192;
/// Also used once at the start, for `nudge` to have some at any time.
const PREPARED: u32 = OURS + 64;

/// KWin (6.7 with libwayland 1.26) can leave its last answer unsent when the ones before it just
/// filled its 4096-byte buffer, until it hears from the program again. Android waited forever for
/// such an answer in about 1 start in 300. So when nothing has moved for this long after a
/// request, the desktop is asked something, which brings the rest out.
const QUIET: Duration = Duration::from_millis(50);
const SERVER_IDS: u32 = 0xff00_0000;

const SLOT: usize = 4 << 20;
const SLOTS: usize = 3;
const MAX_BARS: usize = 4;
const ICON_ROOM: usize = 1 << 20;
/// Where the menu's pictures are: for each window, two each of the tint and of the panel.
const MENUS: usize = SLOT * SLOTS * MAX_BARS + ICON_ROOM * MAX_BARS;
const SHEET_ROOM: [usize; 2] = [1 << 20, 40 << 20];
const SHEET_SLOTS: usize = 2;
const MENU_ROOM: usize = SHEET_SLOTS * (SHEET_ROOM[0] + SHEET_ROOM[1]);
const POOL: usize = MENUS + MENU_ROOM * MAX_BARS;

/// What the bar process is told.
pub struct Start<'a> {
    pub container: i32,
    pub display: &'a Display,
    pub show: Show,
    /// Paths::run
    pub run: &'a std::path::Path,
}

/// Starts the process that stands between Android and the desktop on `listener`, and gives Android the controllers. Without
/// one it does only that.
pub fn spawn(listener: Option<UnixListener>, start: Start, log: std::process::Stdio) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let mut c = std::process::Command::new(std::env::current_exe()?);
    c.arg("__bar").arg(start.container.to_string()).arg(start.display.to_arg()).arg(if listener.is_some() { start.show.to_arg() } else { "none" }).arg(start.run);
    c.stdin(listener.map_or(std::process::Stdio::null(), |l| OwnedFd::from(l).into())).stdout(std::process::Stdio::null()).stderr(log).current_dir("/");
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        })
    };
    c.spawn().context("starting the title bar")?;
    Ok(())
}

pub fn main(args: &[String]) -> Result<i32> {
    let [container, display, mode, run] = args else { bail!("__bar <pid> <display> <mode> <folder>") };
    let container: i32 = container.parse()?;
    let session = Session::detect()?;
    let paths = Paths { run: run.into(), ..Paths::new(&session) };
    crate::midi::start(container, paths.clone());
    let whose = std::sync::Arc::new(Whose::new(&session.runtime_dir, paths.controllers()));
    if mode == "none" {
        return controllers(container, whose);
    }
    let listener = unsafe { UnixListener::from_raw_fd(libc::dup(0)) };
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, container, 0) } as RawFd;
    if pidfd < 0 {
        return Ok(0); // it has ended already
    }
    let setup = std::sync::Arc::new(Setup {
        paths,
        display: Display::from_arg(display),
        show: Show::from_arg(mode),
        dark: std::sync::OnceLock::new(),
        whose: whose.clone(),
    });
    let early = setup.clone();
    std::thread::spawn(move || early.dark());
    // Android's controllers, from when it first shows itself: its folder of devices is there by then.
    let mut shared: Option<Shared> = None;
    loop {
        let news = shared.as_ref().and_then(|s| s.fd());
        let wait = shared.as_ref().and_then(|s| s.wait()).map_or(-1, |d| d.as_millis() as i32 + 1);
        // (poll leaves out one that is -1)
        let mut fds = [listener.as_raw_fd(), pidfd, news.unwrap_or(-1)].map(poll_in);
        unsafe { libc::poll(fds.as_mut_ptr(), 3, wait) };
        if fds[1].revents != 0 {
            return Ok(0);
        }
        if let Some(s) = &mut shared {
            s.look(fds[2].revents != 0);
        }
        if fds[0].revents != 0 {
            shared.get_or_insert_with(|| Shared::new("/dev/input", container, whose.clone())).look(false);
            let (client, _) = listener.accept()?;
            let setup = setup.clone();
            std::thread::spawn(move || {
                if let Err(e) = connection(client, setup) {
                    log::warn(&format!("title bar: {e:#}"));
                }
            });
        }
    }
}

/// Only the controllers (and MIDI keyboards), until Android ends.
fn controllers(container: i32, whose: std::sync::Arc<Whose>) -> Result<i32> {
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, container, 0) } as RawFd;
    if pidfd < 0 {
        return Ok(0); // it has ended already
    }
    let any = std::path::Path::new("/dev/input").is_dir();
    let mut shared: Option<Shared> = None;
    loop {
        if shared.is_none() && crate::pads::ready(container) {
            shared.insert(Shared::new("/dev/input", container, whose.clone())).look(false);
        }
        let news = shared.as_ref().and_then(|s| s.fd());
        let wait = match &shared {
            None if any => 100,
            None => -1,
            Some(s) => s.wait().map_or(-1, |d| d.as_millis() as i32 + 1),
        };
        let mut fds = [pidfd, news.unwrap_or(-1)].map(poll_in);
        unsafe { libc::poll(fds.as_mut_ptr(), 2, wait) };
        if fds[0].revents != 0 {
            return Ok(0);
        }
        if let Some(s) = &mut shared {
            s.look(fds[1].revents != 0);
        }
    }
}

struct Setup {
    paths: Paths,
    display: Display,
    show: Show,
    dark: std::sync::OnceLock<bool>,
    whose: std::sync::Arc<Whose>,
}

impl Setup {
    /// How the game that is starting is to be shown.
    fn show(&self) -> Show {
        let show = self.show.now(&self.paths);
        Show { windowed: show.windowed && !game_mode(), ..show }
    }

    /// The desktop. On X11, a thread of ours stands in for a Wayland one.
    fn connect(&self) -> Result<UnixStream> {
        match &self.display {
            Display::Wayland(path) => UnixStream::connect(path).context("connecting to the desktop"),
            Display::X11 => x11::connect(self.paths.clone()),
        }
    }

    fn dark(&self) -> bool {
        *self.dark.get_or_init(dark)
    }
}

/// Dark or light: as Pogue says, else as the desktop is set.
pub fn dark() -> bool {
    match std::env::var("WAYDROID_POGUE_THEME").as_deref() {
        Ok("light") => false,
        Ok("dark") => true,
        _ => {
            let out = std::process::Command::new("busctl")
                .args(["--user", "--timeout=2", "call", "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop"])
                .args(["org.freedesktop.portal.Settings", "ReadOne", "ss", "org.freedesktop.appearance", "color-scheme"])
                .stderr(std::process::Stdio::null())
                .output();
            // "v u 2": the player prefers light. 0: no preference, as GNOME says of its light style
            !out.is_ok_and(|o| [" 0", " 2"].iter().any(|v| String::from_utf8_lossy(&o.stdout).trim().ends_with(v)))
        }
    }
}

pub fn poll_in(fd: RawFd) -> libc::pollfd {
    libc::pollfd { fd, events: libc::POLLIN, revents: 0 }
}

// ---------------------------------------------------------------------------------------
// Our own objects

#[derive(Default, Clone, Copy)]
struct Globals {
    compositor: u32,
    subcompositor: u32,
    pool: u32,
    viewporter: u32,
    fractional: u32,
    cursor: u32,
    icons: u32,
}

struct Memory {
    fd: OwnedFd,
    at: *mut u8,
}

impl Memory {
    fn new() -> Result<Memory> {
        unsafe {
            let fd = libc::memfd_create(c"pogue-bar".as_ptr(), libc::MFD_CLOEXEC);
            crate::sys::check(fd, "memory for the title bar")?;
            let fd = OwnedFd::from_raw_fd(fd);
            // Only what is drawn on takes up memory.
            crate::sys::check(libc::ftruncate(fd.as_raw_fd(), POOL as _), "memory for the title bar")?;
            let at = libc::mmap(std::ptr::null_mut(), POOL, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0);
            if at == libc::MAP_FAILED {
                bail!("memory for the title bar");
            }
            Ok(Memory { fd, at: at as *mut u8 })
        }
    }
    fn part(&mut self, offset: usize, len: usize) -> &mut [u8] {
        assert!(offset + len <= POOL);
        unsafe { std::slice::from_raw_parts_mut(self.at.add(offset), len) }
    }
    /// It takes up no memory until it is drawn on again.
    fn forget(&self, offset: usize, len: usize) {
        unsafe { libc::fallocate(self.fd.as_raw_fd(), libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE, offset as _, len as _) };
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.at as *mut _, POOL) };
    }
}

/// Connects to the desktop, puts Android's ids aside and gets what the bar needs.
fn prepare(setup: &Setup, memory: &Memory) -> Result<(UnixStream, Globals, u32)> {
    let s = setup.connect()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut buf = Vec::new();
    let mut nudges = OURS..OURS;
    // Sends, then hands over what comes back until `done` has.
    let mut ask = |out: Vec<u8>, fds: Vec<OwnedFd>, done: u32, each: &mut dyn FnMut(u32, u32, Args)| -> Result<()> {
        let mut q = Queue::default();
        q.push(out, fds);
        loop {
            q.send(s.as_raw_fd())?;
            let mut p = poll_in(s.as_raw_fd());
            if q.size > 0 {
                p.events |= libc::POLLOUT;
            }
            if Instant::now() >= deadline {
                bail!("the desktop does not answer");
            }
            if unsafe { libc::poll(&mut p, 1, QUIET.as_millis() as i32) } == 0 {
                if done >= PREPARED && nudges.end < PREPARED {
                    let mut out = Vec::new();
                    put(&mut out, 1, 0, &[nudges.end]);
                    nudges.end += 1;
                    q.push(out, vec![]);
                }
                continue;
            }
            let Some((b, _)) = receive(s.as_raw_fd())? else { continue };
            if b.is_empty() {
                bail!("the desktop closed the connection");
            }
            buf.extend(b);
            let mut finished = false;
            for (id, op, args) in split(&mut buf)? {
                if id == 1 && op == 0 {
                    bail!("the desktop refused: {}", Args(&args).string(2).0);
                }
                finished |= id == 1 && op == 1 && Args(&args).u(0) == done;
                each(id, op, Args(&args));
            }
            if finished {
                return Ok(());
            }
        }
    };
    // (few enough at once for the answers to fit in KWin's buffer)
    for first in (2..PREPARED).step_by(128) {
        let last = (first + 128).min(PREPARED) - 1;
        let mut out = Vec::new();
        (first..=last).for_each(|id| put(&mut out, 1, 0, &[id]));
        ask(out, vec![], last, &mut |_, _, _| {})?;
    }
    let registry = PREPARED;
    let mut out = Vec::new();
    put(&mut out, 1, 1, &[registry]);
    put(&mut out, 1, 0, &[PREPARED + 1]);
    let mut found: HashMap<String, (u32, u32)> = HashMap::new();
    ask(out, vec![], PREPARED + 1, &mut |id, op, a| {
        if id == registry && op == 0 {
            let (name, next) = a.string(1);
            found.insert(name, (a.u(0), a.u(next)));
        }
    })?;
    let mut out = Vec::new();
    let mut next = PREPARED + 1;
    let mut bind = |name: &str, version: u32| -> u32 {
        let Some(&(number, has)) = found.get(name) else { return 0 };
        let mut args = number.to_ne_bytes().to_vec();
        args.extend(string_arg(name));
        args.extend(version.min(has).to_ne_bytes());
        args.extend(next.to_ne_bytes());
        put_bytes(&mut out, registry, 0, &args);
        next += 1;
        next - 1
    };
    let mut g = Globals {
        compositor: bind("wl_compositor", 4),
        subcompositor: bind("wl_subcompositor", 1),
        pool: 0,
        viewporter: bind("wp_viewporter", 1),
        fractional: bind("wp_fractional_scale_manager_v1", 1),
        cursor: bind("wp_cursor_shape_manager_v1", 1),
        icons: bind("xdg_toplevel_icon_manager_v1", 1),
    };
    let shm = bind("wl_shm", 1);
    if g.compositor == 0 || g.subcompositor == 0 || shm == 0 {
        bail!("the desktop can't show it");
    }
    g.pool = next;
    put(&mut out, shm, 0, &[g.pool, POOL as u32]);
    put(&mut out, 1, 0, &[next + 1]);
    ask(out, vec![memory.fd.try_clone()?], next + 1, &mut |_, _, _| {})?;
    Ok((s, g, next + 1))
}

// ---------------------------------------------------------------------------------------
// The connection

/// The parts of a desktop that Android is told of: those its hwcomposer has a use for (all that are in it, so a new
/// one may need more), and no others. Desktops have many that are not for a game's window.
const OFFERED: [&str; 19] = [
    "wl_compositor", "wl_subcompositor", "wl_shm", "wl_seat", "wl_output", "wl_data_device_manager", "wl_shell", "xdg_wm_base", "gtk_shell1",
    "mir_shell_v1", "android_wlegl", "wp_viewporter", "wp_presentation", "wp_fractional_scale_manager_v1", "zwp_linux_dmabuf_v1",
    "zwp_pointer_constraints_v1", "zwp_relative_pointer_manager_v1", "zwp_tablet_manager_v2", "zwp_idle_inhibit_manager_v1",
];

fn withheld(interface: &str) -> bool {
    !OFFERED.contains(&interface)
}

/// Android's objects that matter here.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Registry,
    Compositor,
    Subcompositor,
    WmBase,
    Seat,
    Pointer { seat: u32 },
    Touch { seat: u32 },
    Keyboard,
    XdgSurface { surface: u32 },
    Toplevel { xdg: u32 },
    DataManager,
    DataDevice,
    /// What the player copied, where the game may know of it.
    Offer,
    /// Something offered to the game that it isn't told of.
    Hidden,
    TabletManager,
    TabletSeat,
    TabletTool,
}

#[derive(Clone, Copy, PartialEq, Default, Debug)]
struct Mode {
    fullscreen: bool,
    maximized: bool,
    active: bool,
}

struct Slot {
    buffer: u32,
    size: (i32, i32),
    busy: bool,
}

/// One of the menu's layers.
struct Sheet {
    surface: u32,
    sub: u32,
    viewport: u32,
    slots: [Slot; SHEET_SLOTS],
    /// Where its pictures are in our memory.
    at: usize,
    room: usize,
    dirty: bool,
    /// Its place, size and how much of it lets the game through.
    drawn: Option<(i32, i32, i32, u32, u32)>,
}

impl Sheet {
    /// Everything of it but the surface itself, which stays for the next time.
    fn clear(&mut self, memory: &Memory, out: &mut Vec<u8>) {
        for s in self.slots.iter_mut().filter(|s| s.buffer != 0) {
            put(out, s.buffer, 0, &[]);
            *s = Slot { buffer: 0, size: (0, 0), busy: false };
        }
        memory.forget(self.at, self.room * SHEET_SLOTS);
    }
}

struct Bar {
    package: String,
    menu: Option<Menu>,
    sheets: Vec<Sheet>,
    toplevel: u32,
    xdg: u32,
    parent: u32,
    /// Everything of the game's the pointer can be over: the window's surface and its layers.
    layers: HashSet<u32>,
    surface: u32,
    sub: u32,
    viewport: u32,
    fractional: u32,
    place: usize,
    slots: [Slot; SLOTS],
    icon: Option<(u32, u32)>,
    art: Option<Art>,
    /// As the desktop last said, and as Android has taken in.
    next: Mode,
    mode: Mode,
    settled: bool,
    came: Instant,
    /// Whether the desktop has said yet what state it is in.
    told: bool,
    /// Whether the menu is told of the controllers.
    has_pads: bool,
    /// The game's part of the window.
    size: (i32, i32),
    window: Option<(i32, i32)>,
    scale: u32,
    shown: i32,
    open: bool,
    left: Option<Instant>,
    moved_at: Instant,
    look: Look,
    drawn: Option<(Look, i32, i32, u32)>,
}

#[derive(Clone, Copy)]
struct Press {
    button: Option<Button>,
    serial: u32,
    at: (i32, i32),
}

#[derive(Default, Clone, Copy)]
struct Pointer {
    /// The bar's surface it is over, or 0.
    bar: u32,
    /// The game's surface it is over, or 0, and how it got there.
    game: u32,
    serial: u32,
    at: (i32, i32),
    shape: u32,
    edge: u32,
    grabbed: bool,
    press: Option<Press>,
    clicked: Option<u32>,
}

#[derive(Default)]
struct Keyboard {
    /// The game's surface that has it, or 0.
    surface: u32,
    /// What the game knows to be held.
    held: HashSet<u32>,
    serial: u32,
    time: u32,
}

/// What the window of Android's hidden home screen goes by.
pub const HOME: &str = "pogue";

/// That window. Android learns the screen's size and scale from it, with a picture nobody can
/// see, and would then leave it there, black, until the game has a window.
struct Home {
    surface: u32,
    xdg: u32,
    pictures: u32,
    gone: bool,
}

impl Home {
    /// What goes on in place of this request. None: nothing.
    fn request<'a>(&mut self, id: u32, op: u32, args: &'a [u8]) -> Option<&'a [u8]> {
        const NOTHING: &[u8] = &[0; 12];
        match (id == self.surface, op) {
            (true, 1) => {
                self.pictures += 1;
                Some(if self.pictures > 1 { NOTHING } else { args })
            }
            // (the one that takes the window away is the last)
            (true, 6) => (!std::mem::replace(&mut self.gone, self.pictures > 1)).then_some(args),
            // An answer to what was said to the window before it went would be an error.
            (false, 4) if id == self.xdg => (!self.gone).then_some(args),
            _ => Some(args),
        }
    }
}

struct Conn {
    home: Option<Home>,
    keyboards: HashMap<u32, Keyboard>,
    /// Every finger on the game: on which surface, and where.
    fingers: HashMap<(u32, i32), (u32, (i32, i32))>,
    pads: Pads,
    /// Whether the controllers have something to say.
    pads_told: bool,
    /// What was last noted of whether a window of these is in front (controllers.rs).
    in_front: Option<bool>,
    setup: std::sync::Arc<Setup>,
    memory: Memory,
    g: Globals,
    next_id: u32,
    free: Vec<u32>,
    kinds: HashMap<u32, Kind>,
    bars: Vec<Bar>,
    pointers: HashMap<u32, Pointer>,
    /// Touches on the bar, and those that came down at the top of the game: (touch, finger).
    bar_touch: HashMap<(u32, i32), (u32, Press)>,
    swipes: HashSet<(u32, i32)>,
    /// Pens over the bar.
    elsewhere: HashSet<u32>,
    /// What the player copied last, before the game is told: its device and its offer.
    copied: Option<(u32, u32)>,
    screen: (i32, i32),
    screen_known: bool,
}

fn connection(client: UnixStream, setup: std::sync::Arc<Setup>) -> Result<()> {
    let memory = Memory::new()?;
    let (server, mut conn) = match prepare(&setup, &memory) {
        Ok((s, g, next_id)) => (
            s,
            Some(Conn {
                keyboards: HashMap::new(),
                fingers: HashMap::new(),
                pads: Pads::new("/dev/input", setup.whose.clone()),
                pads_told: false,
                in_front: None,
                setup,
                memory,
                g,
                next_id,
                free: vec![],
                kinds: HashMap::new(),
                home: None,
                bars: vec![],
                pointers: HashMap::new(),
                bar_touch: HashMap::new(),
                swipes: HashSet::new(),
                elsewhere: HashSet::new(),
                copied: None,
                screen: (1280, 720),
                screen_known: false,
            }),
        ),
        Err(e) => {
            // The game matters more than its bar.
            log::warn(&format!("no title bar: {e:#}"));
            (setup.connect()?, None)
        }
    };
    let ends = [client.as_raw_fd(), server.as_raw_fd()];
    let mut incoming = [Vec::new(), Vec::new()];
    let mut held: [Vec<OwnedFd>; 2] = [Vec::new(), Vec::new()];
    let mut queues = [Queue::default(), Queue::default()]; // to the client, to the server
    let mut asked: Option<Instant> = None;
    let mut nudged = false;
    loop {
        let mut fds: Vec<libc::pollfd> = ends.into_iter().chain(conn.iter().flat_map(|c| c.pad_fds())).map(poll_in).collect();
        for i in 0..2 {
            if queues[i].size > 0 {
                fds[i].events |= libc::POLLOUT;
            }
            // Not faster than the other side takes it.
            if queues[1 - i].size > 1 << 20 {
                fds[i].events &= !libc::POLLIN;
            }
        }
        let quiet = asked.map(|t| (t + QUIET).saturating_duration_since(Instant::now()));
        let wait = conn.as_ref().and_then(|c| [c.wait(), quiet].into_iter().flatten().min()).map_or(-1, |d| d.as_millis() as i32 + 1);
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, wait) } < 0 {
            continue;
        }
        if let Some(conn) = &mut conn {
            conn.pads_told = fds[2..].iter().any(|f| f.revents != 0);
        }
        for i in 0..2 {
            if fds[i].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) == 0 {
                continue;
            }
            let Some((bytes, files)) = receive(ends[i])? else { continue };
            if bytes.is_empty() {
                let _ = queues[1 - i].send(ends[1 - i]);
                return Ok(());
            }
            let Some(conn) = &mut conn else {
                queues[1 - i].push(bytes, files);
                continue;
            };
            asked = (i == 0).then(Instant::now);
            incoming[i].extend(bytes);
            let (mut to_client, mut to_server) = (Vec::new(), Vec::new());
            for (id, op, args) in split(&mut incoming[i])? {
                if i == 0 {
                    conn.request(id, op, &args, &mut to_server);
                } else {
                    conn.event(id, op, &args, &mut to_client, &mut to_server);
                }
            }
            // Files go along with their message or before it, never after. Nothing to pass on yet
            // means their message isn't whole yet. (None of our own messages carry any.)
            held[i].extend(files);
            if i == 1 && std::mem::take(&mut nudged) && !to_client.is_empty() {
                log::info("the desktop had held an answer back");
            }
            let passed = if i == 0 { &to_server } else { &to_client };
            let files = if passed.is_empty() { vec![] } else { std::mem::take(&mut held[i]) };
            let (to_client_files, to_server_files) = if i == 0 { (vec![], files) } else { (files, vec![]) };
            queues[0].push(to_client, to_client_files);
            queues[1].push(to_server, to_server_files);
        }
        if let Some(conn) = &mut conn {
            let (mut to_client, mut to_server) = (Vec::new(), Vec::new());
            conn.tick(&mut to_server);
            conn.note_front();
            conn.run_menus(&mut to_client, &mut to_server);
            conn.tell_copied(&mut to_client);
            if asked.is_some_and(|t| t.elapsed() >= QUIET) {
                asked = None;
                let id = conn.id();
                put(&mut to_server, 1, 0, &[id]);
                nudged = true;
            }
            queues[0].push(to_client, vec![]);
            queues[1].push(to_server, vec![]);
        }
        for i in 0..2 {
            queues[i].send(ends[i])?;
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        if self.in_front.is_some() {
            self.setup.whose.say(None);
        }
    }
}

/// Steam's game mode has no windows, so no title bar either.
pub fn game_mode() -> bool {
    pogue_overlay::settings::in_gamescope(|name| std::env::var(name).ok())
}

fn new_id(free: &mut Vec<u32>, next: &mut u32) -> u32 {
    free.pop().unwrap_or_else(|| {
        *next += 1;
        *next - 1
    })
}

/// One number for a finger of any touch screen.
fn finger_id(touch: u32, finger: i32) -> u64 {
    (touch as u64) << 32 | finger as u32 as u64
}

impl Conn {
    fn id(&mut self) -> u32 {
        new_id(&mut self.free, &mut self.next_id)
    }

    fn bar_of(&mut self, toplevel: u32) -> Option<&mut Bar> {
        self.bars.iter_mut().find(|b| b.toplevel == toplevel)
    }

    // -----------------------------------------------------------------------------------
    // What Android asks of the desktop

    fn request(&mut self, id: u32, op: u32, args: &[u8], out: &mut Vec<u8>) {
        let Some(args) = self.home.as_mut().map_or(Some(args), |h| h.request(id, op, args)) else { return };
        if op == 0 && self.home.as_ref().is_some_and(|h| h.surface == id) {
            self.home = None;
        }
        let a = Args(args);
        let kind = if id == 1 {
            if op == 1 {
                self.kinds.insert(a.u(0), Kind::Registry);
            }
            None
        } else {
            self.kinds.get(&id).copied()
        };
        match (kind, op) {
            (Some(Kind::Registry), 0) => {
                let (name, next) = a.string(1);
                if withheld(&name) {
                    log::warn(&format!("Android asked for {name}, which it isn't offered"));
                    return;
                }
                let kind = match name.as_str() {
                    "wl_compositor" => Kind::Compositor,
                    "wl_subcompositor" => Kind::Subcompositor,
                    "xdg_wm_base" => Kind::WmBase,
                    "wl_seat" => Kind::Seat,
                    "wl_data_device_manager" => Kind::DataManager,
                    "zwp_tablet_manager_v2" => Kind::TabletManager,
                    _ => {
                        self.kinds.remove(&a.u(next + 1));
                        return put_bytes(out, id, op, args);
                    }
                };
                self.kinds.insert(a.u(next + 1), kind);
            }
            (Some(Kind::WmBase), 2) => {
                self.kinds.insert(a.u(0), Kind::XdgSurface { surface: a.u(1) });
            }
            (Some(Kind::XdgSurface { .. }), 1) => {
                self.kinds.insert(a.u(0), Kind::Toplevel { xdg: id });
            }
            (Some(Kind::Seat), 0) => {
                let pointer = a.u(0);
                self.kinds.insert(pointer, Kind::Pointer { seat: id });
                put_bytes(out, id, op, args);
                let mut p = Pointer::default();
                if self.g.cursor != 0 {
                    p.shape = self.id();
                    put(out, self.g.cursor, 1, &[p.shape, pointer]);
                }
                self.pointers.insert(pointer, p);
                return;
            }
            (Some(Kind::Pointer { .. }), 1) => {
                if let Some(p) = self.pointers.remove(&id).filter(|p| p.shape != 0) {
                    put(out, p.shape, 0, &[]);
                }
            }
            (Some(Kind::Seat), 1) => {
                self.kinds.insert(a.u(0), Kind::Keyboard);
                self.keyboards.insert(a.u(0), Keyboard::default());
            }
            (Some(Kind::Keyboard), 0) => {
                self.keyboards.remove(&id);
            }
            (Some(Kind::Seat), 2) => {
                self.kinds.insert(a.u(0), Kind::Touch { seat: id });
            }
            (Some(Kind::DataManager), 1) => {
                self.kinds.insert(a.u(0), Kind::DataDevice);
            }
            // Dragging something out, and copying
            (Some(Kind::DataDevice), 0 | 1) if !self.clipboard() => return,
            (Some(Kind::TabletManager), 0) => {
                self.kinds.insert(a.u(0), Kind::TabletSeat);
            }
            // A new layer of the game goes on top: the bar has to be above it.
            (Some(Kind::Subcompositor), 1) => {
                put_bytes(out, id, op, args);
                if let Some(b) = self.bars.iter_mut().find(|b| b.parent == a.u(2)) {
                    b.layers.insert(a.u(1));
                    let mut under = a.u(1);
                    for (sub, surface) in b.sheets.iter().map(|s| (s.sub, s.surface)).chain([(b.sub, b.surface)]) {
                        put(out, sub, 2, &[under]);
                        under = surface;
                    }
                }
                return;
            }
            (Some(Kind::Toplevel { xdg }), _) => return self.toplevel_request(id, xdg, op, args, out),
            (Some(Kind::XdgSurface { .. }), 3) => {
                if let Some(b) = self.bars.iter().find(|b| b.xdg == id && !b.next.fullscreen) {
                    return put(out, id, op, &[a.u(0), (a.i(1) - b.above()) as u32, a.u(2), (a.i(3) + b.above()) as u32]);
                }
            }
            (Some(Kind::XdgSurface { .. }), 4) => {
                put_bytes(out, id, op, args);
                if let Some(i) = self.bars.iter().position(|b| b.xdg == id) {
                    self.settle(i, out);
                }
                return;
            }
            _ => {}
        }
        put_bytes(out, id, op, args);
    }

    fn toplevel_request(&mut self, id: u32, xdg: u32, op: u32, args: &[u8], out: &mut Vec<u8>) {
        match op {
            0 => {
                // The bar goes before the window it is on.
                if let Some(i) = self.bars.iter().position(|b| b.toplevel == id) {
                    self.remove_bar(i, out);
                }
                put_bytes(out, id, op, args);
            }
            3 => {
                let (app, _) = Args(args).string(0);
                let Some(package) = app.strip_prefix("waydroid.").filter(|p| !p.is_empty()).map(String::from) else {
                    if let Some(Kind::XdgSurface { surface }) = self.kinds.get(&xdg).copied() {
                        self.home = Some(Home { surface, xdg, pictures: 0, gone: false });
                    }
                    return put_bytes(out, id, op, &string_arg(HOME));
                };
                put_bytes(out, id, op, &string_arg(&package));
                let Some(Kind::XdgSurface { surface }) = self.kinds.get(&xdg).copied() else { return };
                if self.bar_of(id).is_none() {
                    self.add_bar(id, xdg, surface, &package, out);
                }
            }
            // Android always asks for a maximised window, before it says whose it is. Full screen
            // instead; `add_bar` takes that back for a player who wants a window.
            9 => {
                put(out, id, 11, &[0]);
            }
            _ => put_bytes(out, id, op, args),
        }
    }

    fn add_bar(&mut self, toplevel: u32, xdg: u32, parent: u32, package: &str, out: &mut Vec<u8>) {
        let Some(place) = (0..MAX_BARS).find(|p| self.bars.iter().all(|b| b.place != *p)) else { return };
        let art = std::fs::read(self.setup.paths.icons().join(format!("{package}.bar"))).ok().and_then(|b| Art::read(&b));
        let show = self.setup.show();
        let menu = show.menu.then(|| Menu::new(&self.setup.paths, package)).flatten();
        let sheets = if menu.is_some() { self.add_sheets(place, parent, out) } else { vec![] };
        let (surface, sub) = (self.id(), self.id());
        put(out, self.g.compositor, 0, &[surface]);
        put(out, self.g.subcompositor, 1, &[sub, surface, parent]);
        put(out, sub, 5, &[]);
        let mut viewport = 0;
        let mut fractional = 0;
        if self.g.viewporter != 0 {
            viewport = self.id();
            put(out, self.g.viewporter, 1, &[viewport, surface]);
            if self.g.fractional != 0 {
                fractional = self.id();
                put(out, self.g.fractional, 1, &[fractional, surface]);
            }
        }
        let mut icon = None;
        if let Some(i) = art.as_ref().map(|a| &a.icon).filter(|i| self.g.icons != 0 && i.pixels.len() <= ICON_ROOM) {
            let at = SLOT * SLOTS * MAX_BARS + ICON_ROOM * place;
            self.memory.part(at, i.pixels.len()).copy_from_slice(&i.pixels);
            let (buffer, object, size) = (self.id(), self.id(), i.size as u32);
            put(out, self.g.pool, 0, &[buffer, at as u32, size, size, size * 4, 0]);
            put(out, self.g.icons, 1, &[object]);
            put(out, object, 2, &[buffer, 1]);
            put(out, self.g.icons, 2, &[toplevel, object]);
            icon = Some((buffer, object));
        }
        put(out, toplevel, if show.windowed { 12 } else { 11 }, if show.windowed { &[] } else { &[0] });
        let start = Mode { fullscreen: !show.windowed, maximized: false, active: true };
        self.bars.push(Bar {
            package: package.into(),
            toplevel,
            xdg,
            parent,
            layers: HashSet::from([parent]),
            surface,
            sub,
            viewport,
            fractional,
            place,
            slots: std::array::from_fn(|_| Slot { buffer: 0, size: (0, 0), busy: false }),
            icon,
            art,
            next: start,
            mode: start,
            settled: false,
            came: Instant::now(),
            told: false,
            has_pads: false,
            size: (0, 0),
            window: None,
            scale: 120,
            shown: 0,
            open: false,
            left: None,
            moved_at: Instant::now(),
            look: Look { dark: self.setup.dark(), menu: menu.is_some(), ..Look::default() },
            menu,
            sheets,
            drawn: None,
        });
    }

    fn remove_bar(&mut self, i: usize, out: &mut Vec<u8>) {
        let b = self.bars.remove(i);
        for id in [b.fractional, b.viewport, b.sub, b.surface].into_iter().filter(|i| *i != 0) {
            put(out, id, 0, &[]);
        }
        if let Some((buffer, object)) = b.icon {
            put(out, object, 0, &[]);
            put(out, buffer, 0, &[]);
        }
        for s in b.slots.iter().filter(|s| s.buffer != 0) {
            put(out, s.buffer, 0, &[]);
        }
        for mut s in b.sheets {
            for id in [s.viewport, s.sub, s.surface].into_iter().filter(|i| *i != 0) {
                put(out, id, 0, &[]);
            }
            s.clear(&self.memory, out);
        }
        for p in self.pointers.values_mut().filter(|p| p.bar == b.surface || b.layers.contains(&p.game)) {
            *p = Pointer { shape: p.shape, ..Pointer::default() };
        }
        self.bar_touch.retain(|_, (s, _)| *s != b.surface);
    }

    /// Android has taken in the window's new size and state.
    fn settle(&mut self, i: usize, out: &mut Vec<u8>) {
        let b = &mut self.bars[i];
        let first = !b.settled;
        let moved = b.mode.fullscreen != b.next.fullscreen;
        if moved || b.mode.maximized != b.next.maximized {
            // (the pointer is elsewhere on it now, or no longer over it)
            (b.look.hot, b.look.pressed) = (None, None);
        }
        b.mode = b.next;
        b.settled = true;
        b.look.inactive = !b.mode.active;
        b.look.restore = b.mode.fullscreen || b.mode.maximized;
        if b.mode.fullscreen {
            if moved {
                (b.shown, b.open) = (0, false);
            }
        } else {
            (b.shown, b.open) = (HEIGHT, true);
        }
        if first || moved {
            put(out, b.sub, 1, &[0, -b.above() as u32]);
        }
        self.draw(i, out);
        if moved && !first {
            // Its place changes with the window's surface, which Android may not touch now.
            put(out, self.bars[i].parent, 6, &[]);
        }
    }

    // -----------------------------------------------------------------------------------
    // What the desktop tells Android

    fn event(&mut self, id: u32, op: u32, args: &[u8], client: &mut Vec<u8>, out: &mut Vec<u8>) {
        let a = Args(args);
        if id == 1 && op == 1 {
            let gone = a.u(0);
            if (OURS..SERVER_IDS).contains(&gone) {
                self.free.push(gone);
                return;
            }
            self.kinds.remove(&gone);
            for b in self.bars.iter_mut().filter(|b| b.parent != gone) {
                b.layers.remove(&gone);
            }
        } else if (OURS..SERVER_IDS).contains(&id) {
            return self.own_event(id, op, a, out);
        } else if let Some(kind) = self.kinds.get(&id).copied() {
            match kind {
                Kind::Registry if op == 0 && withheld(&a.string(1).0) => return,
                Kind::Toplevel { .. } => return self.toplevel_event(id, op, args, client),
                Kind::Pointer { seat } => {
                    if !self.pointer_event(id, seat, op, a, client, out) {
                        return;
                    }
                }
                Kind::Touch { seat } => {
                    if !self.touch_event(id, seat, op, a, out) {
                        return;
                    }
                }
                Kind::Keyboard => {
                    if !self.keyboard_event(id, op, a) {
                        return;
                    }
                }
                Kind::TabletSeat if op == 1 => {
                    self.kinds.insert(a.u(0), Kind::TabletTool);
                }
                // (the number may have been a hidden offer's)
                Kind::TabletSeat => {
                    self.kinds.remove(&a.u(0));
                }
                // What the player copies elsewhere is none of the game's business, unless it was allowed: it could
                // be a password. What is dragged never is.
                Kind::DataDevice => {
                    match op {
                        // (Before there is a game, it is only kept back: some desktops tell of it just once.)
                        0 if self.bars.is_empty() || self.clipboard() => {
                            self.kinds.insert(a.u(0), Kind::Offer);
                            put_bytes(client, id, op, args);
                        }
                        0 => {
                            self.kinds.insert(a.u(0), Kind::Hidden);
                            put(out, a.u(0), 2, &[]);
                        }
                        5 if a.u(0) == 0 || self.kinds.get(&a.u(0)) == Some(&Kind::Offer) => self.copied = Some((id, a.u(0))),
                        _ => {}
                    }
                    return;
                }
                Kind::Hidden => return,
                // A pen over the bar.
                Kind::TabletTool => {
                    if op == 6 && (OURS..SERVER_IDS).contains(&a.u(2)) {
                        self.elsewhere.insert(id);
                    }
                    if op >= 6 && self.elsewhere.contains(&id) {
                        // Its leaving comes with a frame, which harms nobody.
                        if op == 7 {
                            self.elsewhere.remove(&id);
                        }
                        return;
                    }
                }
                _ => {}
            }
        }
        put_bytes(client, id, op, args);
    }

    fn own_event(&mut self, id: u32, op: u32, a: Args, out: &mut Vec<u8>) {
        for i in 0..self.bars.len() {
            let b = &mut self.bars[i];
            if id == b.fractional && op == 0 && a.u(0) != 0 {
                b.scale = a.u(0);
                return self.draw(i, out);
            }
            if let Some(s) = b.slots.iter_mut().find(|s| s.buffer == id) {
                s.busy = false;
                return self.draw(i, out);
            }
            // (the menu is drawn at every turn)
            if let Some(s) = b.sheets.iter_mut().flat_map(|s| &mut s.slots).find(|s| s.buffer == id) {
                s.busy = false;
                return;
            }
        }
    }

    fn toplevel_event(&mut self, id: u32, op: u32, args: &[u8], client: &mut Vec<u8>) {
        let a = Args(args);
        match op {
            0 => {
                let (mut w, mut h) = (a.i(0), a.i(1));
                let states = a.bytes(2).0;
                let has = |s: u32| states.chunks_exact(4).any(|c| c == s.to_ne_bytes());
                let mode = Mode { fullscreen: has(2), maximized: has(1), active: has(4) };
                let (screen, setup) = (self.screen, self.setup.clone());
                match self.bar_of(id) {
                    Some(b) => {
                        b.next = mode;
                        b.told = true;
                        if !mode.fullscreen {
                            // No size: it is ours to choose.
                            let choice = b.window.unwrap_or(first_window(screen));
                            w = if w > 0 { w } else { choice.0 };
                            h = if h > 0 { h - b.above() } else { choice.1 };
                            (w, h) = (w.max(320), h.max(180));
                            if !mode.maximized {
                                b.window = Some((w, h));
                            }
                        }
                        if w > 0 && h > 0 {
                            b.size = (w, h);
                        }
                    }
                    None if w > 0 && h > 0 => {
                        // (only the first is the screen's: later ones follow from our answer to it)
                        if !self.screen_known || !setup.show().windowed {
                            (self.screen, self.screen_known) = ((w, h), true);
                        }
                        // (this first one, the hidden home screen's, sets the size Android draws at)
                    }
                    None => {}
                }
                let mut changed = args.to_vec();
                changed[0..4].copy_from_slice(&w.to_ne_bytes());
                changed[4..8].copy_from_slice(&h.to_ne_bytes());
                put_bytes(client, id, op, &changed);
            }
            1 => self.close(),
            _ => put_bytes(client, id, op, args),
        }
    }

    /// Whether the game may have this event.
    fn pointer_event(&mut self, id: u32, seat: u32, op: u32, a: Args, client: &mut Vec<u8>, out: &mut Vec<u8>) -> bool {
        let Some(mut p) = self.pointers.get(&id).copied() else { return true };
        let mut game = true;
        match op {
            0 => {
                p.serial = a.u(0);
                p.at = (a.fixed(2), a.fixed(3));
                p.edge = 0;
                if let Some(i) = self.bars.iter().position(|b| b.surface == a.u(1)) {
                    (p.bar, p.game) = (a.u(1), 0);
                    game = false;
                    self.shape(&p, 1, out);
                    self.bars[i].left = None;
                    self.hover(i, Some(p.at), out);
                } else {
                    (p.bar, p.game) = (0, a.u(1));
                    self.reached_top(&p, out);
                    if self.menu_pointer(&p) {
                        game = false;
                        self.shape(&p, 1, out);
                    }
                }
            }
            1 => {
                if p.bar != 0 && p.bar == a.u(1) {
                    game = false;
                    if let Some(i) = self.bars.iter().position(|b| b.surface == p.bar) {
                        self.bars[i].left = Some(Instant::now());
                        self.bars[i].look.pressed = None;
                        self.hover(i, None, out);
                    }
                } else if let Some((m, _)) = self.menu_on(p.game) {
                    m.overlay.pointer_left();
                    game = !m.overlay.has_input();
                }
                p = Pointer { shape: p.shape, ..Pointer::default() };
            }
            2 => {
                p.at = (a.fixed(1), a.fixed(2));
                if p.bar != 0 {
                    game = false;
                    self.bar_motion(&mut p, seat, out);
                } else {
                    self.reached_top(&p, out);
                    if self.menu_pointer(&p) {
                        game = false;
                    } else if !p.grabbed {
                        self.edges(id, &mut p, client, out);
                    }
                }
            }
            3 => {
                let (serial, time, left, down) = (a.u(0), a.u(1), a.u(2) == LEFT_BUTTON, a.u(3) == 1);
                if p.bar != 0 {
                    game = false;
                    if left {
                        self.bar_button(&mut p, serial, time, down, out);
                    }
                } else if self.menu_button(&p, a.u(2), down) {
                    game = false;
                } else if left && down && p.edge != 0 {
                    game = false;
                    if let Some(b) = self.bars.iter().find(|b| b.layers.contains(&p.game)) {
                        put(out, b.toplevel, 6, &[seat, serial, p.edge]);
                    }
                } else {
                    p.grabbed = down;
                }
            }
            5 => {}
            _ => {
                game = p.bar == 0;
                if let Some((m, _)) = self.menu_on(p.game).filter(|(m, _)| m.overlay.has_input()) {
                    game = false;
                    // (upright, and how far: about 10 for a notch)
                    if op == 4 && a.u(1) == 0 {
                        m.wheel(a.i(2) as f32 / 256.0);
                    }
                }
            }
        }
        self.pointers.insert(id, p);
        game
    }

    fn shape(&self, p: &Pointer, shape: u32, out: &mut Vec<u8>) {
        if p.shape != 0 {
            put(out, p.shape, 1, &[p.serial, shape]);
        }
    }

    /// The edges of a window resize it. The desktop has no frame there to do so.
    fn edges(&mut self, id: u32, p: &mut Pointer, client: &mut Vec<u8>, out: &mut Vec<u8>) {
        let Some(b) = self.bars.iter().find(|b| b.layers.contains(&p.game)) else { return };
        let mut edge = 0;
        if !b.mode.fullscreen && !b.mode.maximized {
            // (xdg_toplevel's edges: 2 bottom, 4 left, 8 right)
            edge |= if p.at.1 >= b.size.1 - EDGE { 2 } else { 0 };
            edge |= if p.at.0 < EDGE { 4 } else if p.at.0 >= b.size.0 - EDGE { 8 } else { 0 };
        }
        if edge == p.edge {
            return;
        }
        if edge == 0 {
            // The game's own pointer again: it is set when the pointer comes in.
            let at = [p.at.0 as u32 * 256, p.at.1 as u32 * 256];
            put(client, id, 1, &[p.serial, p.game]);
            put(client, id, 0, &[p.serial, p.game, at[0], at[1]]);
        } else {
            let shape = match edge {
                2 => 22,
                4 => 25,
                8 => 18,
                6 => 24,
                _ => 23,
            };
            self.shape(p, shape, out);
        }
        p.edge = edge;
    }

    /// The pointer at the top of a full screen game brings the bar down.
    fn reached_top(&mut self, p: &Pointer, out: &mut Vec<u8>) {
        if p.at.1 < ZONE && !p.grabbed {
            if let Some(i) = self.bars.iter().position(|b| b.mode.fullscreen && b.layers.contains(&p.game)) {
                self.open(i, out);
            }
        }
    }

    fn open(&mut self, i: usize, out: &mut Vec<u8>) {
        if game_mode() {
            return;
        }
        let b = &mut self.bars[i];
        if !b.open {
            b.open = true;
            b.shown = STEP;
            // Unless the pointer comes onto it, it goes again.
            b.left = Some(Instant::now());
            self.draw(i, out);
        }
    }

    fn hover(&mut self, i: usize, at: Option<(i32, i32)>, out: &mut Vec<u8>) {
        let b = &mut self.bars[i];
        let hot = at.and_then(|(x, y)| bar_draw::button_at(x, y, b.size.0, b.look.menu));
        if b.look.hot != hot || b.look != b.drawn.map_or(Look::default(), |d| d.0) {
            b.look.hot = hot;
            self.draw(i, out);
        }
    }

    fn bar_motion(&mut self, p: &mut Pointer, seat: u32, out: &mut Vec<u8>) {
        let Some(i) = self.bars.iter().position(|b| b.surface == p.bar) else { return };
        if let Some(press) = p.press.filter(|press| press.button.is_none()) {
            if (p.at.0 - press.at.0).abs() > DRAG || (p.at.1 - press.at.1).abs() > DRAG {
                p.press = None;
                self.drag(i, seat, press.serial, out);
            }
            return;
        }
        self.hover(i, Some(p.at), out);
    }

    /// The title moves the window. In full screen or maximised it becomes a window first.
    fn drag(&mut self, i: usize, seat: u32, serial: u32, out: &mut Vec<u8>) {
        let b = &self.bars[i];
        if b.mode.fullscreen {
            put(out, b.toplevel, 12, &[]);
        }
        put(out, b.toplevel, 5, &[seat, serial]);
    }

    fn bar_button(&mut self, p: &mut Pointer, serial: u32, time: u32, down: bool, out: &mut Vec<u8>) {
        let Some(i) = self.bars.iter().position(|b| b.surface == p.bar) else { return };
        let on = bar_draw::button_at(p.at.0, p.at.1, self.bars[i].size.0, self.bars[i].look.menu);
        if down {
            p.press = Some(Press { button: on, serial, at: p.at });
            self.bars[i].look.pressed = on;
            self.hover(i, Some(p.at), out);
            if on.is_none() {
                if p.clicked.is_some_and(|t| time.wrapping_sub(t) < DOUBLE_CLICK) {
                    (p.press, p.clicked) = (None, None);
                    self.press(i, Button::Fullscreen, true, out);
                } else {
                    p.clicked = Some(time);
                }
            }
        } else {
            let press = p.press.take();
            self.bars[i].look.pressed = None;
            self.hover(i, Some(p.at), out);
            if let Some(button) = on.filter(|b| press.is_some_and(|p| p.button == Some(*b))) {
                self.press(i, button, false, out);
            }
        }
    }

    fn press(&mut self, i: usize, button: Button, title: bool, out: &mut Vec<u8>) {
        let b = &mut self.bars[i];
        match button {
            Button::Menu => {
                if let Some(m) = &mut b.menu {
                    if m.overlay.has_input() { m.overlay.close() } else { m.overlay.open() }
                }
            }
            Button::Minimize => {
                put(out, b.toplevel, 13, &[]);
                if b.mode.fullscreen {
                    (b.open, b.left) = (false, None);
                }
            }
            Button::Fullscreen => {
                let op = match b.mode {
                    Mode { fullscreen: true, .. } => 12,
                    Mode { maximized: true, .. } => 10,
                    // A double click on the title maximises, as everywhere.
                    _ if title => 9,
                    _ => 11,
                };
                put(out, b.toplevel, op, if op == 11 { &[0] } else { &[] });
            }
            Button::Close => self.close(),
        }
    }

    /// Whether the game may have this event.
    fn touch_event(&mut self, id: u32, seat: u32, op: u32, a: Args, out: &mut Vec<u8>) -> bool {
        match op {
            0 => {
                let (surface, finger, at) = (a.u(2), a.i(3), (a.fixed(4), a.fixed(5)));
                if let Some(i) = self.bars.iter().position(|b| b.surface == surface) {
                    let button = bar_draw::button_at(at.0, at.1, self.bars[i].size.0, self.bars[i].look.menu);
                    self.bar_touch.insert((id, finger), (surface, Press { button, serial: a.u(0), at }));
                    self.bars[i].left = None;
                    self.bars[i].look.pressed = button;
                    self.hover(i, Some(at), out);
                    return false;
                }
                if at.1 < ZONE * 2 && self.bars.iter().any(|b| b.mode.fullscreen && b.layers.contains(&surface)) {
                    self.swipes.insert((id, finger));
                }
                self.fingers.insert((id, finger), (surface, at));
                if let Some((m, scale)) = self.menu_on(surface) {
                    return !m.overlay.finger_down(finger_id(id, finger), at.0 as f32 * scale, at.1 as f32 * scale);
                }
            }
            1 => {
                let key = (id, a.i(2));
                self.swipes.remove(&key);
                if let Some((surface, press)) = self.bar_touch.remove(&key) {
                    if let Some(i) = self.bars.iter().position(|b| b.surface == surface) {
                        let on = self.bars[i].look.hot;
                        self.bars[i].left = Some(Instant::now());
                        self.bars[i].look.pressed = None;
                        self.hover(i, None, out);
                        if let Some(button) = on.filter(|b| press.button == Some(*b)) {
                            self.press(i, button, false, out);
                        }
                    }
                    return false;
                }
                if let Some((surface, at)) = self.fingers.remove(&key) {
                    if let Some((m, scale)) = self.menu_on(surface) {
                        return !m.overlay.finger_up(finger_id(key.0, key.1), at.0 as f32 * scale, at.1 as f32 * scale, false);
                    }
                }
            }
            2 => {
                let (key, at) = ((id, a.i(1)), (a.fixed(2), a.fixed(3)));
                if self.swipes.contains(&key) && at.1 > HEIGHT {
                    self.swipes.remove(&key);
                    if let Some(i) = self.bars.iter().position(|b| b.mode.fullscreen) {
                        self.open(i, out);
                        // Long enough to reach for a button.
                        self.bars[i].left = Some(Instant::now() + Duration::from_secs(2));
                    }
                }
                if let Some((surface, press)) = self.bar_touch.get(&key).copied() {
                    if let Some(i) = self.bars.iter().position(|b| b.surface == surface) {
                        if press.button.is_some() {
                            self.hover(i, Some(at), out);
                        } else if (at.0 - press.at.0).abs() > DRAG * 2 || (at.1 - press.at.1).abs() > DRAG * 2 {
                            self.bar_touch.insert(key, (surface, Press { at: (i32::MIN / 2, 0), ..press }));
                            if press.at.0 >= 0 {
                                self.drag(i, seat, press.serial, out);
                            }
                        }
                    }
                    return false;
                }
                if let Some(finger) = self.fingers.get_mut(&key) {
                    finger.1 = at;
                    let surface = finger.0;
                    if let Some((m, scale)) = self.menu_on(surface) {
                        return !m.overlay.finger_moved(finger_id(key.0, key.1), at.0 as f32 * scale, at.1 as f32 * scale);
                    }
                }
            }
            4 => {
                for (key, (surface, at)) in std::mem::take(&mut self.fingers) {
                    if let Some((m, scale)) = self.menu_on(surface) {
                        m.overlay.finger_up(finger_id(key.0, key.1), at.0 as f32 * scale, at.1 as f32 * scale, true);
                    }
                }
                self.swipes.clear();
                self.bar_touch.clear();
            }
            5 | 6 => {
                let key = (id, a.i(0));
                let surface = self.fingers.get(&key).map_or(0, |f| f.0);
                return !self.bar_touch.contains_key(&key) && self.menu_on(surface).is_none_or(|(m, _)| !m.overlay.has_input());
            }
            _ => {}
        }
        true
    }

    /// Ends the game as the home button would, so that it can save. `launch` sees that and
    /// stops Android.
    fn close(&mut self) {
        for m in self.bars.iter_mut().filter_map(|b| b.menu.as_mut()) {
            // A paused game couldn't.
            m.act(&Action::Quit(true));
        }
        let paths = self.setup.paths.clone();
        std::thread::spawn(move || {
            let since = Android::uptime_ms();
            let left = Android::attach(&paths).and_then(|a| a.go_home_until(Instant::now() + CLOSING));
            // (`launch` sees to the rest, also when Android said yes and nothing came of it)
            let _ = crate::sys::replace(&paths.closing(), since.to_string().as_bytes());
            if let Err(e) = left {
                log::warn(&format!("closing the game: {e:#}"));
                let _ = container::stop(&paths);
            }
        });
    }

    // -----------------------------------------------------------------------------------
    // Drawing

    /// How long until `tick` has something to do.
    fn wait(&self) -> Option<Duration> {
        let pads = self.has_menu().then(|| self.pads.wait());
        self.bars.iter().flat_map(|b| [b.wait(), b.arrives(), b.menu.as_ref().and_then(|m| m.wait())]).chain(pads).flatten().min()
    }

    /// Tells Pogue's other programs whether a window of this Android is in front.
    fn note_front(&mut self) {
        let places: Vec<_> = self.bars.iter().map(Bar::in_front).collect();
        let now = if places.contains(&Some(true)) {
            Some(true)
        } else if places.contains(&Some(false)) {
            Some(false)
        } else {
            self.in_front.filter(|_| !places.is_empty())
        };
        if now != self.in_front {
            self.in_front = now;
            self.setup.whose.say(now);
        }
    }

    /// Whether the game may use the player's clipboard (access.rs).
    fn clipboard(&self) -> bool {
        !self.bars.is_empty() && Settings::load(&self.setup.paths).is_ok_and(|s| self.bars.iter().all(|b| s.may(Private::Clipboard, &b.package)))
    }

    /// The game hears of what was copied once it is there, if it may.
    fn tell_copied(&mut self, to_client: &mut Vec<u8>) {
        if self.copied.is_some() && self.clipboard() {
            if let Some((device, offer)) = self.copied.take() {
                put(to_client, device, 5, &[offer]);
            }
        }
    }

    fn has_menu(&self) -> bool {
        self.bars.iter().any(|b| b.menu.is_some())
    }

    /// Only the menu reads the controllers: without one, what they say would wake us again and again.
    fn pad_fds(&self) -> impl Iterator<Item = RawFd> + '_ {
        self.pads.fds().filter(|_| self.has_menu())
    }

    fn tick(&mut self, out: &mut Vec<u8>) {
        for i in 0..self.bars.len() {
            let b = &mut self.bars[i];
            if b.wait() != Some(Duration::ZERO) {
                continue;
            }
            b.moved_at = Instant::now();
            if b.open && b.shown < HEIGHT {
                b.shown = (b.shown + STEP).min(HEIGHT);
            } else if b.open {
                (b.open, b.left) = (false, None);
            } else {
                b.shown = (b.shown - HIDE_STEP).max(0);
            }
            self.draw(i, out);
        }
    }

    // -----------------------------------------------------------------------------------
    // The menu

    fn add_sheets(&mut self, place: usize, parent: u32, out: &mut Vec<u8>) -> Vec<Sheet> {
        let mut at = MENUS + MENU_ROOM * place;
        SHEET_ROOM
            .map(|room| {
                let (surface, sub, region) = (self.id(), self.id(), self.id());
                put(out, self.g.compositor, 0, &[surface]);
                put(out, self.g.subcompositor, 1, &[sub, surface, parent]);
                put(out, sub, 5, &[]);
                // Input goes through it, to the game's surface, and the menu gets it from there.
                put(out, self.g.compositor, 1, &[region]);
                put(out, surface, 5, &[region]);
                put(out, region, 0, &[]);
                let mut viewport = 0;
                if self.g.viewporter != 0 {
                    viewport = self.id();
                    put(out, self.g.viewporter, 1, &[viewport, surface]);
                }
                at += room * SHEET_SLOTS;
                let slots = std::array::from_fn(|_| Slot { buffer: 0, size: (0, 0), busy: false });
                Sheet { surface, sub, viewport, slots, at: at - room * SHEET_SLOTS, room, dirty: false, drawn: None }
            })
            .into()
    }

    /// The menu of the window with this surface of the game's, and its pixels for each of the desktop's.
    fn menu_on(&mut self, surface: u32) -> Option<(&mut Menu, f32)> {
        let b = self.bars.iter_mut().find(|b| b.layers.contains(&surface))?;
        let scale = b.menu_scale() as f32 / 120.0;
        Some((b.menu.as_mut()?, scale))
    }

    /// Whether the pointer is the menu's.
    fn menu_pointer(&mut self, p: &Pointer) -> bool {
        self.menu_on(p.game).is_some_and(|(m, scale)| m.overlay.pointer_moved(p.at.0 as f32 * scale, p.at.1 as f32 * scale))
    }

    fn menu_button(&mut self, p: &Pointer, button: u32, down: bool) -> bool {
        let number = match button {
            LEFT_BUTTON => 1,
            0x111 => 3,
            0x112 => 2,
            other => other,
        };
        self.menu_on(p.game).is_some_and(|(m, scale)| m.overlay.pointer_button(number, down, p.at.0 as f32 * scale, p.at.1 as f32 * scale))
    }

    /// Whether the game may have this event.
    fn keyboard_event(&mut self, id: u32, op: u32, a: Args) -> bool {
        let Some(mut k) = self.keyboards.remove(&id) else { return true };
        let mut game = true;
        match op {
            1 => {
                (k.serial, k.surface) = (a.u(0), a.u(1));
                k.held = a.bytes(2).0.chunks_exact(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).collect();
            }
            2 => (k.surface, k.held) = (0, HashSet::new()),
            3 => {
                let (key, down) = (a.u(2), a.u(3) != 0);
                (k.serial, k.time) = (a.u(0), a.u(1));
                if self.menu_on(k.surface).is_some_and(|(m, _)| m.overlay.key(key_for(key), down, false)) {
                    game = false;
                } else if down {
                    k.held.insert(key);
                } else {
                    k.held.remove(&key);
                }
            }
            _ => {}
        }
        self.keyboards.insert(id, k);
        game
    }

    fn run_menus(&mut self, client: &mut Vec<u8>, out: &mut Vec<u8>) {
        if !self.has_menu() {
            return;
        }
        let pads = self.pads.read(std::mem::take(&mut self.pads_told));
        // For the window used last, also while another program's is in front
        let hears = |found: fn(&Bar) -> bool| self.bars.iter().position(|b| b.menu.is_some() && found(b));
        let hears = hears(|b| b.mode.active).or_else(|| hears(|b| b.has_pads)).or_else(|| hears(|_| true));
        for i in 0..self.bars.len() {
            let b = &mut self.bars[i];
            let (size, scale) = (b.size, b.menu_scale());
            let Some(m) = b.menu.as_mut().filter(|_| b.settled) else { continue };
            m.overlay.set_size(bar_draw::scaled(size.0, scale), bar_draw::scaled(size.1, scale), scale as f32 / 120.0);
            m.overlay.set_window_state(b.mode.fullscreen, b.mode.maximized, b.mode.active);
            let has_pads = hears == Some(i);
            if std::mem::replace(&mut b.has_pads, has_pads) && !has_pads {
                // What is held now is another window's from here on.
                for id in self.pads.ids() {
                    m.overlay.pad_elsewhere(id);
                }
            }
            for (id, now) in &pads {
                match now {
                    Now::Held(buttons, x, y, menu) if has_pads => {
                        m.overlay.pad(*id, *buttons, *x, *y);
                        if *menu {
                            if m.overlay.has_input() { m.overlay.close() } else { m.overlay.open() }
                        }
                    }
                    Now::Unplugged => m.overlay.pad_removed(*id),
                    _ => m.overlay.pad_elsewhere(*id),
                }
            }
            m.tick();
            let actions: Vec<Action> = std::iter::from_fn(|| m.overlay.next_action()).collect();
            for action in &actions {
                m.act(action);
            }
            for action in actions {
                match action {
                    Action::MenuOpened => self.let_go(i, client, out),
                    Action::MenuClosed => self.take_up(i, client),
                    Action::Quit(_) => self.close(),
                    _ => {}
                }
            }
            self.draw_menu(i, out);
        }
        let kept = self.pads.keep(self.bars.iter().any(|b| b.menu.as_ref().is_some_and(|m| m.overlay.has_input())));
        for m in self.bars.iter_mut().filter_map(|b| b.menu.as_mut()) {
            m.pause_when(kept);
        }
    }

    /// The menu opened: the game lets go of everything.
    fn let_go(&mut self, i: usize, client: &mut Vec<u8>, out: &mut Vec<u8>) {
        let b = &self.bars[i];
        for (id, k) in self.keyboards.iter_mut().filter(|(_, k)| b.layers.contains(&k.surface)) {
            for key in k.held.drain() {
                put(client, *id, 3, &[k.serial, k.time, key, 0]);
            }
        }
        for (id, _) in self.kinds.iter().filter(|(_, k)| matches!(k, Kind::Touch { .. })) {
            if self.fingers.iter().any(|((touch, _), f)| touch == id && b.layers.contains(&f.0)) {
                put(client, *id, 4, &[]);
            }
        }
        for (id, p) in self.pointers.iter_mut().filter(|(_, p)| b.layers.contains(&p.game)) {
            (p.grabbed, p.edge) = (false, 0);
            put(client, *id, 1, &[p.serial, p.game]);
            if p.shape != 0 {
                put(out, p.shape, 1, &[p.serial, 1]);
            }
        }
    }

    fn take_up(&mut self, i: usize, client: &mut Vec<u8>) {
        let b = &self.bars[i];
        for (id, p) in self.pointers.iter().filter(|(_, p)| b.layers.contains(&p.game)) {
            put(client, *id, 0, &[p.serial, p.game, p.at.0 as u32 * 256, p.at.1 as u32 * 256]);
        }
    }

    fn draw_menu(&mut self, i: usize, out: &mut Vec<u8>) {
        let b = &mut self.bars[i];
        let (size, scale) = (b.size, b.menu_scale());
        let Some(m) = &mut b.menu else { return };
        let mut seen = [false; 2];
        for l in m.overlay.layers() {
            let n = match l.id {
                LayerId::Tint => 0,
                LayerId::Panel => 1,
                LayerId::Bar => continue,
            };
            let s = &mut b.sheets[n];
            let picture = (l.canvas.width, l.canvas.height);
            // What of it is in the window. It slides in from the left: the rest is cut off, as moving
            // the layer would have to wait for the game's next picture.
            let away = (-l.x).max(0);
            let (from, part, to) = if n == 0 {
                (0, [picture.0 * 256, picture.1 * 256], size)
            } else {
                let to = ((picture.0 - away).max(0) * 120 / scale as i32, size.1.min(picture.1 * 120 / scale as i32));
                (away * 256, [to.0 * scale as i32 * 256 / 120, to.1 * scale as i32 * 256 / 120], to)
            };
            if to.0 <= 0 || to.1 <= 0 || (s.viewport == 0 && n == 0) {
                continue;
            }
            seen[n] = true;
            s.dirty |= l.changed.right > l.changed.left;
            let opacity = (l.opacity.clamp(0.0, 1.0) * 256.0) as u32;
            let now = Some((away, to.0, to.1, opacity, l.canvas.generation));
            if !s.dirty && s.drawn == now {
                continue;
            }
            let bytes = (picture.0 * picture.1 * 4) as usize;
            let Some(k) = s.slots.iter().position(|s| !s.busy).filter(|_| bytes <= s.room) else { continue };
            let at = s.at + s.room * k;
            for (to, from) in self.memory.part(at, bytes).chunks_exact_mut(4).zip(&l.canvas.pixels) {
                let v = if opacity == 256 {
                    *from
                } else {
                    // two parts at a time
                    ((from & 0xff00ff) * opacity >> 8 & 0xff00ff) | ((from >> 8 & 0xff00ff) * opacity & 0xff00ff00)
                };
                to.copy_from_slice(&v.to_ne_bytes());
            }
            (s.dirty, s.drawn) = (false, now);
            if s.slots[k].buffer == 0 || s.slots[k].size != picture {
                if s.slots[k].buffer != 0 {
                    put(out, s.slots[k].buffer, 0, &[]);
                }
                let id = new_id(&mut self.free, &mut self.next_id);
                put(out, self.g.pool, 0, &[id, at as u32, picture.0 as u32, picture.1 as u32, picture.0 as u32 * 4, 0]);
                s.slots[k].buffer = id;
            }
            (s.slots[k].size, s.slots[k].busy) = (picture, true);
            put(out, s.surface, 1, &[s.slots[k].buffer, 0, 0]);
            put(out, s.surface, 9, &[0, 0, picture.0 as u32, picture.1 as u32]);
            if s.viewport != 0 {
                put(out, s.viewport, 1, &[from as u32, 0, part[0] as u32, part[1] as u32]);
                put(out, s.viewport, 2, &[to.0 as u32, to.1 as u32]);
            }
            put(out, s.surface, 6, &[]);
        }
        for (s, _) in b.sheets.iter_mut().zip(seen).filter(|(s, seen)| !seen && s.drawn.is_some()) {
            s.drawn = None;
            put(out, s.surface, 1, &[0, 0, 0]);
            put(out, s.surface, 6, &[]);
            s.clear(&self.memory, out);
        }
    }

    // -----------------------------------------------------------------------------------
    // The bar

    fn draw(&mut self, i: usize, out: &mut Vec<u8>) {
        let b = &mut self.bars[i];
        let width = b.size.0;
        let now = Some((b.look, b.shown, width, b.scale));
        if !b.settled || width <= 0 || b.drawn == now {
            return;
        }
        if b.shown == 0 {
            if b.drawn.is_some_and(|d| d.1 != 0) {
                put(out, b.surface, 1, &[0, 0, 0]);
                put(out, b.surface, 6, &[]);
            }
            b.drawn = now;
            return;
        }
        let scale = if b.viewport != 0 { b.scale } else { 120 };
        let size = (bar_draw::scaled(width, scale), bar_draw::scaled(HEIGHT, scale));
        let bytes = (size.0 * size.1 * 4) as usize;
        // All of them still on screen: drawn when one comes back.
        let Some(n) = b.slots.iter().position(|s| !s.busy) else { return };
        if bytes > SLOT {
            return;
        }
        let at = SLOT * (b.place * SLOTS + n);
        bar_draw::draw(self.memory.part(at, bytes), size, scale, b.shown, &b.look, b.art.as_ref());
        b.drawn = now;
        let (surface, viewport, shown, old) = (b.surface, b.viewport, b.shown, std::mem::replace(&mut b.slots[n], Slot { buffer: 0, size, busy: true }));
        let buffer = if old.size == size && old.buffer != 0 {
            old.buffer
        } else {
            if old.buffer != 0 {
                put(out, old.buffer, 0, &[]);
            }
            let id = self.id();
            put(out, self.g.pool, 0, &[id, at as u32, size.0 as u32, size.1 as u32, size.0 as u32 * 4, 0]);
            id
        };
        self.bars[i].slots[n].buffer = buffer;
        let region = self.id();
        put(out, self.g.compositor, 1, &[region]);
        put(out, region, 1, &[0, 0, width as u32, shown as u32]);
        put(out, surface, 5, &[region]);
        put(out, region, 0, &[]);
        put(out, surface, 1, &[buffer, 0, 0]);
        put(out, surface, 9, &[0, 0, size.0 as u32, size.1 as u32]);
        if viewport != 0 {
            put(out, viewport, 2, &[width as u32, HEIGHT as u32]);
        }
        put(out, surface, 6, &[]);
    }
}

/// The game's part of a window, before the player has chosen a size: of the screen's shape, as the game's picture is.
pub fn first_window(screen: (i32, i32)) -> (i32, i32) {
    let (w, h) = (screen.0.max(1) as f64, screen.1.max(1) as f64);
    let by = (1280.0 / w.max(h)).min(720.0 / w.min(h)).min(0.8);
    (((w * by).round() as i32).max(320), ((h * by).round() as i32).max(180))
}

impl Bar {
    fn menu_scale(&self) -> u32 {
        if self.viewport != 0 { self.scale } else { 120 }
    }

    /// Whether it is in front, once that is known: the desktop may bring a new one there only after a moment.
    fn in_front(&self) -> Option<bool> {
        (self.told && (self.next.active || self.came.elapsed() >= ARRIVAL)).then_some(self.next.active)
    }

    /// How long until it is known without being told.
    fn arrives(&self) -> Option<Duration> {
        (self.told && !self.next.active).then(|| (self.came + ARRIVAL).checked_duration_since(Instant::now())).flatten()
    }

    /// How much of the window is above the game.
    fn above(&self) -> i32 {
        if self.next.fullscreen { 0 } else { HEIGHT }
    }

    fn wait(&self) -> Option<Duration> {
        if !self.mode.fullscreen || !self.settled {
            return None;
        }
        let sliding = if self.open { self.shown < HEIGHT } else { self.shown > 0 };
        if sliding {
            return Some((self.moved_at + TICK).saturating_duration_since(Instant::now()));
        }
        let left = self.left.filter(|_| self.open)?;
        Some((left + LINGER).saturating_duration_since(Instant::now()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_window_has_the_screens_shape() {
        assert_eq!(first_window((2560, 1440)), (1280, 720));
        assert_eq!(first_window((1920, 1200)), (1152, 720));
        assert_eq!(first_window((3440, 1440)), (1280, 536));
        assert_eq!(first_window((1280, 720)), (1024, 576));
        assert_eq!(first_window((1200, 1920)), (720, 1152));
    }

    #[test]
    fn the_home_screens_window_goes_after_its_first_picture() {
        let mut h = Home { surface: 5, xdg: 6, pictures: 0, gone: false };
        let (picture, none): (&[u8], &[u8]) = (&[7; 12], &[0; 12]);
        // what Android does: a commit for the size, a picture, and then the black one
        assert_eq!(h.request(5, 6, &[]), Some(&[][..]));
        assert_eq!(h.request(6, 4, &[1; 4]), Some(&[1; 4][..]));
        assert_eq!(h.request(5, 1, picture), Some(picture));
        assert_eq!(h.request(5, 6, &[]), Some(&[][..]));
        assert_eq!(h.request(5, 1, picture), Some(none));
        assert_eq!(h.request(5, 6, &[]), Some(&[][..]));
        assert_eq!(h.request(5, 6, &[]), None);
        assert_eq!(h.request(6, 4, &[1; 4]), None);
        assert_eq!(h.request(8, 1, picture), Some(picture));
        assert_eq!(h.request(5, 0, &[]), Some(&[][..]));
    }

    #[test]
    fn a_game_is_offered_what_it_needs_and_no_more() {
        assert!(OFFERED.iter().all(|name| !withheld(name)));
        // (each has to be written as it is told of)
        for name in ["wl_compositor", "xdg_wm_base", "zwp_linux_dmabuf_v1", "wp_presentation", "zwp_pointer_constraints_v1"] {
            assert!(!withheld(name), "{name}");
        }
        for name in ["", "wl_compositor2", "zwlr_output_manager_v1", "zwlr_screencopy_manager_v1", "ext_data_control_manager_v1", "org_kde_plasma_shell"] {
            assert!(withheld(name), "{name}");
        }
    }
}
