//! The game window's title bar, drawn like wine-pogue's (dlls/twinapi.appcore/core_gen.c there).
//!
//! Android's display driver (Waydroid's hwcomposer) gives its window no frame. So its Wayland
//! connection goes through this process, which passes everything on, and adds the bar as one more
//! layer (a subsurface) of the game's window. In a window the bar sits above the game. In full
//! screen it slides down when the pointer reaches the top, or after a swipe down from there.
//!
//! What is changed on the way: the size the desktop asks for (less the bar), the window's outline
//! (plus the bar), its app id, and input meant for the bar.

use crate::android::Android;
use crate::bar_draw::{self, Art, Button, Look, HEIGHT};
use crate::container::{self, log};
use crate::paths::{Paths, Session};
use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet, VecDeque};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const ZONE: i32 = 8; // the pointer this close to the top brings the bar down
const EDGE: i32 = 6; // a window is resized by this much of its edges
const TICK: Duration = Duration::from_millis(15);
const STEP: i32 = 8;
const HIDE_STEP: i32 = 16;
const LINGER: Duration = Duration::from_millis(750);
const DRAG: i32 = 4;
const DOUBLE_CLICK: u32 = 500;
const LEFT_BUTTON: u32 = 0x110;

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
const POOL: usize = SLOT * SLOTS * MAX_BARS + ICON_ROOM * MAX_BARS;
const ICON_ROOM: usize = 1 << 20;

/// What the bar process is told.
pub struct Start<'a> {
    pub container: i32,
    pub display: &'a Path,
    pub windowed: bool,
}

