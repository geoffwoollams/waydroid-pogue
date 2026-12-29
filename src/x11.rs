//! The game's window on an X11 desktop.
//!
//! Android's display driver (Waydroid's hwcomposer) only speaks Wayland, and so does the title bar's
//! process it goes through (bar.rs). This is the other end of that connection on X11: a thread that
//! answers as a Wayland desktop would, as far as those two need, and shows the window on X11.
//!
//! Frames stay on the graphics card: X11 is handed each of the game's buffers once (DRI3), copies
//! the one to show into the window's next picture (RENDER, which also puts red and blue in X11's
//! order, scales, and lays the title bar on top), and shows that at the screen's next refresh
//! (Present). Input is in x11_input.rs.

use crate::bar::{first_window, poll_in, HOME};
use crate::bar_draw::HEIGHT;
use crate::container::log;
use crate::gpu::Gpu;
use crate::paths::Paths;
use crate::wire::*;
use anyhow::{bail, Context, Result};
use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::properties::WmSizeHints;
use x11rb::protocol::present::{self, ConnectionExt as _};
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::render::{self, ConnectionExt as _, Picture};
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::shm::ConnectionExt as _;
use x11rb::protocol::xproto::*;
use x11rb::protocol::{dri3, dri3::ConnectionExt as _, Event};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// Colour orders, by their DRM names. (wl_shm calls the first two 0 and 1.)
const ARGB: u32 = u32::from_le_bytes(*b"AR24");
const XRGB: u32 = u32::from_le_bytes(*b"XR24");
const ABGR: u32 = u32::from_le_bytes(*b"AB24");
const XBGR: u32 = u32::from_le_bytes(*b"XB24");
/// "However the maker of the buffer arranged it".
const IMPLICIT: u64 = 0x00ff_ffff_ffff_ffff;

/// How long the desktop has to make a window full screen (or not) before its size counts anyway.
const STATE_WAIT: Duration = Duration::from_millis(700);
/// How long a closed window stays for the next one to appear in its place.
const LINGER: Duration = Duration::from_millis(1500);

x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        _MOTIF_WM_HINTS, CLIPBOARD, INCR, TARGETS, POGUE_CLIPBOARD, _NET_ACTIVE_WINDOW, _NET_SUPPORTED, _NET_WM_ICON, _NET_WM_MOVERESIZE, _NET_WM_NAME, _NET_WM_PID, _NET_WM_PING,
        _NET_WM_STATE, _NET_WM_STATE_FULLSCREEN, _NET_WM_STATE_MAXIMIZED_HORZ, _NET_WM_STATE_MAXIMIZED_VERT, _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_NORMAL, UTF8_STRING, WM_CHANGE_STATE, WM_CLIENT_MACHINE, WM_DELETE_WINDOW, WM_PROTOCOLS,
    }
}

/// The interfaces offered, and the version of each.
const GLOBALS: [(&str, u32); 16] = [
    ("wl_compositor", 4),
    ("wl_subcompositor", 1),
    ("wl_shm", 1),
    ("wl_seat", 5),
    ("wl_data_device_manager", 1),
    ("wl_output", 3),
    ("wp_viewporter", 1),
    ("wp_presentation", 1),
    ("wp_fractional_scale_manager_v1", 1),
    ("wp_cursor_shape_manager_v1", 1),
    ("xdg_wm_base", 1),
    ("xdg_toplevel_icon_manager_v1", 1),
    ("zwp_idle_inhibit_manager_v1", 1),
    ("zwp_pointer_constraints_v1", 1),
    ("zwp_relative_pointer_manager_v1", 1),
    ("zwp_linux_dmabuf_v1", 4), // (last: not offered when the card's memory can't be shared)
];

/// The Wayland objects the other side has made.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Registry,
    Compositor,
    Subcompositor,
    Subsurface { surface: u32 },
    Shm,
    Pool,
    Buffer,
    Surface,
    Region,
    Seat,
    Pointer,
    Keyboard,
    Touch,
    Output,
    Viewporter,
    Viewport { surface: u32 },
    Presentation,
    Fractional,
    CursorShapes,
    CursorShape,
    WmBase,
    XdgSurface { surface: u32 },
    Toplevel { surface: u32 },
    Icons,
    Icon,
    IdleManager,
    Idle,
    Constraints,
    Locked,
    RelativeManager,
    Relative,
    DataManager,
    DataDevice,
    DataSource,
    DataOffer,
    Dmabuf,
    DmabufFeedback,
    Params,
    /// Nothing of it matters here but its end.
    Other,
}

struct Pool {
    fd: OwnedFd,
    at: *const u8,
    size: usize,
    /// X11's own view of it, or 0.
    seg: u32,
}

impl Pool {
    fn new(fd: OwnedFd, size: usize) -> Result<Pool> {
        let at = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
        if at == libc::MAP_FAILED {
            bail!("a window's memory: {}", std::io::Error::last_os_error());
        }
        Ok(Pool { fd, at: at as *const u8, size, seg: 0 })
    }
    /// Copied out, as the other side may be writing. (It is not trusted: checked against the file.)
    fn copy(&self, offset: usize, len: usize) -> Option<Vec<u8>> {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        unsafe { libc::fstat(self.fd.as_raw_fd(), &mut st) };
        let end = offset.checked_add(len)?;
        (end <= self.size && end <= st.st_size as usize).then(|| unsafe { std::slice::from_raw_parts(self.at.add(offset), len) }.to_vec())
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.at as *mut _, self.size) };
    }
}

#[derive(Clone)]
struct Shared {
    pool: std::rc::Rc<std::cell::RefCell<Pool>>,
    offset: u32,
    stride: u32,
}

struct Buffer {
    size: (u16, u16),
    format: u32,
    pixmap: Pixmap,
    /// The pixmap in its own colour order, without transparency for Android's (X11 has no such
    /// format), and as if it were in X11's, which gets its transparency right.
    colour: Picture,
    alpha: Picture,
    /// In ordinary memory, to be copied to the pixmap for each frame.
    shared: Option<Shared>,
    /// The last frame it was drawn for.
    used: u32,
    /// Destroyed by the other side while on screen.
    gone: bool,
}

#[derive(Default)]
struct Params {
    fd: Option<OwnedFd>,
    offset: u32,
    stride: u32,
    modifier: u64,
    planes: u32,
}

#[derive(Default)]
pub struct Surface {
    attached: Option<u32>,
    pub buffer: u32,
    /// Its part of the buffer, and its size in the window.
    source: Option<[f64; 4]>,
    size: Option<(i32, i32)>,
    pub parent: u32,
    pub place: (i32, i32),
    /// Its new place counts from the parent's next commit.
    next_place: Option<(i32, i32)>,
    /// The layers on it, from the lowest.
    layers: Vec<u32>,
    /// Where it takes input: None is everywhere.
    pub input: Option<Vec<[i32; 4]>>,
    feedback: Vec<u32>,
    frames: Vec<u32>,
    /// It is the pointer's picture, with its hot spot.
    pub cursor: Option<(i32, i32)>,
}

#[derive(Clone, Copy, PartialEq, Default, Debug)]
struct Mode {
    fullscreen: bool,
    maximized: bool,
}

struct Back {
    pixmap: Pixmap,
    picture: Picture,
    size: (u16, u16),
    busy: bool,
}

pub struct Win {
    pub id: Window,
    pub surface: u32,
    xdg: u32,
    pub toplevel: u32,
    title: String,
    app: String,
    icon: Vec<u32>,
    /// The window within the surface: a title bar is above the surface's top.
    pub geometry: Option<[i32; 4]>,
    want: Mode,
    mode: Mode,
    asked_at: Option<Instant>,
    /// What the other side was last told: size, state and whether it has the keyboard.
    told: Option<((i32, i32), Mode, bool)>,
    pub mapped: bool,
    pub active: bool,
    /// In X11's pixels.
    size: (u16, u16),
    backs: Vec<Back>,
    dirty: bool,
    closed: Option<Instant>,
}

impl Win {
    pub fn closed(&self) -> Option<Instant> {
        self.closed
    }
    /// In X11's pixels.
    pub fn size(&self) -> (u16, u16) {
        self.size
    }
}

struct Frame {
    serial: u32,
    feedback: Vec<u32>,
    frames: Vec<u32>,
}

pub struct Server {
    pub x: RustConnection,
    paths: Paths,
    pub root: Window,
    root_depth: u8,
    pub atoms: Atoms,
    formats: Formats,
    /// The window manager's list of what it can do is there: it does full screen and the rest.
    managed: bool,
    has_present: bool,
    dri3: Option<(u32, u32)>,
    modifiers: Vec<u64>,
    /// The card X11 draws with.
    card: Option<u64>,
    has_shm: bool,
    /// Pixels for each of Wayland's.
    pub scale: f64,
    monitor: Monitor,

    pub kinds: HashMap<u32, Kind>,
    pub out: Vec<u8>,
    pub queue: Queue,
    pub files: VecDeque<OwnedFd>,
    /// To go with what is said next.
    pub sending: Vec<OwnedFd>,
    pub serial: u32,

    pub surfaces: HashMap<u32, Surface>,
    buffers: HashMap<u32, Buffer>,
    /// Destroyed, but still what a surface shows.
    pools: HashMap<u32, std::rc::Rc<std::cell::RefCell<Pool>>>,
    params: HashMap<u32, Params>,
    regions: HashMap<u32, Vec<[i32; 4]>>,
    icons: HashMap<u32, Vec<u32>>,
    pub wins: Vec<Win>,