/// Starts the process that stands between Android and the desktop on `listener`.
pub fn spawn(listener: UnixListener, start: Start, log: std::process::Stdio) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let mut c = std::process::Command::new(std::env::current_exe()?);
    c.arg("__bar").arg(start.container.to_string()).arg(start.display).arg(if start.windowed { "windowed" } else { "fullscreen" });
    c.stdin(OwnedFd::from(listener)).stdout(std::process::Stdio::null()).stderr(log).current_dir("/");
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
    let [container, display, mode] = args else { bail!("__bar <pid> <display> <mode>") };
    let container: i32 = container.parse()?;
    let session = Session::detect()?;
    let paths = Paths::new(&session);
    let listener = unsafe { UnixListener::from_raw_fd(libc::dup(0)) };
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, container, 0) } as RawFd;
    if pidfd < 0 {
        return Ok(0); // it has ended already
    }
    let setup = std::sync::Arc::new(Setup {
        paths,
        display: PathBuf::from(display),
        windowed: mode == "windowed",
        dark: std::sync::OnceLock::new(),
    });
    let early = setup.clone();
    std::thread::spawn(move || early.dark());
    loop {
        let mut fds = [poll_in(listener.as_raw_fd()), poll_in(pidfd)];
        unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
        if fds[1].revents != 0 {
            return Ok(0);
        }
        if fds[0].revents != 0 {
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

struct Setup {
    paths: Paths,
    display: PathBuf,
    windowed: bool,
    dark: std::sync::OnceLock<bool>,
}

impl Setup {
    /// Dark or light: as Pogue says, else as the desktop is set.
    fn dark(&self) -> bool {
        *self.dark.get_or_init(|| match std::env::var("WAYDROID_POGUE_THEME").as_deref() {
            Ok("light") => false,
            Ok("dark") => true,
            _ => {
                let out = std::process::Command::new("busctl")
                    .args(["--user", "--timeout=2", "call", "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop"])
                    .args(["org.freedesktop.portal.Settings", "ReadOne", "ss", "org.freedesktop.appearance", "color-scheme"])
                    .stderr(std::process::Stdio::null())
                    .output();
                // "v u 2": the player prefers light
                !out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim().ends_with(" 2"))
            }
        })
    }
}

fn poll_in(fd: RawFd) -> libc::pollfd {
    libc::pollfd { fd, events: libc::POLLIN, revents: 0 }
}

// ---------------------------------------------------------------------------------------
// Messages

/// One side's outgoing messages, with the files that go along.
#[derive(Default)]
struct Queue {
    chunks: VecDeque<(Vec<u8>, usize, Vec<OwnedFd>)>,
    size: usize,
}

impl Queue {
    fn push(&mut self, bytes: Vec<u8>, fds: Vec<OwnedFd>) {
        if !bytes.is_empty() {
            self.size += bytes.len();
            self.chunks.push_back((bytes, 0, fds));
        }
    }
    /// Sends what the other side takes without waiting.
    fn send(&mut self, to: RawFd) -> std::io::Result<()> {
        while let Some((bytes, done, fds)) = self.chunks.front_mut() {
            match send(to, &bytes[*done..], fds) {
                Ok(n) => {
                    fds.clear();
                    *done += n;
                    self.size -= n;
                    if *done == bytes.len() {
                        self.chunks.pop_front();
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// libwayland passes at most 28 files at once.
const MAX_FDS: usize = 28;
type FdRoom = [u64; 32];

fn send(to: RawFd, bytes: &[u8], fds: &[OwnedFd]) -> std::io::Result<usize> {
    let mut room: FdRoom = [0; 32];
    let mut iov = libc::iovec { iov_base: bytes.as_ptr() as *mut _, iov_len: bytes.len() };
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    m.msg_iov = &mut iov;
    m.msg_iovlen = 1;
    if !fds.is_empty() {
        let raw: Vec<RawFd> = fds.iter().map(|f| f.as_raw_fd()).collect();
        let len = std::mem::size_of_val(&raw[..]);
        m.msg_control = room.as_mut_ptr() as *mut _;
        unsafe {
            m.msg_controllen = libc::CMSG_SPACE(len as u32) as _;
            let c = libc::CMSG_FIRSTHDR(&m);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(len as u32) as _;
            std::ptr::copy_nonoverlapping(raw.as_ptr() as *const u8, libc::CMSG_DATA(c), len);
        }
    }
    let n = unsafe { libc::sendmsg(to, &m, libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL) };
    if n < 0 { Err(std::io::Error::last_os_error()) } else { Ok(n as usize) }
}

/// What has arrived, or None when there is nothing yet. No bytes: the other side is gone.
fn receive(from: RawFd) -> std::io::Result<Option<(Vec<u8>, Vec<OwnedFd>)>> {
    let mut room: FdRoom = [0; 32];
    let mut buf = vec![0u8; 16384];
    let mut iov = libc::iovec { iov_base: buf.as_mut_ptr() as *mut _, iov_len: buf.len() };
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    m.msg_iov = &mut iov;
    m.msg_iovlen = 1;
    m.msg_control = room.as_mut_ptr() as *mut _;
    m.msg_controllen = unsafe { libc::CMSG_SPACE((MAX_FDS * 4) as u32) } as _;
    let n = unsafe { libc::recvmsg(from, &mut m, libc::MSG_DONTWAIT | libc::MSG_CMSG_CLOEXEC) };
    if n < 0 {
        let e = std::io::Error::last_os_error();
        return match e.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted => Ok(None),
            std::io::ErrorKind::ConnectionReset => Ok(Some((vec![], vec![]))),
            _ => Err(e),
        };
    }
    let mut fds = Vec::new();
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&m);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let count = ((*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / 4;
                for i in 0..count {
                    let fd = std::ptr::read_unaligned((libc::CMSG_DATA(c) as *const RawFd).add(i));
                    fds.push(OwnedFd::from_raw_fd(fd));
                }
            }
            c = libc::CMSG_NXTHDR(&m, c);
        }
    }
    buf.truncate(n as usize);
    Ok(Some((buf, fds)))
}

/// A message's arguments.
#[derive(Clone, Copy)]
struct Args<'a>(&'a [u8]);

impl<'a> Args<'a> {
    fn u(&self, word: usize) -> u32 {
        self.0.get(word * 4..word * 4 + 4).map_or(0, |b| u32::from_ne_bytes(b.try_into().unwrap()))
    }
    fn i(&self, word: usize) -> i32 {
        self.u(word) as i32
    }
    /// A position in the window, in whole pixels.
    fn fixed(&self, word: usize) -> i32 {
        self.i(word) >> 8
    }
    /// The bytes of a string or array at `word`, and the word after it.
    fn bytes(&self, word: usize) -> (&'a [u8], usize) {
        let len = self.u(word) as usize;
        let from = (word + 1) * 4;
        (self.0.get(from..from.saturating_add(len)).unwrap_or(&[]), word + 1 + len.div_ceil(4))
    }
    fn string(&self, word: usize) -> (String, usize) {
        let (b, next) = self.bytes(word);
        (String::from_utf8_lossy(b.strip_suffix(&[0]).unwrap_or(b)).into_owned(), next)
    }
}

fn put(out: &mut Vec<u8>, id: u32, op: u32, args: &[u32]) {
    put_bytes(out, id, op, &args.iter().flat_map(|a| a.to_ne_bytes()).collect::<Vec<_>>());
}

fn put_bytes(out: &mut Vec<u8>, id: u32, op: u32, args: &[u8]) {
    out.extend(id.to_ne_bytes());
    out.extend((((args.len() as u32 + 8) << 16) | op).to_ne_bytes());
    out.extend(args);
}

fn string_arg(s: &str) -> Vec<u8> {
    let mut v = (s.len() as u32 + 1).to_ne_bytes().to_vec();
    v.extend(s.as_bytes());
    v.push(0);
    v.resize(v.len().next_multiple_of(4), 0);
    v
}

/// Takes the whole messages off the front of `buf`.
fn split(buf: &mut Vec<u8>) -> Result<Vec<(u32, u32, Vec<u8>)>> {
    let mut v = Vec::new();
    let mut at = 0;
    while buf.len() - at >= 8 {
        let word = |i: usize| u32::from_ne_bytes(buf[at + i..at + i + 4].try_into().unwrap());
        let (id, second) = (word(0), word(4));
        let size = (second >> 16) as usize;
        if size < 8 {
            bail!("a broken message");
        }
        if buf.len() - at < size {
            break;
        }
        v.push((id, second & 0xffff, buf[at + 8..at + size].to_vec()));
        at += size;
    }
    buf.drain(..at);
    Ok(v)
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
}

impl Drop for Memory {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.at as *mut _, POOL) };
    }
}

/// Connects to the desktop, puts Android's ids aside and gets what the bar needs.
fn prepare(display: &Path, memory: &Memory) -> Result<(UnixStream, Globals, u32)> {
    let s = UnixStream::connect(display).context("connecting to the desktop")?;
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
    XdgSurface { surface: u32 },
    Toplevel { xdg: u32 },
    DataManager,
    DataDevice,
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

struct Bar {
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

struct Conn {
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
    screen: (i32, i32),
    screen_known: bool,
}

fn connection(client: UnixStream, setup: std::sync::Arc<Setup>) -> Result<()> {
    let memory = Memory::new()?;
    let (server, mut conn) = match prepare(&setup.display, &memory) {
        Ok((s, g, next_id)) => (
            s,
            Some(Conn {
                setup,
                memory,
                g,
                next_id,
                free: vec![],
                kinds: HashMap::new(),
                bars: vec![],
                pointers: HashMap::new(),
                bar_touch: HashMap::new(),
                swipes: HashSet::new(),
                elsewhere: HashSet::new(),
                screen: (1280, 720),
                screen_known: false,
            }),
        ),
        Err(e) => {
            // The game matters more than its bar.
            log::warn(&format!("no title bar: {e:#}"));
            (UnixStream::connect(&setup.display).context("connecting to the desktop")?, None)
        }
    };
    let ends = [client.as_raw_fd(), server.as_raw_fd()];
    let mut incoming = [Vec::new(), Vec::new()];
    let mut held: [Vec<OwnedFd>; 2] = [Vec::new(), Vec::new()];
    let mut queues = [Queue::default(), Queue::default()]; // to the client, to the server
    let mut asked: Option<Instant> = None;
    let mut nudged = false;
    loop {
        let mut fds = ends.map(poll_in);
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
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, wait) } < 0 {
            continue;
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
            let mut to_server = Vec::new();
            conn.tick(&mut to_server);
            if asked.is_some_and(|t| t.elapsed() >= QUIET) {
                asked = None;
                let id = conn.id();
                put(&mut to_server, 1, 0, &[id]);
                nudged = true;
            }
            queues[1].push(to_server, vec![]);
        }
        for i in 0..2 {
            queues[i].send(ends[i])?;
        }
    }
}

impl Conn {
    fn id(&mut self) -> u32 {
        self.free.pop().unwrap_or_else(|| {
            self.next_id += 1;
            self.next_id - 1
        })
    }