    frame: u32,
    waiting: VecDeque<Frame>,
    /// The last frame shown: its number, when (in µs) and the screen's count of refreshes.
    shown: (u32, u64, u64),
    /// Buffers to give back once the frame is over that last used them.
    returning: Vec<(u32, u32)>,

    pub input: crate::x11_input::Input,
    pub clipboard: crate::x11_clipboard::Clipboard,
}

struct Formats {
    argb: render::Pictformat,
    xrgb: render::Pictformat,
    xbgr: render::Pictformat,
    window: render::Pictformat,
}

#[derive(Clone, Copy, Debug)]
pub struct Monitor {
    pub x: i16,
    pub y: i16,
    pub size: (u16, u16),
    /// Thousandths of a Hz.
    refresh: u32,
}

/// Starts a thread that answers as a Wayland desktop, and returns the other end of its connection.
pub fn connect(paths: Paths) -> Result<UnixStream> {
    let (ours, theirs) = UnixStream::pair()?;
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut server = match Server::new(paths) {
            Ok(s) => s,
            Err(e) => return drop(tell.send(Err(e))),
        };
        let _ = tell.send(Ok(()));
        if let Err(e) = server.run(&ours) {
            log::warn(&format!("X11: {e:#}"));
        }
    });
    told.recv()?.context("the X11 desktop")?;
    Ok(theirs)
}

fn picture_formats(x: &RustConnection, visual: Visualid) -> Result<Formats> {
    let all = x.render_query_pict_formats()?.reply().context("RENDER")?;
    // red, green and blue's places, and whether there is transparency
    let find = |depth: u8, rgb: [u16; 3], alpha: u16| {
        let f = |f: &&render::Pictforminfo| {
            let d = &f.direct;
            f.depth == depth && [d.red_shift, d.green_shift, d.blue_shift] == rgb && [d.red_mask, d.green_mask, d.blue_mask] == [255; 3] && d.alpha_mask == alpha
        };
        all.formats.iter().find(f).map(|f| f.id)
    };
    let window = all.screens.iter().flat_map(|s| &s.depths).flat_map(|d| &d.visuals).find(|v| v.visual == visual).map(|v| v.format);
    Ok(Formats {
        argb: find(32, [16, 8, 0], 255).context("no ARGB pictures")?,
        xrgb: find(32, [16, 8, 0], 0).or(find(32, [16, 8, 0], 255)).context("no RGB pictures")?,
        xbgr: find(32, [0, 8, 16], 0).context("no BGR pictures")?,
        window: window.context("no pictures for windows")?,
    })
}

/// The screen the pointer is on.
pub fn monitor(x: &RustConnection, root: Window) -> Result<Monitor> {
    let whole = x.get_geometry(root)?.reply()?;
    let mut best = Monitor { x: 0, y: 0, size: (whole.width, whole.height), refresh: 60_000 };
    let Ok(Ok(version)) = x.randr_query_version(1, 5).map(|c| c.reply()) else { return Ok(best) };
    if (version.major_version, version.minor_version) < (1, 3) {
        return Ok(best);
    }
    let p = x.query_pointer(root)?.reply()?;
    let res = x.randr_get_screen_resources_current(root)?.reply()?;
    let mut nearest = None;
    for crtc in &res.crtcs {
        let c = x.randr_get_crtc_info(*crtc, res.config_timestamp)?.reply()?;
        let Some(mode) = res.modes.iter().find(|m| m.id == c.mode && c.width > 0) else { continue };
        let lines = mode.htotal as u64 * mode.vtotal as u64;
        let refresh = if lines > 0 { mode.dot_clock as u64 * 1000 / lines } else { 0 };
        let m = Monitor { x: c.x, y: c.y, size: (c.width, c.height), refresh: if refresh > 1000 { refresh as u32 } else { 60_000 } };
        let away = |p: i16, at: i16, len: u16| (at as i32 - p as i32).max(p as i32 - (at as i32 + len as i32 - 1)).max(0);
        let distance = away(p.root_x, c.x, c.width) + away(p.root_y, c.y, c.height);
        if nearest.is_none_or(|n| distance < n) {
            nearest = Some(distance);
            best = m;
        }
    }
    Ok(best)
}

impl Server {
    fn new(paths: Paths) -> Result<Server> {
        let (x, n) = x11rb::connect(None)?;
        let screen = x.setup().roots[n].clone();
        let root = screen.root;
        let has = |name: &'static str| x.extension_information(name).ok().flatten().is_some();
        let has_present = has(present::X11_EXTENSION_NAME) && x.present_query_version(1, 2)?.reply().is_ok();
        let has_shm = has("MIT-SHM") && x.shm_query_version()?.reply().is_ok_and(|v| (v.major_version, v.minor_version) >= (1, 2));
        x.render_query_version(0, 11)?.reply().context("RENDER")?;
        let share = match std::env::var_os("WAYDROID_POGUE_DRM") {
            Some(_) => refusals(&paths, &x) == 0,
            None => !cards(&paths)?.is_empty(),
        };
        let dri3 = if share && has(dri3::X11_EXTENSION_NAME) { x.dri3_query_version(1, 2)?.reply().ok().map(|v| (v.major_version, v.minor_version)) } else { None };
        let mut modifiers = vec![];
        if dri3.is_some_and(|v| v >= (1, 2)) {
            if let Ok(m) = x.dri3_get_supported_modifiers(root, 32, 32)?.reply() {
                modifiers = [m.window_modifiers, m.screen_modifiers].concat();
                modifiers.sort();
                modifiers.dedup();
            }
        }
        let atoms = Atoms::new(&x)?.reply()?;
        let supported = x.get_property(false, root, atoms._NET_SUPPORTED, AtomEnum::ATOM, 0, 4096)?.reply()?;
        let managed = supported.value32().is_some_and(|mut v| v.any(|a| a == atoms._NET_WM_STATE_FULLSCREEN));
        let resources = x11rb::resource_manager::new_from_default(&x)?;
        let dpi: Option<f64> = resources.get_value("Xft.dpi", "").ok().flatten();
        // (to 120ths, as Wayland has it)
        let scale = dpi.map_or(1.0, |d| (d / 96.0 * 120.0).round().clamp(120.0, 480.0) / 120.0);
        let formats = picture_formats(&x, screen.root_visual)?;
        let monitor = monitor(&x, root)?;
        let input = crate::x11_input::Input::new(&x, n, root, &resources)?;
        x.flush()?;
        Ok(Server {
            root,
            root_depth: screen.root_depth,
            atoms,
            formats,
            managed,
            has_present,
            dri3,
            modifiers,
            card: own_card(&x, root),
            has_shm,
            scale,
            monitor,
            paths,
            kinds: HashMap::new(),
            out: vec![],
            queue: Queue::default(),
            files: VecDeque::new(),
            sending: vec![],
            serial: 0,
            surfaces: HashMap::new(),
            buffers: HashMap::new(),
            pools: HashMap::new(),
            params: HashMap::new(),
            regions: HashMap::new(),
            icons: HashMap::new(),
            wins: vec![],
            frame: 0,
            waiting: VecDeque::new(),
            shown: (0, 0, 0),
            returning: vec![],
            input,
            clipboard: Default::default(),
            x,
        })
    }