    fn bar_of(&mut self, toplevel: u32) -> Option<&mut Bar> {
        self.bars.iter_mut().find(|b| b.toplevel == toplevel)
    }

    // -----------------------------------------------------------------------------------
    // What Android asks of the desktop

    fn request(&mut self, id: u32, op: u32, args: &[u8], out: &mut Vec<u8>) {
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
            (Some(Kind::Seat), 2) => {
                self.kinds.insert(a.u(0), Kind::Touch { seat: id });
            }
            (Some(Kind::DataManager), 1) => {
                self.kinds.insert(a.u(0), Kind::DataDevice);
            }
            (Some(Kind::TabletManager), 0) => {
                self.kinds.insert(a.u(0), Kind::TabletSeat);
            }
            // A new layer of the game goes on top: the bar has to be above it.
            (Some(Kind::Subcompositor), 1) => {
                put_bytes(out, id, op, args);
                if let Some(b) = self.bars.iter_mut().find(|b| b.parent == a.u(2)) {
                    b.layers.insert(a.u(1));
                    put(out, b.sub, 2, &[a.u(1)]);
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
                    return put_bytes(out, id, op, &string_arg("pogue"));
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
        if self.setup.windowed {
            put(out, toplevel, 12, &[]);
        }
        let start = Mode { fullscreen: !self.setup.windowed, maximized: false, active: true };
        self.bars.push(Bar {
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
            size: (0, 0),
            window: None,
            scale: 120,
            shown: 0,
            open: false,
            left: None,
            moved_at: Instant::now(),
            look: Look { dark: self.setup.dark(), ..Look::default() },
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
                Kind::TabletSeat if op == 1 => {
                    self.kinds.insert(a.u(0), Kind::TabletTool);
                }
                // (the number may have been a hidden offer's)
                Kind::TabletSeat => {
                    self.kinds.remove(&a.u(0));
                }
                // What the player copies or drags elsewhere is none of the game's business: it could
                // be a password. (A game may still copy something for the player.)
                Kind::DataDevice => {
                    if op == 0 {
                        self.kinds.insert(a.u(0), Kind::Hidden);
                        put(out, a.u(0), 2, &[]);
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
                let (screen, windowed) = (self.screen, self.setup.windowed);
                match self.bar_of(id) {
                    Some(b) => {
                        b.next = mode;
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
                        if !self.screen_known || !windowed {
                            (self.screen, self.screen_known) = ((w, h), true);
                        }
                        // The first window, of the hidden home screen, sets the size Android starts
                        // with. A change just as the game starts can pass the game by.
                        if windowed {
                            (w, h) = first_window(self.screen);
                        }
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
                    if !p.grabbed {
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
            _ => game = p.bar == 0,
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
        let hot = at.and_then(|(x, y)| bar_draw::button_at(x, y, b.size.0));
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
        let on = bar_draw::button_at(p.at.0, p.at.1, self.bars[i].size.0);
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
                    let button = bar_draw::button_at(at.0, at.1, self.bars[i].size.0);
                    self.bar_touch.insert((id, finger), (surface, Press { button, serial: a.u(0), at }));
                    self.bars[i].left = None;
                    self.bars[i].look.pressed = button;
                    self.hover(i, Some(at), out);
                    return false;
                }
                if at.1 < ZONE * 2 && self.bars.iter().any(|b| b.mode.fullscreen && b.layers.contains(&surface)) {
                    self.swipes.insert((id, finger));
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
            }
            4 => {
                self.swipes.clear();
                self.bar_touch.clear();
            }
            5 | 6 => return !self.bar_touch.contains_key(&(id, a.i(0))),
            _ => {}
        }
        true
    }

    /// Ends the game as the home button would, so that it can save. `launch` sees that and
    /// stops Android.
    fn close(&self) {
        let paths = self.setup.paths.clone();
        std::thread::spawn(move || {
            let left = Android::attach(&paths).and_then(|a| a.go_home());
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
        self.bars.iter().filter_map(|b| b.wait()).min()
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

/// The game's part of a window, before the player has chosen a size.
fn first_window(screen: (i32, i32)) -> (i32, i32) {
    (screen.0.min(1280).min(screen.0 * 4 / 5).max(320), screen.1.min(720).min(screen.1 * 4 / 5).max(180))
}

impl Bar {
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