    fn run(&mut self, client: &UnixStream) -> Result<()> {
        let fd = client.as_raw_fd();
        let mut incoming = Vec::new();
        loop {
            while let Some(e) = self.x.poll_for_event()? {
                self.x11_event(e)?;
            }
            self.after_events()?;
            self.draw_all()?;
            self.x.flush()?;
            let (out, files) = (std::mem::take(&mut self.out), std::mem::take(&mut self.sending));
            self.queue.push(out, files);
            if self.queue.send(fd).is_err() {
                return Ok(());
            }
            // (asking X11 something takes in what else it had to say)
            if let Some(e) = self.x.poll_for_event()? {
                self.x11_event(e)?;
                continue;
            }
            let mut fds = [poll_in(fd), poll_in(self.x.stream().as_raw_fd())];
            if self.queue.size > 0 {
                fds[0].events |= libc::POLLOUT;
            }
            let wait = self.wait().map_or(-1, |d| d.as_millis() as i32 + 1);
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, wait) } <= 0 {
                continue;
            }
            if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                let Some((bytes, files)) = receive(fd)? else { continue };
                if bytes.is_empty() {
                    return Ok(());
                }
                incoming.extend(bytes);
                self.files.extend(files);
                for (id, op, args) in split(&mut incoming)? {
                    self.request(id, op, Args(&args))?;
                }
            }
        }
    }

    // -----------------------------------------------------------------------------------
    // Messages to the other side

    pub fn say(&mut self, id: u32, op: u32, args: &[u32]) {
        put(&mut self.out, id, op, args);
    }

    pub fn next_serial(&mut self) -> u32 {
        self.serial += 1;
        self.serial
    }

    /// The other side is done with an object: it may use the number again.
    pub fn gone(&mut self, id: u32) {
        self.kinds.remove(&id);
        self.say(1, 1, &[id]);
    }

    pub fn px(&self, v: i32) -> i32 {
        (v as f64 * self.scale).round() as i32
    }

    pub fn all(&self, kind: Kind) -> Vec<u32> {
        self.kinds.iter().filter(|(_, k)| **k == kind).map(|(id, _)| *id).collect()
    }

    // -----------------------------------------------------------------------------------
    // What the other side asks

    fn bind(&mut self, name: &str, version: u32, id: u32) -> Result<()> {
        let kind = match name {
            "wl_compositor" => Kind::Compositor,
            "wl_subcompositor" => Kind::Subcompositor,
            "wl_shm" => {
                for f in [0, 1, ABGR, XBGR] {
                    self.say(id, 0, &[f]);
                }
                Kind::Shm
            }
            "wl_seat" => {
                let has = self.input.capabilities();
                self.say(id, 0, &[has]);
                put_bytes(&mut self.out, id, 1, &string_arg("seat0"));
                Kind::Seat
            }
            "wl_output" => {
                let m = self.monitor;
                let mut b: Vec<u8> = [m.x as i32, m.y as i32, 0, 0, 0].iter().flat_map(|v| v.to_ne_bytes()).collect();
                b.extend([string_arg(""), string_arg(""), vec![0; 4]].concat());
                put_bytes(&mut self.out, id, 0, &b);
                self.say(id, 1, &[3, m.size.0 as u32, m.size.1 as u32, m.refresh]);
                let whole = self.scale.ceil() as u32;
                self.say(id, 3, &[whole]);
                self.say(id, 2, &[]);
                Kind::Output
            }
            "wp_viewporter" => Kind::Viewporter,
            "wp_presentation" => {
                self.say(id, 0, &[libc::CLOCK_MONOTONIC as u32]);
                Kind::Presentation
            }
            "wp_fractional_scale_manager_v1" => Kind::Fractional,
            "wp_cursor_shape_manager_v1" => Kind::CursorShapes,
            "xdg_wm_base" => Kind::WmBase,
            "xdg_toplevel_icon_manager_v1" => {
                self.say(id, 1, &[]);
                Kind::Icons
            }
            "zwp_idle_inhibit_manager_v1" => Kind::IdleManager,
            "zwp_pointer_constraints_v1" => Kind::Constraints,
            "zwp_relative_pointer_manager_v1" => Kind::RelativeManager,
            "wl_data_device_manager" => Kind::DataManager,
            "zwp_linux_dmabuf_v1" => {
                // (from version 4 on it asks for them, below)
                for (f, m) in self.card_formats().into_iter().filter(|_| version < 4) {
                    self.say(id, 0, &[f]);
                    self.say(id, 1, &[f, (m >> 32) as u32, m as u32]);
                }
                Kind::Dmabuf
            }
            _ => Kind::Other,
        };
        self.kinds.insert(id, kind);
        Ok(())
    }

    /// The kinds of buffer X11 takes, and how they may be arranged.
    fn card_formats(&self) -> Vec<(u32, u64)> {
        let arranged = || self.modifiers.iter().copied().chain([IMPLICIT]);
        [ABGR, XBGR, ARGB, XRGB].into_iter().flat_map(|f| arranged().map(move |m| (f, m))).collect()
    }

    /// The same, and which card X11 draws with: NVIDIA's driver copies its frames for another one.
    fn tell_card(&mut self, id: u32) -> Result<()> {
        let formats = self.card_formats();
        let table: Vec<u8> = formats.iter().flat_map(|(f, m)| [&f.to_ne_bytes()[..], &[0; 4], &m.to_ne_bytes()].concat()).collect();
        let fd = unsafe { libc::memfd_create(c"pogue-formats".as_ptr(), libc::MFD_CLOEXEC) };
        crate::sys::check(fd, "memory for the list of formats")?;
        let mut file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        std::io::Write::write_all(&mut file, &table)?;
        self.sending.push(file.into());
        self.say(id, 1, &[table.len() as u32]);
        let card = array_arg(&self.card.unwrap_or(0).to_ne_bytes());
        put_bytes(&mut self.out, id, 2, &card);
        put_bytes(&mut self.out, id, 4, &card);
        self.say(id, 6, &[0]);
        let all: Vec<u8> = (0..formats.len() as u16).flat_map(u16::to_ne_bytes).collect();
        put_bytes(&mut self.out, id, 5, &array_arg(&all));
        self.say(id, 3, &[]);
        self.say(id, 0, &[]);
        Ok(())
    }

    fn request(&mut self, id: u32, op: u32, a: Args) -> Result<()> {
        if id == 1 {
            let new = a.u(0);
            if op == 0 {
                let serial = self.next_serial();
                self.say(new, 0, &[serial]);
                self.gone(new);
            } else {
                self.kinds.insert(new, Kind::Registry);
                let offered = GLOBALS.len() - self.dri3.is_none() as usize;
                for (i, (name, version)) in GLOBALS[..offered].iter().enumerate() {
                    let b = [(i as u32 + 1).to_ne_bytes().to_vec(), string_arg(name), version.to_ne_bytes().to_vec()].concat();
                    put_bytes(&mut self.out, new, 0, &b);
                }
            }
            return Ok(());
        }
        let Some(kind) = self.kinds.get(&id).copied() else { return Ok(()) };
        match (kind, op) {
            (Kind::Registry, 0) => {
                let (name, next) = a.string(1);
                self.bind(&name, a.u(next), a.u(next + 1))?;
            }
            (Kind::Compositor, 0) => {
                self.kinds.insert(a.u(0), Kind::Surface);
                self.surfaces.insert(a.u(0), Surface::default());
            }
            (Kind::Compositor, 1) => {
                self.kinds.insert(a.u(0), Kind::Region);
                self.regions.insert(a.u(0), vec![]);
            }
            (Kind::Region, 0) => {
                self.regions.remove(&id);
                self.gone(id);
            }
            (Kind::Region, 1) => self.regions.entry(id).or_default().push([a.i(0), a.i(1), a.i(2), a.i(3)]),
            (Kind::Surface, _) => self.surface_request(id, op, a)?,
            (Kind::Subcompositor, 1) => {
                let (new, surface, parent) = (a.u(0), a.u(1), a.u(2));
                self.kinds.insert(new, Kind::Subsurface { surface });
                if let Some(s) = self.surfaces.get_mut(&surface) {
                    s.parent = parent;
                }
                if let Some(p) = self.surfaces.get_mut(&parent) {
                    p.layers.push(surface);
                }
            }
            (Kind::Subsurface { surface }, 0) => {
                self.dirty(surface);
                self.unlayer(surface);
                self.gone(id);
            }
            (Kind::Subsurface { surface }, 1) => {
                if let Some(s) = self.surfaces.get_mut(&surface) {
                    s.next_place = Some((a.i(0), a.i(1)));
                }
            }
            (Kind::Subsurface { surface }, 2 | 3) => {
                let parent = self.surfaces.get(&surface).map_or(0, |s| s.parent);
                if let Some(p) = self.surfaces.get_mut(&parent) {
                    p.layers.retain(|l| *l != surface);
                    let at = p.layers.iter().position(|l| *l == a.u(0)).map_or(0, |i| if op == 2 { i + 1 } else { i });
                    p.layers.insert(at, surface);
                }
                self.dirty(surface);
            }
            (Kind::Viewporter, 1) => {
                self.kinds.insert(a.u(0), Kind::Viewport { surface: a.u(1) });
            }
            (Kind::Viewport { surface }, _) => {
                if let Some(s) = self.surfaces.get_mut(&surface) {
                    match op {
                        0 => (s.source, s.size) = (None, None),
                        1 => s.source = (a.i(2) > 0).then(|| [0, 1, 2, 3].map(|i| a.i(i) as f64 / 256.0)),
                        _ => s.size = (a.i(0) > 0).then(|| (a.i(0), a.i(1))),
                    }
                }
                if op == 0 {
                    self.gone(id);
                }
            }
            (Kind::Shm, 0) => {
                let fd = self.files.pop_front().context("a pool without its memory")?;
                self.kinds.insert(a.u(0), Kind::Pool);
                self.pools.insert(a.u(0), std::rc::Rc::new(Pool::new(fd, a.u(1) as usize)?.into()));
                self.attach_pool(a.u(0))?;
            }
            (Kind::Pool, 0) => {
                self.kinds.insert(a.u(0), Kind::Buffer);
                let pool = self.pools.get(&id).context("no such pool")?.clone();
                let format = match a.u(5) {
                    0 => ARGB,
                    1 => XRGB,
                    f => f,
                };
                let (size, shared) = ((a.u(2) as u16, a.u(3) as u16), Shared { pool, offset: a.u(1), stride: a.u(4) });
                let pixmap = self.x.generate_id()?;
                self.x.create_pixmap(32, pixmap, self.root, size.0, size.1)?;
                self.add_buffer(a.u(0), size, format, pixmap, Some(shared))?;
            }
            (Kind::Pool, 1) => {
                // (its buffers keep it)
                if let Some(pool) = self.pools.remove(&id).filter(|p| std::rc::Rc::strong_count(p) == 1) {
                    let seg = pool.borrow().seg;
                    if seg != 0 {
                        self.x.shm_detach(seg)?;
                    }
                }
                self.gone(id);
            }
            (Kind::Pool, 2) => {
                let pool = self.pools.get(&id).context("no such pool")?.clone();
                let (fd, seg) = (pool.borrow().fd.try_clone()?, pool.borrow().seg);
                if seg != 0 {
                    self.x.shm_detach(seg)?;
                }
                *pool.borrow_mut() = Pool::new(fd, a.u(0) as usize)?;
                self.attach_pool(id)?;
            }
            (Kind::Buffer, 0) => {
                self.returning.retain(|(b, _)| *b != id);
                if self.surfaces.values().any(|s| s.buffer == id) {
                    // Still shown: under a number the other side has no use for.
                    if let Some(mut b) = self.buffers.remove(&id) {
                        b.gone = true;
                        let kept = (0xff00_0000..).find(|n| !self.buffers.contains_key(n)).unwrap();
                        self.buffers.insert(kept, b);
                        self.surfaces.values_mut().filter(|s| s.buffer == id).for_each(|s| s.buffer = kept);
                    }
                } else {
                    self.free_buffer(id)?;
                }
                self.gone(id);
            }
            (Kind::Seat, 0) => {
                self.kinds.insert(a.u(0), Kind::Pointer);
            }
            (Kind::Seat, 1) => {
                self.kinds.insert(a.u(0), Kind::Keyboard);
                self.new_keyboard(a.u(0))?;
            }
            (Kind::Seat, 2) => {
                self.kinds.insert(a.u(0), Kind::Touch);
            }
            (Kind::Pointer, 0) => self.set_cursor(a.u(1), (a.i(2), a.i(3)))?,
            (Kind::Pointer, 1) | (Kind::Keyboard | Kind::Touch, 0) | (Kind::Seat, 3) => self.gone(id),
            (Kind::Presentation, 1) => {
                self.kinds.insert(a.u(1), Kind::Other);
                if let Some(s) = self.surfaces.get_mut(&a.u(0)) {
                    s.feedback.push(a.u(1));
                }
            }
            (Kind::Fractional, 1) => {
                self.kinds.insert(a.u(0), Kind::Other);
                self.say(a.u(0), 0, &[(self.scale * 120.0).round() as u32]);
            }
            (Kind::CursorShapes, 1) => {
                self.kinds.insert(a.u(0), Kind::CursorShape);
            }
            (Kind::CursorShape, 1) => self.set_cursor_shape(a.u(1))?,
            (Kind::WmBase, 2) => {
                self.kinds.insert(a.u(0), Kind::XdgSurface { surface: a.u(1) });
            }
            (Kind::XdgSurface { surface }, 1) => {
                self.kinds.insert(a.u(0), Kind::Toplevel { surface });
                self.wins.push(Win {
                    id: 0,
                    surface,
                    xdg: id,
                    toplevel: a.u(0),
                    title: String::new(),
                    app: String::new(),
                    icon: vec![],
                    geometry: None,
                    want: Mode::default(),
                    mode: Mode::default(),
                    asked_at: None,
                    told: None,
                    mapped: false,
                    active: false,
                    size: (0, 0),
                    backs: vec![],
                    dirty: false,
                    closed: None,
                });
            }
            (Kind::XdgSurface { .. }, 3) => {
                if let Some(w) = self.wins.iter_mut().find(|w| w.xdg == id) {
                    let g = Some([a.i(0), a.i(1), a.i(2), a.i(3)]);
                    if w.geometry != g {
                        (w.geometry, w.dirty) = (g, true);
                        self.resize(id)?;
                    }
                }
            }
            (Kind::Toplevel { .. }, _) => self.toplevel_request(id, op, a)?,
            (Kind::Icons, 1) => {
                self.kinds.insert(a.u(0), Kind::Icon);
            }
            (Kind::Icons, 2) => {
                let icon = self.icons.get(&a.u(1)).cloned().unwrap_or_default();
                if let Some(w) = self.wins.iter_mut().find(|w| w.toplevel == a.u(0)) {
                    w.icon = icon;
                }
            }
            (Kind::Icon, 2) => {
                if let Some(b) = self.buffers.get(&a.u(0)) {
                    let icon = b.shared.as_ref().and_then(|s| {
                        let bytes = s.pool.borrow().copy(s.offset as usize, b.size.0 as usize * b.size.1 as usize * 4)?;
                        Some(icon_property(b.size, &bytes))
                    });
                    self.icons.insert(id, icon.unwrap_or_default());
                }
            }
            (Kind::Icon, 0) => {
                self.icons.remove(&id);
                self.gone(id);
            }
            (Kind::IdleManager, 1) => {
                self.kinds.insert(a.u(0), Kind::Idle);
                let _ = self.x.screensaver_suspend(1);
            }
            (Kind::Idle, 0) => {
                self.gone(id);
                if self.all(Kind::Idle).is_empty() {
                    let _ = self.x.screensaver_suspend(0);
                }
            }
            // Holding the pointer in the window is only ever asked for together with moving it freely.
            (Kind::Constraints, 1) => {
                self.kinds.insert(a.u(0), Kind::Locked);
                self.lock_pointer()?;
            }
            (Kind::Locked, 0) => {
                self.gone(id);
                self.lock_pointer()?;
            }
            (Kind::Constraints, 2) => {
                self.kinds.insert(a.u(0), Kind::Other);
            }
            (Kind::RelativeManager, 1) => {
                self.kinds.insert(a.u(0), Kind::Relative);
            }
            (Kind::DataManager | Kind::DataDevice | Kind::DataSource | Kind::DataOffer, _) => self.clipboard_request(id, kind, op, a)?,
            (Kind::Dmabuf, 1) => {
                self.kinds.insert(a.u(0), Kind::Params);
                self.params.insert(a.u(0), Params::default());
            }
            (Kind::Dmabuf, 2 | 3) => {
                self.kinds.insert(a.u(0), Kind::DmabufFeedback);
                self.tell_card(a.u(0))?;
            }
            (Kind::Params, 0) => {
                self.params.remove(&id);
                self.gone(id);
            }
            (Kind::Params, 1) => {
                let fd = self.files.pop_front().context("a frame without its memory")?;
                let p = self.params.entry(id).or_default();
                p.planes += 1;
                if a.u(0) == 0 {
                    (p.fd, p.offset, p.stride, p.modifier) = (Some(fd), a.u(1), a.u(2), (a.u(3) as u64) << 32 | a.u(4) as u64);
                }
            }
            (Kind::Params, 3) => {
                let p = self.params.remove(&id).unwrap_or_default();
                self.kinds.insert(a.u(0), Kind::Buffer);
                self.card_buffer(a.u(0), (a.u(1) as u16, a.u(2) as u16), a.u(3), p)?;
            }
            // Everything else's end. (0 destroys nothing in these.)
            (
                Kind::Other | Kind::Relative | Kind::CursorShape | Kind::Viewporter | Kind::Presentation | Kind::Fractional | Kind::CursorShapes | Kind::Icons
                | Kind::Subcompositor | Kind::IdleManager | Kind::Constraints | Kind::RelativeManager | Kind::Dmabuf | Kind::DmabufFeedback | Kind::WmBase | Kind::Output | Kind::XdgSurface { .. },
                0,
            ) => self.gone(id),
            _ => {}
        }
        Ok(())
    }

    fn unlayer(&mut self, surface: u32) {
        let parent = self.surfaces.get_mut(&surface).map_or(0, |s| std::mem::take(&mut s.parent));
        if let Some(p) = self.surfaces.get_mut(&parent) {
            p.layers.retain(|l| *l != surface);
        }
    }

    /// The window a surface is part of.
    pub fn window_of(&self, mut surface: u32) -> Option<usize> {
        for _ in 0..8 {
            match self.surfaces.get(&surface)?.parent {
                0 => return self.wins.iter().position(|w| w.surface == surface && w.closed.is_none()),
                parent => surface = parent,
            }
        }
        None
    }

    fn dirty(&mut self, surface: u32) {
        if let Some(i) = self.window_of(surface) {
            self.wins[i].dirty = true;
        }
    }

    fn surface_request(&mut self, id: u32, op: u32, a: Args) -> Result<()> {
        let Some(s) = self.surfaces.get_mut(&id) else { return Ok(()) };
        match op {
            0 => {
                self.dirty(id);
                self.unlayer(id);
                self.input_surface_gone(id);
                if let Some(s) = self.surfaces.remove(&id) {
                    for f in s.feedback.into_iter().chain(s.frames) {
                        self.gone(f);
                    }
                    self.release(s.buffer)?;
                }
                self.gone(id);
            }
            1 => s.attached = Some(a.u(0)),
            3 => {
                s.frames.push(a.u(0));
                self.kinds.insert(a.u(0), Kind::Other);
            }
            5 => s.input = self.regions.get(&a.u(0)).cloned(),
            6 => self.commit(id)?,
            _ => {}
        }
        Ok(())
    }

    fn commit(&mut self, id: u32) -> Result<()> {
        let s = self.surfaces.get_mut(&id).unwrap();
        let mut changed = false;
        if let Some(new) = s.attached.take() {
            changed = true;
            let old = std::mem::replace(&mut s.buffer, new);
            // (the pointer's is copied when it turns out to be another picture)
            if new != 0 && self.surfaces[&id].cursor.is_none() {
                self.copy_shared(new)?;
            }
            if old != new {
                self.release(old)?;
            }
        }
        for layer in self.surfaces[&id].layers.clone() {
            if let Some(l) = self.surfaces.get_mut(&layer) {
                if let Some(place) = l.next_place.take().filter(|p| *p != l.place) {
                    l.place = place;
                    changed = true;
                }
            }
        }
        if self.surfaces[&id].cursor.is_some() {
            return self.draw_cursor(id);
        }
        if let Some(i) = self.wins.iter().position(|w| w.surface == id && w.closed.is_none()) {
            let has_buffer = self.surfaces[&id].buffer != 0;
            if self.wins[i].told.is_none() {
                self.configure(i);
            } else if has_buffer && !self.wins[i].mapped && self.wins[i].app != HOME {
                self.map(i)?;
            }
        }
        if changed {
            self.dirty(id);
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Buffers

    fn attach_pool(&mut self, id: u32) -> Result<()> {
        if !self.has_shm {
            return Ok(());
        }
        let mut pool = self.pools[&id].borrow_mut();
        let seg = self.x.generate_id()?;
        match self.x.shm_attach_fd(seg, pool.fd.try_clone()?, true)?.check() {
            Ok(()) => pool.seg = seg,
            Err(_) => self.has_shm = false,
        }
        Ok(())
    }

    fn add_buffer(&mut self, id: u32, size: (u16, u16), format: u32, pixmap: Pixmap, shared: Option<Shared>) -> Result<()> {
        let f = &self.formats;
        let aux = render::CreatePictureAux::new().repeat(render::Repeat::PAD);
        let (colour, alpha) = (self.x.generate_id()?, self.x.generate_id()?);
        let order = match format {
            ABGR | XBGR => f.xbgr,
            XRGB => f.xrgb,
            _ => f.argb,
        };
        self.x.render_create_picture(colour, pixmap, order, &aux)?;
        self.x.render_create_picture(alpha, pixmap, f.argb, &aux)?;
        self.buffers.insert(id, Buffer { size, format, pixmap, colour, alpha, shared, used: 0, gone: false });
        Ok(())
    }

    /// A buffer in the graphics card's memory, for X11 to use as it is.
    fn card_buffer(&mut self, id: u32, size: (u16, u16), format: u32, p: Params) -> Result<()> {
        let pixmap = self.x.generate_id()?;
        let fd = p.fd.context("a frame without its memory")?;
        let made = if p.planes > 1 || std::env::var_os("WAYDROID_POGUE_X11_UNSHARED").is_some() || !self.can_share(p.modifier) {
            Err(format!("arranged in a way X11 can't read ({:x})", p.modifier))
        } else if self.dri3.is_some_and(|v| v >= (1, 2)) {
            let c = self.x.dri3_pixmap_from_buffers(pixmap, self.root, size.0, size.1, p.stride, p.offset, 0, 0, 0, 0, 0, 0, 32, 32, p.modifier, vec![fd.into()])?;
            c.check().map_err(|e| e.to_string())
        } else {
            let len = p.stride * size.1 as u32;
            self.x.dri3_pixmap_from_buffer(pixmap, self.root, len, size.0, size.1, p.stride as u16, 32, 32, fd)?.check().map_err(|e| e.to_string())
        };
        if let Err(why) = made {
            // Android draws with the next card from now on, or with the processor.
            let name = self.server_name();
            let note = vec![name; refusals(&self.paths, &self.x) + 1].join("\n");
            std::fs::write(software_note(&self.paths), note)?;
            std::fs::write(unshared(&self.paths), "")?;
            bail!("the graphics card's memory can't be shared with X11: {why}");
        }
        self.add_buffer(id, size, format, pixmap, None)
    }

    /// Whether X11 takes a buffer arranged like this. An X11 that doesn't say which it takes looks at
    /// the driver's own notes on the buffer, which Intel's newer cards (from "tile 4" on) don't make.
    fn can_share(&self, modifier: u64) -> bool {
        let plain = modifier == 0 || modifier == IMPLICIT;
        let intel_new = modifier >> 56 == 1 && modifier & 0xff >= 9;
        plain || self.modifiers.contains(&modifier) || (self.modifiers.is_empty() && !intel_new)
    }

    fn server_name(&self) -> String {
        server_name(&self.x)
    }

    /// A buffer in ordinary memory: its pixels as they are now, copied to X11, which then can give it back.
    pub fn copy_shared(&mut self, id: u32) -> Result<()> {
        let Some(b) = self.buffers.get(&id) else { return Ok(()) };
        let Some(s) = &b.shared else { return Ok(()) };
        let gc = self.input.gc;
        let pool = s.pool.borrow();
        let (w, h) = b.size;
        if pool.seg != 0 && s.stride % 4 == 0 && s.stride / 4 <= u16::MAX as u32 {
            self.x.shm_put_image(b.pixmap, gc, (s.stride / 4) as u16, h, 0, 0, w, h, 0, 0, 32, ImageFormat::Z_PIXMAP.into(), false, pool.seg, s.offset)?;
            // (until X11 has read it)
            self.x.get_input_focus()?.reply()?;
        } else {
            for y in 0..h {
                let row = pool.copy(s.offset as usize + y as usize * s.stride as usize, w as usize * 4).context("a window's memory is too short")?;
                self.x.put_image(ImageFormat::Z_PIXMAP, b.pixmap, gc, w, 1, 0, y as i16, 0, 32, &row)?;
            }
        }
        Ok(())
    }

    pub fn buffer_width(&self, id: u32) -> u16 {
        self.buffers.get(&id).map_or(0, |b| b.size.0)
    }

    /// What is in it, where it is in ordinary memory.
    pub fn shared_pixels(&self, id: u32) -> Option<Vec<u8>> {
        let b = self.buffers.get(&id)?;
        let s = b.shared.as_ref()?;
        let pool = s.pool.borrow();
        let mut all = Vec::with_capacity(b.size.0 as usize * b.size.1 as usize * 4);
        for y in 0..b.size.1 as usize {
            all.extend(pool.copy(s.offset as usize + y * s.stride as usize, b.size.0 as usize * 4)?);
        }
        Some(all)
    }

    /// No surface shows it any more. The other side may draw in it again once X11 has done with it.
    fn release(&mut self, id: u32) -> Result<()> {
        let Some(b) = self.buffers.get(&id) else { return Ok(()) };
        if self.surfaces.values().any(|s| s.buffer == id) {
            return Ok(());
        }
        if b.gone {
            return self.free_buffer(id);
        }
        if b.shared.is_some() || b.used <= self.shown.0 {
            self.say(id, 0, &[]);
        } else {
            self.returning.push((id, b.used));
        }
        Ok(())
    }

    fn free_buffer(&mut self, id: u32) -> Result<()> {
        if let Some(b) = self.buffers.remove(&id) {
            self.x.render_free_picture(b.colour)?;
            self.x.render_free_picture(b.alpha)?;
            self.x.free_pixmap(b.pixmap)?;
            if let Some(s) = b.shared.filter(|s| std::rc::Rc::strong_count(&s.pool) == 1) {
                let seg = s.pool.borrow().seg;
                if seg != 0 {
                    self.x.shm_detach(seg)?;
                }
            }
        }
        Ok(())
    }

    /// A buffer's picture with its transparency. X11 has no format for Android's order with it, so
    /// that is put together: the transparency, then the colours added to it. The caller frees it.
    pub fn with_alpha(&self, id: u32) -> Result<Option<(Picture, (u16, u16))>> {
        let Some(b) = self.buffers.get(&id) else { return Ok(None) };
        let (w, h) = b.size;
        let (pixmap, picture, black, colours) = (self.x.generate_id()?, self.x.generate_id()?, self.x.generate_id()?, self.x.generate_id()?);
        self.x.create_pixmap(32, pixmap, self.root, w, h)?;
        self.x.render_create_picture(picture, pixmap, self.formats.argb, &render::CreatePictureAux::new().repeat(render::Repeat::PAD))?;
        self.x.free_pixmap(pixmap)?;
        self.set_source(b.alpha, [0.0, 0.0, w as f64, h as f64], (w as i32, h as i32))?;
        self.set_source(b.colour, [0.0, 0.0, w as f64, h as f64], (w as i32, h as i32))?;
        if b.format == ABGR {
            self.x.render_create_solid_fill(black, render::Color { red: 0, green: 0, blue: 0, alpha: 0xffff })?;
            self.x.render_create_solid_fill(colours, render::Color { red: 0xffff, green: 0xffff, blue: 0xffff, alpha: 0 })?;
            self.x.render_change_picture(colours, &render::ChangePictureAux::new().componentalpha(1))?;
            self.x.render_composite(render::PictOp::SRC, black, b.alpha, picture, 0, 0, 0, 0, 0, 0, w, h)?;
            self.x.render_composite(render::PictOp::ADD, b.colour, colours, picture, 0, 0, 0, 0, 0, 0, w, h)?;
            self.x.render_free_picture(black)?;
            self.x.render_free_picture(colours)?;
        } else {
            self.x.render_composite(render::PictOp::SRC, b.colour, 0u32, picture, 0, 0, 0, 0, 0, 0, w, h)?;
        }
        Ok(Some((picture, b.size)))
    }

    /// A surface's picture at another size, to be freed by the caller.
    pub fn scaled(&self, surface: u32, size: (i32, i32)) -> Result<Option<Picture>> {
        let buffer = self.surfaces.get(&surface).map_or(0, |s| s.buffer);
        let Some((from, whole)) = self.with_alpha(buffer)? else { return Ok(None) };
        let (pixmap, picture) = (self.x.generate_id()?, self.x.generate_id()?);
        self.x.create_pixmap(32, pixmap, self.root, size.0 as u16, size.1 as u16)?;
        self.x.render_create_picture(picture, pixmap, self.formats.argb, &Default::default())?;
        self.x.free_pixmap(pixmap)?;
        self.set_source(from, [0.0, 0.0, whole.0 as f64, whole.1 as f64], size)?;
        self.x.render_composite(render::PictOp::SRC, from, 0u32, picture, 0, 0, 0, 0, 0, 0, size.0 as u16, size.1 as u16)?;
        self.x.render_free_picture(from)?;
        Ok(Some(picture))
    }

    /// Has a picture read from `source` (in its own pixels) for an area of `size`.
    fn set_source(&self, picture: Picture, source: [f64; 4], size: (i32, i32)) -> Result<()> {
        let fixed = |v: f64| (v * 65536.0).round() as i32;
        let (sx, sy) = (source[2] / size.0 as f64, source[3] / size.1 as f64);
        let t = render::Transform { matrix11: fixed(sx), matrix13: fixed(source[0]), matrix22: fixed(sy), matrix23: fixed(source[1]), matrix33: 65536, ..Default::default() };
        self.x.render_set_picture_transform(picture, t)?;
        let filter: &[u8] = if sx == 1.0 && sy == 1.0 { b"nearest" } else { b"bilinear" };
        self.x.render_set_picture_filter(picture, filter, &[])?;
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Drawing

    /// A window's surface and all on it, from the lowest, and where each is in the window.
    pub fn stack(&self, w: &Win) -> Vec<(u32, (i32, i32))> {
        fn add(s: &Server, id: u32, at: (i32, i32), depth: u32, v: &mut Vec<(u32, (i32, i32))>) {
            v.push((id, at));
            if depth < 8 {
                for l in s.surfaces.get(&id).map_or(&[][..], |s| &s.layers) {
                    let p = s.surfaces.get(l).map_or((0, 0), |s| s.place);
                    add(s, *l, (at.0 + p.0, at.1 + p.1), depth + 1, v);
                }
            }
        }
        let mut v = vec![];
        let g = w.geometry.unwrap_or([0; 4]);
        add(self, w.surface, (-g[0], -g[1]), 0, &mut v);
        v
    }

    /// A surface's size in the window.
    pub fn size_of(&self, id: u32) -> Option<(i32, i32)> {
        let s = self.surfaces.get(&id)?;
        let b = self.buffers.get(&s.buffer)?;
        Some(s.size.unwrap_or((b.size.0 as i32, b.size.1 as i32)))
    }

    fn draw_all(&mut self) -> Result<()> {
        for i in 0..self.wins.len() {
            if self.wins[i].mapped && self.wins[i].dirty && self.wins[i].closed.is_none() {
                self.draw(i)?;
                self.look_again(self.wins[i].id);
            }
        }
        // Asked about a frame that is already on its way, or over.
        let mut late = (vec![], vec![]);
        for (id, s) in &mut self.surfaces {
            if !self.wins.iter().any(|w| w.dirty && w.surface == if s.parent != 0 { s.parent } else { *id }) {
                late.0.append(&mut s.feedback);
                late.1.append(&mut s.frames);
            }
        }
        if !late.0.is_empty() || !late.1.is_empty() {
            match self.waiting.back_mut() {
                Some(f) => {
                    f.feedback.append(&mut late.0);
                    f.frames.append(&mut late.1);
                }
                None => {
                    let f = Frame { serial: self.shown.0, feedback: late.0, frames: late.1 };
                    let (_, when, count) = if self.shown.1 != 0 { self.shown } else { (0, now_us(), 0) };
                    self.over(f, when, count, false);
                }
            }
        }
        Ok(())
    }

    fn draw(&mut self, i: usize) -> Result<()> {
        let size = self.wins[i].size;
        if size.0 == 0 || size.1 == 0 {
            return Ok(());
        }
        // Pictures of another size go once X11 has done with them.
        let (keep, drop): (Vec<_>, Vec<_>) = std::mem::take(&mut self.wins[i].backs).into_iter().partition(|b| b.busy || b.size == size);
        self.wins[i].backs = keep;
        for b in drop {
            self.free_back(b)?;
        }
        let n = match self.wins[i].backs.iter().position(|b| !b.busy && b.size == size) {
            Some(n) => n,
            None if self.wins[i].backs.iter().filter(|b| b.size == size).count() < 3 => {
                let (pixmap, picture) = (self.x.generate_id()?, self.x.generate_id()?);
                self.x.create_pixmap(self.root_depth, pixmap, self.root, size.0, size.1)?;
                self.x.render_create_picture(picture, pixmap, self.formats.window, &Default::default())?;
                self.wins[i].backs.push(Back { pixmap, picture, size, busy: false });
                self.wins[i].backs.len() - 1
            }
            // All of them on their way to the screen: drawn when one is back.
            None => return Ok(()),
        };
        let (pixmap, picture) = (self.wins[i].backs[n].pixmap, self.wins[i].backs[n].picture);
        self.frame += 1;
        let black = render::Color { red: 0, green: 0, blue: 0, alpha: 0xffff };
        self.x.render_fill_rectangles(render::PictOp::SRC, picture, black, &[Rectangle { x: 0, y: 0, width: size.0, height: size.1 }])?;
        let mut frame = Frame { serial: self.frame, feedback: vec![], frames: vec![] };
        let mut game = 0;
        for (id, at) in self.stack(&self.wins[i]) {
            let shown = self.size_of(id);
            let Some(s) = self.surfaces.get_mut(&id) else { continue };
            frame.feedback.append(&mut s.feedback);
            frame.frames.append(&mut s.frames);
            let (source, buffer, layer) = (s.source, s.buffer, s.parent != 0);
            let (Some((w, h)), Some(b)) = (shown, self.buffers.get_mut(&buffer)) else { continue };
            b.used = self.frame;
            let (x0, y0) = (self.px(at.0), self.px(at.1));
            let (w, h) = (self.px(at.0 + w) - x0, self.px(at.1 + h) - y0);
            if w <= 0 || h <= 0 {
                continue;
            }
            let b = &self.buffers[&buffer];
            let source = source.unwrap_or([0.0, 0.0, b.size.0 as f64, b.size.1 as f64]);
            // The game's own picture is the lowest layer, and never lets anything through.
            let android = b.format == ABGR && layer;
            game += android as u32;
            let mixed = if android && game > 1 { self.with_alpha(buffer)? } else { None };
            let from = mixed.map_or(b.colour, |m| m.0);
            self.set_source(from, source, (w, h))?;
            self.x.render_composite(render::PictOp::OVER, from, 0u32, picture, 0, 0, 0, 0, x0 as i16, y0 as i16, w as u16, h as u16)?;
            if let Some((p, _)) = mixed {
                self.x.render_free_picture(p)?;
            }
        }
        let w = &mut self.wins[i];
        w.dirty = false;
        if self.has_present {
            w.backs[n].busy = true;
            self.x.present_pixmap(w.id, pixmap, frame.serial, 0u32, 0u32, 0, 0, 0u32, 0u32, 0u32, 0, 0, 0, 0, &[])?;
            self.waiting.push_back(frame);
        } else {
            self.x.copy_area(pixmap, w.id, self.input.window_gc, 0, 0, 0, 0, size.0, size.1)?;
            self.over(frame, now_us(), 0, false);
        }
        Ok(())
    }

    fn free_back(&self, b: Back) -> Result<()> {
        self.x.render_free_picture(b.picture)?;
        self.x.free_pixmap(b.pixmap)?;
        Ok(())
    }

    /// A frame is on the screen, or was passed over for a newer one.
    fn over(&mut self, f: Frame, when: u64, count: u64, skipped: bool) {
        for id in f.feedback {
            if skipped {
                self.say(id, 2, &[]);
            } else {
                let refresh = (1_000_000_000_000 / self.monitor.refresh as u64) as u32;
                let seconds = when / 1_000_000;
                self.say(id, 1, &[(seconds >> 32) as u32, seconds as u32, (when % 1_000_000 * 1000) as u32, refresh, (count >> 32) as u32, count as u32, 1]);
            }
            self.gone(id);
        }
        for id in f.frames {
            self.say(id, 0, &[(when / 1000) as u32]);
            self.gone(id);
        }
        if f.serial > self.shown.0 {
            self.shown = (f.serial, when, count);
        }
        let (back, still): (Vec<_>, Vec<_>) = std::mem::take(&mut self.returning).into_iter().partition(|r| r.1 <= self.shown.0);
        self.returning = still;
        for (id, _) in back {
            // (unless it is in use again)
            if self.buffers.contains_key(&id) && !self.surfaces.values().any(|s| s.buffer == id) {
                self.say(id, 0, &[]);
            }
        }
    }

    // -----------------------------------------------------------------------------------
    // Windows

    fn toplevel_request(&mut self, id: u32, op: u32, a: Args) -> Result<()> {
        let Some(i) = self.wins.iter().position(|w| w.toplevel == id && w.closed.is_none()) else {
            if op == 0 {
                self.gone(id);
            }
            return Ok(());
        };
        let want = self.wins[i].want;
        match op {
            0 => {
                let surface = self.wins[i].surface;
                self.input_window_gone(surface);
                if self.wins[i].mapped {
                    // It stays a moment, for the next one to take its place.
                    self.wins[i].closed = Some(Instant::now());
                } else {
                    self.wins.remove(i);
                }
                self.gone(id);
            }
            2 => self.wins[i].title = a.string(0).0,
            3 => self.wins[i].app = a.string(0).0,
            5 => self.move_resize(i, 8)?,
            6 => {
                // xdg_toplevel's edges, in X11's numbers
                let direction = match a.u(2) {
                    1 => 1,
                    2 => 5,
                    4 => 7,
                    5 => 0,
                    6 => 6,
                    8 => 3,
                    9 => 2,
                    _ => 4,
                };
                self.move_resize(i, direction)?;
            }
            9 => self.set_mode(i, Mode { maximized: true, ..want })?,
            10 => self.set_mode(i, Mode { maximized: false, ..want })?,
            11 => self.set_mode(i, Mode { fullscreen: true, ..want })?,
            12 => self.set_mode(i, Mode { fullscreen: false, ..want })?,
            13 if self.wins[i].mapped => {
                let data = [3, 0, 0, 0, 0]; // (iconic)
                self.tell_manager(self.wins[i].id, self.atoms.WM_CHANGE_STATE, data)?;
            }
            _ => {}
        }
        if matches!(op, 2 | 3) && self.wins[i].mapped {
            self.name(i)?;
        }
        Ok(())
    }

    fn tell_manager(&self, window: Window, kind: Atom, data: [u32; 5]) -> Result<()> {
        let e = ClientMessageEvent::new(32, window, kind, data);
        self.x.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, e)?;
        Ok(())
    }

    fn move_resize(&mut self, i: usize, direction: u32) -> Result<()> {
        let id = self.wins[i].id;
        if self.wins[i].mapped && self.managed {
            // The window manager needs the pointer, which the button pressed gave to us.
            let p = self.x.query_pointer(self.root)?.reply()?;
            self.release_grabs()?;
            self.tell_manager(id, self.atoms._NET_WM_MOVERESIZE, [p.root_x as u32, p.root_y as u32, direction, 1, 1])?;
        }
        Ok(())
    }

    fn set_mode(&mut self, i: usize, want: Mode) -> Result<()> {
        let w = &mut self.wins[i];
        let old = std::mem::replace(&mut w.want, want);
        if !w.mapped {
            if w.told.is_some() {
                self.configure(i);
            }
            return Ok(());
        }
        // (also when it is what was asked for before: the player may have changed it since)
        let id = w.id;
        if !self.managed {
            w.mode = want;
            let m = self.monitor;
            let (size, at) = if want.fullscreen || want.maximized { (m.size, (m.x, m.y)) } else { self.first_size() };
            self.x.configure_window(id, &ConfigureWindowAux::new().x(at.0 as i32).y(at.1 as i32).width(size.0 as u32).height(size.1 as u32))?;
            return Ok(());
        }
        w.asked_at = Some(Instant::now());
        let state = self.atoms._NET_WM_STATE;
        if old.fullscreen != want.fullscreen || self.wins[i].mode.fullscreen != want.fullscreen {
            self.tell_manager(id, state, [want.fullscreen as u32, self.atoms._NET_WM_STATE_FULLSCREEN, 0, 1, 0])?;
        }
        if old.maximized != want.maximized || self.wins[i].mode.maximized != want.maximized {
            self.tell_manager(id, state, [want.maximized as u32, self.atoms._NET_WM_STATE_MAXIMIZED_HORZ, self.atoms._NET_WM_STATE_MAXIMIZED_VERT, 1, 0])?;
        }
        Ok(())
    }

    /// The size and place of a window that is not full screen, to start with.
    fn first_size(&self) -> ((u16, u16), (i16, i16)) {
        let m = self.monitor;
        let (w, h) = first_window(((m.size.0 as f64 / self.scale) as i32, (m.size.1 as f64 / self.scale) as i32));
        self.centred((self.px(w) as u16, self.px(h + HEIGHT) as u16))
    }

    fn centred(&self, size: (u16, u16)) -> ((u16, u16), (i16, i16)) {
        let m = self.monitor;
        (size, (m.x + (m.size.0.saturating_sub(size.0) / 2) as i16, m.y + (m.size.1.saturating_sub(size.1) / 2) as i16))
    }

    /// Tells the other side its window's size and state, if they are new.
    fn configure(&mut self, i: usize) {
        let w = &self.wins[i];
        let logical = |(w, h): (u16, u16)| ((w as f64 / self.scale) as i32, (h as f64 / self.scale) as i32);
        let new = if w.mapped {
            (logical(w.size), w.mode, w.active)
        } else if w.want.fullscreen || w.want.maximized {
            (logical(self.monitor.size), w.want, true)
        } else {
            ((0, 0), w.want, true)
        };
        if w.told == Some(new) {
            return;
        }
        let (xdg, toplevel) = (w.xdg, w.toplevel);
        self.wins[i].told = Some(new);
        let ((width, height), mode, active) = new;
        let states: Vec<u32> = [(mode.maximized, 1), (mode.fullscreen, 2), (active, 4)].iter().filter(|s| s.0).map(|s| s.1).collect();
        self.say(toplevel, 0, &[&[width as u32, height as u32, states.len() as u32 * 4], &states[..]].concat());
        let serial = self.next_serial();
        self.say(xdg, 0, &[serial]);
    }

    fn name(&self, i: usize) -> Result<()> {
        let w = &self.wins[i];
        let latin: Vec<u8> = w.title.chars().map(|c| if (c as u32) < 256 { c as u32 as u8 } else { b'?' }).collect();
        self.x.change_property8(PropMode::REPLACE, w.id, AtomEnum::WM_NAME, AtomEnum::STRING, &latin)?;
        self.x.change_property8(PropMode::REPLACE, w.id, self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING, w.title.as_bytes())?;
        self.x.change_property8(PropMode::REPLACE, w.id, AtomEnum::WM_CLASS, AtomEnum::STRING, format!("{0}\0{0}\0", w.app).as_bytes())?;
        Ok(())
    }

    /// The size a window that isn't full screen has asked for, in X11's pixels.
    fn asked_size(&self, i: usize) -> Option<(u16, u16)> {
        self.wins[i].geometry.map(|g| (self.px(g[2]).clamp(1, 16384) as u16, self.px(g[3]).clamp(1, 16384) as u16))
    }

    fn map(&mut self, i: usize) -> Result<()> {
        let id = self.x.generate_id()?;
        let want = self.wins[i].want;
        let large = want.fullscreen || want.maximized;
        let m = self.monitor;
        let (size, at) = match self.asked_size(i) {
            Some(size) if !large => self.centred(size),
            _ if large && !self.managed => (m.size, (m.x, m.y)),
            // (what it goes back to)
            _ => self.first_size(),
        };
        let events = EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE | EventMask::EXPOSURE;
        let aux = CreateWindowAux::new().background_pixel(0).bit_gravity(Gravity::NORTH_WEST).event_mask(events);
        self.x.create_window(x11rb::COPY_DEPTH_FROM_PARENT, id, self.root, at.0, at.1, size.0, size.1, 0, WindowClass::INPUT_OUTPUT, 0, &aux)?;
        let a = &self.atoms;
        let state: Vec<u32> = [
            (want.fullscreen, a._NET_WM_STATE_FULLSCREEN),
            (want.maximized, a._NET_WM_STATE_MAXIMIZED_HORZ),
            (want.maximized, a._NET_WM_STATE_MAXIMIZED_VERT),
        ]
        .iter()
        .filter(|s| s.0)
        .map(|s| s.1)
        .collect();
        let set = |name: Atom, kind: AtomEnum, value: &[u32]| self.x.change_property32(PropMode::REPLACE, id, name, kind, value);
        set(a._NET_WM_STATE, AtomEnum::ATOM, &state)?;
        set(a._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, &[a._NET_WM_WINDOW_TYPE_NORMAL])?;
        set(a.WM_PROTOCOLS, AtomEnum::ATOM, &[a.WM_DELETE_WINDOW, a._NET_WM_PING])?;
        set(a._NET_WM_PID, AtomEnum::CARDINAL, &[std::process::id()])?;
        // (no frame: the title bar is ours)
        self.x.change_property32(PropMode::REPLACE, id, a._MOTIF_WM_HINTS, a._MOTIF_WM_HINTS, &[2, 0, 0, 0, 0])?;
        if !self.wins[i].icon.is_empty() {
            set(a._NET_WM_ICON, AtomEnum::CARDINAL, &self.wins[i].icon)?;
        }
        if let Ok(host) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
            self.x.change_property8(PropMode::REPLACE, id, a.WM_CLIENT_MACHINE, AtomEnum::STRING, host.trim().as_bytes())?;
        }
        let mut hints = WmSizeHints::new();
        hints.min_size = Some((self.px(320), self.px(180 + HEIGHT)));
        hints.position = Some((x11rb::properties::WmSizeHintsSpecification::UserSpecified, at.0 as i32, at.1 as i32));
        hints.set_normal_hints(&self.x, id)?;
        if self.has_present {
            let events = present::EventMask::COMPLETE_NOTIFY | present::EventMask::IDLE_NOTIFY;
            self.x.present_select_input(self.x.generate_id()?, id, events)?;
        }
        self.select_input(id)?;
        let w = &mut self.wins[i];
        (w.id, w.size, w.mapped, w.dirty) = (id, size, true, true);
        w.mode = if self.managed { Mode::default() } else { want };
        w.asked_at = (large && self.managed).then(Instant::now);
        self.name(i)?;
        self.x.map_window(id)?;
        if !self.managed {
            // Nobody else hands out the keyboard.
            self.x.flush()?;
            let _ = self.x.set_input_focus(InputFocus::POINTER_ROOT, id, x11rb::CURRENT_TIME)?.check();
        }
        Ok(())
    }

    /// The other side chose a size for its window itself.
    fn resize(&mut self, xdg: u32) -> Result<()> {
        let Some(i) = self.wins.iter().position(|w| w.xdg == xdg && w.mapped && w.closed.is_none()) else { return Ok(()) };
        let w = &self.wins[i];
        let told = w.told.map_or((0, 0), |t| t.0);
        let Some(size) = self.asked_size(i).filter(|s| *s != w.size && told == (0, 0) && w.mode == Mode::default() && w.asked_at.is_none()) else { return Ok(()) };
        self.x.configure_window(w.id, &ConfigureWindowAux::new().width(size.0 as u32).height(size.1 as u32))?;
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // What X11 says

    fn x11_event(&mut self, e: Event) -> Result<()> {
        match e {
            Event::ConfigureNotify(c) => {
                if let Some(w) = self.wins.iter_mut().find(|w| w.id == c.window) {
                    if w.size != (c.width, c.height) {
                        (w.size, w.dirty) = ((c.width, c.height), true);
                    }
                }
            }
            Event::Expose(e) => {
                if let Some(w) = self.wins.iter_mut().find(|w| w.id == e.window) {
                    w.dirty = true;
                }
            }
            Event::SelectionNotify(_) | Event::SelectionRequest(_) | Event::SelectionClear(_) => self.clipboard_event(e)?,
            Event::PropertyNotify(p) if p.atom == self.atoms.POGUE_CLIPBOARD => self.clipboard_event(e)?,
            Event::PropertyNotify(p) if p.atom == self.atoms._NET_WM_STATE && self.managed => {
                let Some(i) = self.wins.iter().position(|w| w.id == p.window) else { return Ok(()) };
                let Ok(state) = self.x.get_property(false, p.window, p.atom, AtomEnum::ATOM, 0, 64)?.reply() else { return Ok(()) };
                let state: Vec<Atom> = state.value32().map(|v| v.collect()).unwrap_or_default();
                let mode = Mode {
                    fullscreen: state.contains(&self.atoms._NET_WM_STATE_FULLSCREEN),
                    maximized: state.contains(&self.atoms._NET_WM_STATE_MAXIMIZED_VERT) && state.contains(&self.atoms._NET_WM_STATE_MAXIMIZED_HORZ),
                };
                let w = &mut self.wins[i];
                w.mode = mode;
                if w.asked_at.is_none() {
                    w.want = mode;
                }
            }
            Event::ClientMessage(m) if m.type_ == self.atoms.WM_PROTOCOLS => {
                let data = m.data.as_data32();
                if data[0] == self.atoms.WM_DELETE_WINDOW {
                    if let Some(t) = self.wins.iter().find(|w| w.id == m.window && w.closed.is_none()).map(|w| w.toplevel) {
                        self.say(t, 1, &[]);
                    }
                } else if data[0] == self.atoms._NET_WM_PING {
                    let mut answer = m;
                    answer.window = self.root;
                    self.x.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, answer)?;
                }
            }
            Event::PresentCompleteNotify(c) if c.kind == present::CompleteKind::PIXMAP => {
                let skipped = c.mode == present::CompleteMode::SKIP;
                // (in order: one whose window has gone is never heard of)
                while self.waiting.front().is_some_and(|f| f.serial <= c.serial) {
                    let f = self.waiting.pop_front().unwrap();
                    let skipped = skipped || f.serial < c.serial;
                    self.over(f, if c.ust != 0 { c.ust } else { now_us() }, c.msc, skipped);
                }
                self.first_frame(c.window)?;
            }
            Event::PresentIdleNotify(p) => {
                for w in &mut self.wins {
                    if let Some(b) = w.backs.iter_mut().find(|b| b.pixmap == p.pixmap) {
                        b.busy = false;
                    }
                }
            }
            Event::Error(e) => {
                // Windows can go while they are talked about.
                if std::env::var_os("WAYDROID_POGUE_DEBUG").is_some() {
                    log::warn(&format!("X11: {e:?}"));
                }
            }
            e => self.input_event(e)?,
        }
        Ok(())
    }

    /// A window has its first picture: the one it follows can go.
    fn first_frame(&mut self, window: Window) -> Result<()> {
        if self.wins.iter().any(|w| w.id == window && w.closed.is_none()) {
            self.drop_closed(Duration::ZERO)?;
        }
        Ok(())
    }

    fn drop_closed(&mut self, age: Duration) -> Result<()> {
        let (gone, left): (Vec<_>, Vec<_>) = std::mem::take(&mut self.wins).into_iter().partition(|w| w.closed.is_some_and(|t| t.elapsed() >= age));
        self.wins = left;
        for w in gone {
            for b in w.backs {
                self.free_back(b)?;
            }
            self.x.destroy_window(w.id)?;
        }
        Ok(())
    }

    fn after_events(&mut self) -> Result<()> {
        self.refresh_keymap()?;
        self.recentre()?;
        self.look_at_clipboard()?;
        for i in 0..self.wins.len() {
            let w = &mut self.wins[i];
            if !w.mapped || w.closed.is_some() {
                continue;
            }
            // On its way to full screen or back, the sizes in between are nobody's business: each one
            // the game is told of changes Android's screen.
            if let Some(t) = w.asked_at {
                if w.mode != w.want && t.elapsed() < STATE_WAIT {
                    continue;
                }
                // (its size comes right after, or came before)
                let whole = w.size.0 >= self.monitor.size.0 && w.size.1 >= self.monitor.size.1;
                if w.want.fullscreen && !whole && t.elapsed() < STATE_WAIT {
                    continue;
                }
                w.asked_at = None;
                w.want = w.mode;
            }
            self.configure(i);
        }
        self.drop_closed(LINGER)
    }

    /// How long until something is to be done without being asked.
    fn wait(&self) -> Option<Duration> {
        let states = self.wins.iter().filter(|w| w.closed.is_none()).filter_map(|w| w.asked_at).map(|t| (t + STATE_WAIT).saturating_duration_since(Instant::now()));
        let closed = self.wins.iter().filter_map(|w| w.closed).map(|t| (t + LINGER).saturating_duration_since(Instant::now()));
        states.chain(closed).min()
    }
}

fn now_us() -> u64 {
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000 + t.tv_nsec as u64 / 1000
}

/// X11's kind of icon: its size, then its pixels, with their colours as if there were no transparency.
fn icon_property(size: (u16, u16), bytes: &[u8]) -> Vec<u32> {
    let whole = |p: &[u8]| {
        let a = p[3] as u32;
        let c = |v: u8| if a == 0 { 0 } else { (v as u32 * 255 / a).min(255) };
        a << 24 | c(p[2]) << 16 | c(p[1]) << 8 | c(p[0])
    };
    [size.0 as u32, size.1 as u32].into_iter().chain(bytes.chunks_exact(4).map(whole)).collect()
}

// ---------------------------------------------------------------------------------------
// Which graphics card, asked before Android starts

/// Here once this X11 has turned out not to take the graphics card's memory.
fn software_note(paths: &Paths) -> std::path::PathBuf {
    paths.root.join("x11-software")
}

/// Written when that is found out: whoever started Android starts it again (main.rs).
pub fn unshared(paths: &Paths) -> std::path::PathBuf {
    paths.run.join("x11-unshared")
}

fn server_name(x: &RustConnection) -> String {
    let s = x.setup();
    // (the kernel's version for its graphics drivers)
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    format!("{} {} {}", String::from_utf8_lossy(&s.vendor), s.release_number, kernel.trim())
}

/// How often this X11 has refused a card's memory. Another X11 or kernel, or a newer one, is worth another try.
fn refusals(paths: &Paths, x: &RustConnection) -> usize {
    let name = server_name(x);
    std::fs::read_to_string(software_note(paths)).map_or(0, |n| n.lines().filter(|l| *l == name).count())
}

/// The card X11 draws with: its number, if it lets others share it.
fn own_card(x: &RustConnection, root: Window) -> Option<u64> {
    x.extension_information(dri3::X11_EXTENSION_NAME).ok()??;
    x.dri3_query_version(1, 2).ok()?.reply().ok()?;
    let open = x.dri3_open(root, 0).ok()?.reply().ok()?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    crate::sys::check(unsafe { libc::fstat(open.device_fd.as_raw_fd(), &mut st) }, "X11's graphics card").ok()?;
    Some(st.st_rdev)
}

/// The cards whose memory X11 can show, the best first: its own, and NVIDIA's, whose frames are copied for another card.
pub fn cards(paths: &Paths) -> Result<Vec<Gpu>> {
    let (x, n) = x11rb::connect(None).context("connecting to the X11 desktop")?;
    let Some(own) = own_card(&x, x.setup().roots[n].root) else { return Ok(vec![]) };
    let device = format!("/sys/dev/char/{}:{}/device/drm", libc::major(own), libc::minor(own));
    let nodes: Vec<_> = std::fs::read_dir(device).into_iter().flatten().filter_map(|e| Some(e.ok()?.file_name())).collect();
    let mut cards = crate::gpu::all();
    cards.retain(|g| g.is_nvidia() || nodes.iter().any(|n| g.render_node.file_name() == Some(n)));
    Ok(cards.into_iter().skip(refusals(paths, &x)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_loses_its_multiplied_colours() {
        // half see-through red, and nothing at all (blue, green, red, alpha)
        let icon = icon_property((2, 1), &[0, 0, 128, 128, 0, 0, 0, 0]);
        assert_eq!(icon, [2, 1, 0x80ff_0000, 0]);
    }
}
