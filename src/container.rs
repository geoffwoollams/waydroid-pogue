//! Starting and stopping Android: a set of namespaces with Android's /init as PID 1.
//!
//! Those are inside a user namespace (see userns.rs), so nothing needs root.
//!
//! Everything is mounted inside the container's own mount namespace, so nothing is left
//! mounted on the host.

use crate::paths::{ensure_dir, real, Display, Paths, Session};
use crate::show::Show;
use crate::{bar, binder, gpu, props, sandbox, setup, shared, sys, userns, watcher, x11};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::ffi::CString;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const CGROUPS: &str = "/sys/fs/cgroup";
const DNS_ADDR: &str = "10.0.2.3";

/// What Android may reach.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Network {
    Internet,
    /// What this computer reaches by its default route: nothing on it, in its networks, or in a VPN that links computers.
    Remote,
    /// The networks this computer is in, and VPNs.
    Local,
    None,
}

impl Network {
    pub const OPTIONS: [&str; 3] = ["--no-network", "--local-network", "--internet-only"];

    /// What was asked for, if anything was: otherwise the settings say (access.rs).
    pub fn of(args: &[String]) -> Option<Network> {
        let has = |o: &str| args.iter().any(|a| a == o);
        // (neither of the two that leave each other nothing)
        if has("--no-network") || has("--local-network") && has("--internet-only") {
            return Some(Network::None);
        }
        if has("--internet-only") { Some(Network::Remote) } else { has("--local-network").then_some(Network::Local) }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct State {
    pub pid: i32,
    pub start_time: u64,
    /// Whether Android was started with a network.
    pub network: bool,
    /// Whether that is only the local one.
    #[serde(default)]
    pub local: bool,
    /// Whether that is only the internet.
    #[serde(default)]
    pub remote: bool,
    /// Whether single games can be kept to the internet: pasta knows the address that filter.rs gives them.
    #[serde(default)]
    pub marks: bool,
    /// The games that the network was asked for on the command line (access.rs).
    #[serde(default)]
    pub asked: Vec<String>,
    /// Whether some games are kept from it.
    #[serde(default)]
    pub blocks: bool,
    pub cgroup: PathBuf,
    /// Whose Android it is (Paths::root), and the program that started it. (Not there: started by version 6 or older.)
    #[serde(default)]
    pub home: PathBuf,
    #[serde(default)]
    pub program: PathBuf,
}

impl State {
    pub fn reaches(&self) -> Network {
        match (self.network, self.local, self.remote) {
            (false, ..) => Network::None,
            (_, true, _) => Network::Local,
            (_, _, true) => Network::Remote,
            _ => Network::Internet,
        }
    }
    /// The home's running Android.
    pub fn load(paths: &Paths) -> Option<State> {
        State::any(&paths.run).filter(|s| s.is_of(paths) != Some(false) && !sys::ending(s.pid))
    }
    /// The running Android noted in this folder, whosever it is.
    fn any(run: &Path) -> Option<State> {
        let s: State = serde_json::from_slice(&std::fs::read(run.join("state.json")).ok()?).ok()?;
        (sys::start_time(s.pid) == Some(s.start_time)).then_some(s)
    }
    /// Whether it is this home's: its /data is. None: there is no telling.
    fn is_of(&self, paths: &Paths) -> Option<bool> {
        use std::os::unix::fs::MetadataExt;
        let folder = |p: PathBuf| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
        match (folder(format!("/proc/{}/root/data", self.pid).into()), folder(paths.data())) {
            (Some(its), Some(ours)) => Some(its == ours),
            _ if self.home.as_os_str().is_empty() => None,
            _ => Some(real(&self.home) == real(&paths.root)),
        }
    }
    pub fn save(&self, paths: &Paths) -> Result<()> {
        sys::replace(&paths.state(), &serde_json::to_vec(self)?)
    }
}

/// Laid over the system image: Android isn't run by the computer's root here.
const ROOTLESS_FILES: [(&str, &str); 1] =
    [("system/etc/init/bpfloader.rc", include_str!("rootless/system/etc/init/bpfloader.rc"))];

/// What the container's first process needs; copied into it by clone().
struct ChildArgs {
    system: PathBuf,
    vendor: PathBuf,
    addons: Vec<PathBuf>,
    /// Android's side of the graphics card's driver: root/ is laid over the system image, vendor/ over the vendor image.
    driver: Option<PathBuf>,
    /// ICU's libraries for ARM programs, laid over the add-ons.
    icu: Option<PathBuf>,
    /// Android's side of MIDI keyboards (midi.rs), laid over the system image.
    midi: Option<PathBuf>,
    /// Whether Android's start-up scripts are changed (rc.rs). WAYDROID_POGUE_RC=0 runs them as they are, for comparing.
    quick: bool,
    props: PathBuf,
    data: PathBuf,
    /// The graphics card's: where they are in Android's /dev too.
    gpu_devices: Vec<PathBuf>,
    wayland: Option<PathBuf>,
    pulse: Option<PathBuf>,
    stage: PathBuf,
    go_read: RawFd,
    /// The parent's end of the same pipe, to close: the child must notice when the parent is gone
    go_write: RawFd,
    /// Where to send the watcher's end of the seccomp filter
    watcher: RawFd,
    err_write: RawFd,
}

pub fn running(paths: &Paths) -> Option<State> {
    State::load(paths)
}

/// The same, but not where it may be another home's.
pub fn surely_running(paths: &Paths) -> bool {
    State::any(&paths.run).is_some_and(|s| s.is_of(paths) == Some(true))
}

/// The Androids that are open and not in this home's folder, or not this home's.
fn others(paths: &Paths) -> Vec<State> {
    let folders = paths.run.parent().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten();
    let folders = folders.filter(|e| e.file_name().to_string_lossy().starts_with("waydroid-pogue")).map(|e| e.path());
    folders.filter_map(|run| State::any(&run).filter(|s| run != paths.run || s.is_of(paths) == Some(false))).collect()
}

/// An error while an Android is running that these programs started, whichever home it is of: they can't be replaced then.
pub fn stopped(paths: &Paths, programs: &[&Path]) -> Result<()> {
    if running(paths).is_some() {
        bail!("Android is running: `waydroid-pogue stop` it first");
    }
    let of = |s: &State| s.program.as_os_str().is_empty() || programs.iter().any(|p| real(p) == real(&s.program));
    match others(paths).into_iter().find(of) {
        Some(s) if s.home.as_os_str().is_empty() => bail!("another Android is open: close it first"),
        Some(s) => bail!("another Android is open, with the games in {}: close it first", s.home.display()),
        None => Ok(()),
    }
}

/// Held while Android is being started, so that two commands at once can't start two on the same
/// data. (A lock of this kind isn't passed on to child processes.)
pub fn lock(paths: &Paths) -> Result<std::fs::File> {
    ensure_dir(&paths.run)?;
    let file = std::fs::File::create(paths.run.join("lock"))?;
    let mut whole: libc::flock = unsafe { std::mem::zeroed() };
    whole.l_type = libc::F_WRLCK as _;
    sys::check(unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&file), libc::F_SETLKW, &whole) }, "waiting for another start")?;
    Ok(file)
}

/// Who starts a command, for a program that lets only one of its own work at a time: `stop --unused`, which it calls between them,
/// doesn't count one that it left behind when it was killed.
const BY: &str = "WAYDROID_POGUE_BY";
/// The bytes of the lock: the first for commands of the player's, the second for those of such a program.
const PLAYERS: (i64, i64) = (0, 1);
const PROGRAMS: (i64, i64) = (1, 1);
const EVERYBODY: (i64, i64) = (0, 2);
static USED: std::sync::OnceLock<std::fs::File> = std::sync::OnceLock::new();

/// Until this program ends, `stop --unused` leaves Android alone. Waits for one that is at work. (As above, not passed on.)
pub fn in_use(paths: &Paths) -> Result<()> {
    if USED.get().is_none() {
        let file = use_file(paths)?;
        let ours = if std::env::var_os(BY).is_some_and(|b| !b.is_empty()) { PROGRAMS } else { PLAYERS };
        sys::check(use_lock(&file, libc::F_RDLCK as _, libc::F_SETLKW, ours), "waiting for a stop")?;
        let _ = USED.set(file);
    }
    Ok(())
}

/// Stops the Android that this command started, unless another one has come to use it meanwhile.
pub fn stop_ours(paths: &Paths) -> Result<bool> {
    // (nobody comes any more while it stops: the lock goes when this program ends)
    if USED.get().is_some_and(|file| use_lock(file, libc::F_WRLCK as _, libc::F_SETLK, EVERYBODY) != 0) {
        log::info("another command uses Android: it stays");
        return Ok(false);
    }
    stop(paths)
}

/// None while another program plays or installs with this Android. Nobody starts to as long as it is kept.
pub fn unused(paths: &Paths) -> Result<Option<std::fs::File>> {
    let file = use_file(paths)?;
    if use_lock(&file, libc::F_WRLCK as _, libc::F_SETLK, PLAYERS) == 0 {
        return Ok(Some(file));
    }
    let e = std::io::Error::last_os_error();
    if matches!(e.raw_os_error(), Some(libc::EAGAIN | libc::EACCES)) { Ok(None) } else { Err(e).context("looking whether Android is in use") }
}

fn use_file(paths: &Paths) -> Result<std::fs::File> {
    ensure_dir(&paths.run)?;
    Ok(std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(paths.run.join("used"))?)
}

fn use_lock(file: &std::fs::File, kind: libc::c_short, how: libc::c_int, bytes: (i64, i64)) -> libc::c_int {
    let mut whole: libc::flock = unsafe { std::mem::zeroed() };
    (whole.l_type, whole.l_start, whole.l_len) = (kind, bytes.0, bytes.1);
    unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(file), how, &whole) }
}

/// Waits for the last processes of this home's Android if it crashed just now, or was ended by something else.
fn gone(paths: &Paths) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while let Some(s) = State::any(&paths.run).filter(|s| sys::ending(s.pid) && s.is_of(paths) != Some(false)) {
        if Instant::now() > deadline {
            bail!("Android ended, but some of its processes are still there");
        }
        // (it is our child if this process started it)
        unsafe { libc::waitpid(s.pid, std::ptr::null_mut(), libc::WNOHANG) };
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

pub fn start(session: &Session, paths: &Paths, network: Network, show: Show) -> Result<State> {
    let _lock = lock(paths)?;
    gone(paths)?;
    if let Some(s) = running(paths) {
        return Ok(s);
    }
    for other in others(paths) {
        // (nothing of the folder it is noted in may change)
        if State::any(&paths.run).is_some_and(|s| s.pid == other.pid) {
            bail!("another Android is open, started by an older waydroid-pogue: close it first");
        }
        if other.is_of(paths) == Some(true) {
            bail!("another Android is open with the same games ({}): close it first", other.home.display());
        }
    }
    let display = session.display().context("there is no desktop to show games on (neither Wayland nor X11)")?;
    if let Some(home) = [&paths.root, paths.system_home()].into_iter().find(|h| h.to_string_lossy().contains([',', ':'])) {
        // (they separate overlayfs's options)
        bail!("Android can't run from {}: its path has a comma or a colon in it", home.display());
    }
    userns::check_tools()?;
    let missing = setup::missing(session);
    if !missing.is_empty() {
        bail!("this computer needs `waydroid-pogue setup` run once as root (missing: {})", serde_json::to_string(&missing)?);
    }
    let ids = userns::Map::new(session)?;
    let images = paths.images();
    let system_img = images.join("system.img");
    let vendor_img = images.join("vendor.img");
    for img in [&system_img, &vendor_img] {
        if paths.system.is_none() && !img.exists() && !unpacked(paths, img) {
            bail!("{} is missing", img.display());
        }
    }
    if let Some((_, why)) = crate::setup::unsupported() {
        bail!("{why}");
    }
    // What is inside belongs to Android's users; no one else on this computer may get
    // at it (its files can be setuid, and one of those users is the player).
    ensure_dir(&paths.root)?;
    std::fs::set_permissions(&paths.root, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let _system = system(session, paths, [("system", &system_img), ("vendor", &vendor_img)])?;
    crate::ending::listen();
    let t0 = Instant::now();
    let data = paths.data();
    ensure_dir(&data)?;
    // Shared with PogueHome: it notes here when the home screen comes back (a game ended).
    let pogue_dir = data.join("pogue");
    ensure_dir(&pogue_dir)?;
    let _ = std::fs::set_permissions(&pogue_dir, std::os::unix::fs::PermissionsExt::from_mode(0o1777));
    // Made here, as the player's: a folder, whatever is there now.
    own_folder(&pogue_dir.join("icons"))?;
    let events = pogue_dir.join("home");
    // Made here so that the player can read it whichever Android user writes to it, and new
    // each time: its times are the computer's uptime, which starts over.
    let _ = std::fs::remove_file(&events);
    std::fs::write(&events, b"")?;
    std::fs::set_permissions(&events, std::os::unix::fs::PermissionsExt::from_mode(0o666))?;

    let mut cards = match display {
        Display::X11 if std::env::var_os("WAYDROID_POGUE_DRM").is_none() => x11::cards(paths)?,
        _ => gpu::all(),
    };
    if let Some(n) = cards.iter().position(|g| crate::setup::apps_can_use(session, &g.render_node)) {
        for g in cards.drain(..n) {
            log::info(&format!("Android may not use the {} card yet: `sudo waydroid-pogue setup` allows it", g.kernel_driver));
        }
    }
    let gpu = cards.into_iter().next();
    if gpu.is_none() {
        log::info("no graphics card Android can use: drawing with the processor");
        if let Some(v) = gpu::unknown_driver() {
            log::info(&format!("(NVIDIA's driver here is {v}: nvidia/drivers, beside this program, lists those it knows)"));
        }
    }
    let props_path = paths.run.join("waydroid.prop");
    let wanted = display == Display::X11 || std::env::var("WAYDROID_POGUE_BAR").as_deref() != Ok("0");
    std::fs::write(&props_path, props::generate(session, paths, gpu.as_ref(), wanted)?)?;
    // (init ignores it if others could write to it)
    std::fs::set_permissions(&props_path, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;

    let driver = gpu.as_ref().filter(|g| g.is_nvidia()).and_then(|_| gpu::nvidia_folder());
    // The libhoudini there is brings newer ICU libraries, which crash on Android 13: its own go over them.
    let icu = beside("icu70-arm").filter(|_| paths.addons().join("houdini").exists());
    let midi = beside(crate::midi::FOLDER);
    for d in driver.iter().chain(&icu).chain(&midi) {
        for_everyone(d);
    }
    let mut addons: Vec<PathBuf> = std::fs::read_dir(paths.addons())
        .map(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.path().join("root"))
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default();
    addons.sort();

    let (go_read, go_write) = pipe()?;
    let (err_read, err_write) = pipe()?;
    let (watcher_read, watcher_write) = std::os::unix::net::UnixStream::pair()?;
    // Android's window goes by way of the title bar's process, which has the menu too. On X11, as in
    // Steam's game mode, there is no other way.
    let bar = wanted.then(|| {
        let socket = paths.run.join("window");
        let _ = std::fs::remove_file(&socket);
        let l = std::os::unix::net::UnixListener::bind(&socket).map_err(|e| log::warn(&format!("no title bar: {e}"))).ok()?;
        Some((l, socket))
    });
    let bar = bar.flatten();
    for old in [x11::unshared(paths), paths.playing(), paths.shown()] {
        let _ = std::fs::remove_file(old);
    }
    let args = ChildArgs {
        system: paths.rootfs().join("system"),
        vendor: paths.rootfs().join("vendor"),
        addons,
        driver,
        icu,
        midi,
        quick: std::env::var("WAYDROID_POGUE_RC").as_deref() != Ok("0"),
        props: props_path,
        data,
        gpu_devices: gpu.map(|g| [vec![g.render_node], g.devices].concat()).unwrap_or_default(),
        wayland: bar.as_ref().map(|b| b.1.clone()).or(session.wayland_socket()),
        pulse: session.pulse_socket(),
        stage: paths.run.join("stage"),
        go_read: go_read.as_raw(),
        go_write: go_write.as_raw(),
        watcher: std::os::fd::AsRawFd::as_raw_fd(&watcher_write),
        err_write: err_write.as_raw(),
    };
    ensure_dir(&args.stage)?;
    let log = std::fs::File::create(paths.log())?;

    let pid = spawn(&args, log)?;
    drop(go_read);
    drop(err_write);
    drop(watcher_write);
    // (it waits for the go: ending without that, it is no longer there either)
    shared::note(paths, pid)?;
    bar::spawn(bar.map(|b| b.0), bar::Start { container: pid, display: &display, show, run: &paths.run }, log_file(paths))?;

    let mut marks = false;
    let result = (|| -> Result<PathBuf> {
        ids.apply(pid).context("giving Android its user ids")?;
        let userns = std::fs::File::open(format!("/proc/{pid}/ns/user"))?;
        // systemd takes a moment: start the network meanwhile.
        let scope = Scope::ask(session, pid)?;
        if network != Network::None {
            marks = start_network(pid, paths, network)?;
            if !paths.settled().exists() {
                // The first time it is paused before Android runs: settle lets it go on.
                signal_network(paths, &[libc::SIGSTOP]);
            }
        }
        let cgroup = scope.wait()?;
        // Let the container go on.
        go_write.write_byte()?;
        drop(go_write);
        // (none comes when the container failed before that; the error pipe tells why)
        if let Some(calls) = sys::receive_fd(&watcher_read)? {
            let pid = watcher::start(calls, userns)?;
            let _ = std::fs::write(cgroup.join("cgroup.procs"), pid.to_string());
        }
        // The error pipe closes on exec (success) or brings back a message.
        let msg = err_read.read_all()?;
        if !msg.is_empty() {
            bail!("{}", String::from_utf8_lossy(&msg));
        }
        Ok(cgroup)
    })();
    let cgroup = match result {
        Ok(p) => p,
        Err(e) => {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) };
            stop_network(paths);
            return Err(e);
        }
    };

    let state = State {
        pid,
        start_time: sys::start_time(pid).unwrap_or(0),
        network: network != Network::None,
        local: network == Network::Local,
        remote: network == Network::Remote,
        marks,
        asked: Vec::new(),
        blocks: false,
        cgroup,
        home: real(&paths.root),
        program: std::env::current_exe().unwrap_or_default(),
    };
    state.save(paths)?;
    log::info(&format!("container started in {} ms (pid {pid})", t0.elapsed().as_millis()));
    Ok(state)
}

/// Ends Android's first start: it gets its network only now that it has been told not to ask Google
/// whether it is online (android.rs).
pub fn settle(paths: &Paths) -> Result<()> {
    let _lock = lock(paths)?;
    running(paths).context("Android is not running")?;
    signal_network(paths, &[libc::SIGCONT]);
    Ok(std::fs::write(paths.settled(), "")?)
}

pub fn stop(paths: &Paths) -> Result<bool> {
    let Some(state) = running(paths) else {
        gone(paths)?;
        if State::any(&paths.run).is_some() {
            return Ok(false); // another home's: all that is in the folder is its
        }
        stop_network(paths);
        let _ = std::fs::remove_file(paths.state());
        return Ok(false);
    };
    // Android keeps nothing in memory that matters: apps' files are already in the host's
    // page cache, so stopping it at once is safe and instant.
    let userns = std::fs::File::open(format!("/proc/{}/ns/user", state.pid))?;
    if std::fs::write(state.cgroup.join("cgroup.kill"), "1").is_err() {
        unsafe { libc::kill(state.pid, libc::SIGKILL) };
    }
    stop_network(paths);
    let deadline = Instant::now() + Duration::from_secs(5);
    while sys::start_time(state.pid) == Some(state.start_time) && Instant::now() < deadline {
        // When this process started Android, init is our child: reap it.
        unsafe { libc::waitpid(state.pid, std::ptr::null_mut(), libc::WNOHANG) };
        std::thread::sleep(Duration::from_millis(10));
    }
    // Android makes cgroups of its own inside ours (uid_N/pid_N). They belong to its users: remove
    // them as Android's root.
    let _ = userns::command_in(userns, "empty-scope")?.arg(&state.cgroup).status();
    let _ = std::fs::remove_file(paths.state());
    Ok(true)
}

/// Removes the cgroups Android made inside its scope. The scope's own is left to systemd,
/// which forgets to end the scope if the folder goes before it has seen it empty.
pub fn empty_scope(dir: &Path, deadline: Instant) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            remove_cgroup_wait(&e.path(), deadline);
        }
    }
}

/// Removes a stopped Android's cgroup, waiting for its last processes to go.
fn remove_cgroup_wait(dir: &Path, deadline: Instant) {
    while remove_cgroup(dir).is_err() && dir.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Whether an image has been unpacked, so that the image itself is no longer needed.
pub fn unpacked(paths: &Paths, image: &Path) -> bool {
    image.file_stem().is_some_and(|n| paths.rootfs().join(n).with_extension("stamp").exists())
}

/// Makes a folder. Anything else in its place goes; one that is there stays as it is.
fn own_folder(path: &Path) -> Result<()> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir()) {
        std::fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
    }
    ensure_dir(path)
}

/// What an image is known by once it is unpacked.
fn stamp(image: &Path) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(image)?;
    Ok(format!("{} {}.{}", m.len(), m.mtime(), m.mtime_nsec()))
}

/// Whether what is unpacked is of another image than the one that is there now, or missing. (An image may be deleted once it
/// is unpacked, to save space.)
fn outdated(paths: &Paths, name: &str, image: &Path) -> bool {
    let (dir, noted) = (paths.rootfs().join(name), paths.rootfs().join(format!("{name}.stamp")));
    let is = std::fs::read_to_string(noted).ok().filter(|_| dir.exists());
    match stamp(image) {
        Ok(wanted) => is != Some(wanted),
        Err(_) => is.is_none(),
    }
}

/// Sees to it that Android is unpacked, and that it stays as it is until what is returned goes.
fn system(session: &Session, paths: &Paths, images: [(&str, &PathBuf); 2]) -> Result<shared::Held> {
    let Some(home) = &paths.system else {
        if images.iter().any(|(n, i)| outdated(paths, n, i)) {
            let _changing = shared::changing(paths, false)?;
            unpack_images(session, paths, images)?;
        }
        return shared::reading(paths);
    };
    let there = || images.iter().all(|(n, _)| paths.rootfs().join(n).is_dir() && paths.rootfs().join(format!("{n}.stamp")).exists());
    if !there() {
        bail!("there is no Android in {} to share yet: start that one first", home.display());
    }
    let held = shared::reading(paths)?;
    if !there() || images.iter().any(|(n, i)| outdated(paths, n, i)) {
        bail!("the Android in {} is of another version than its images: start that one first", home.display());
    }
    let of = |n: &str| std::fs::read_to_string(paths.rootfs().join(format!("{n}.stamp")));
    let now = format!("{}\n{}\n", of("system")?, of("vendor")?);
    if std::fs::read_to_string(paths.ran()).ok().as_deref() != Some(&now) {
        forget_system(paths);
        std::fs::write(paths.ran(), now)?;
    }
    Ok(held)
}

/// What Android noted about its own apps: it goes by their dates, which are the same in every image.
fn forget_system(paths: &Paths) {
    let _ = std::fs::remove_dir_all(paths.data().join("system/package_cache"));
}

/// Unpacks the images again when they have changed (or for the first time).
fn unpack_images(session: &Session, paths: &Paths, images: [(&str, &PathBuf); 2]) -> Result<()> {
    let base = paths.rootfs();
    ensure_dir(&base)?;
    let unpack = |name: &str, image: &Path| -> Result<()> {
        if !image.exists() {
            return Ok(()); // deleted once unpacked, to save space
        }
        let stamp = stamp(image)?;
        let (dir, new, noted) = (base.join(name), base.join(format!("{name}.new")), base.join(format!("{name}.stamp")));
        if dir.exists() && std::fs::read_to_string(&noted).is_ok_and(|s| s == stamp) {
            return Ok(());
        }
        log::info(&format!("unpacking {} (only the first time)", image.display()));
        crate::window::step(crate::texts::text("Getting Android ready. This is only needed once…"));
        let _ = std::fs::remove_file(&noted);
        for old in [&dir, &new] {
            if old.exists() {
                userns::run(session, &["remove".as_ref(), old.as_os_str()])?;
            }
        }
        std::fs::create_dir(&new)?;
        userns::run(session, &["unpack".as_ref(), image.as_os_str(), new.as_os_str()]).with_context(|| format!("unpacking {}", image.display()))?;
        forget_system(paths);
        crate::sys::switch(&new, &dir)?;
        std::fs::write(&noted, stamp)?;
        // It was an add-on once: an old one would be laid over Android's own.
        if dir.join("system/product/app/webview").is_dir() && crate::addon::take_out(paths, "webview")? {
            log::info("add-on webview removed: Android has it now");
        }
        Ok(())
    };
    std::thread::scope(|s| {
        let jobs: Vec<_> = images.iter().map(|(n, i)| s.spawn(|| unpack(n, i))).collect();
        jobs.into_iter().try_for_each(|j| j.join().expect("unpacking thread"))
    })
}

/// Deletes the games, and data/ and rootfs/, which a plain `rm` can't: most of it belongs to
/// Android's users. (Another home's Android stays.)
pub fn purge(session: &Session, paths: &Paths) -> Result<()> {
    if running(paths).is_some() {
        bail!("Android is running: stop it first");
    }
    let rootfs = paths.root.join("rootfs");
    let _changing = if paths.system.is_none() && rootfs.exists() { Some(shared::changing(paths, false)?) } else { None };
    for dir in [paths.data(), rootfs].iter().filter(|d| d.exists()) {
        userns::run(session, &["remove".as_ref(), dir.as_os_str()])?;
    }
    for f in [paths.apps(), paths.settled(), paths.ran()].iter().filter(|f| f.exists()) {
        std::fs::remove_file(f)?;
    }
    if paths.icons().exists() {
        std::fs::remove_dir_all(paths.icons())?;
    }
    // (one that can't be read stays: it may keep games from the internet)
    if let Some(mut access) = paths.access().exists().then(|| crate::access::Settings::load(paths).ok()).flatten() {
        access.forget_games();
        access.save(paths)?;
    }
    Ok(())
}

/// A cgroup of Android's own, from the player's systemd: a scope it leaves to us (Delegate).
struct Scope {
    pid: i32,
    name: String,
    call: std::process::Child,
}

impl Scope {
    fn ask(session: &Session, pid: i32) -> Result<Scope> {
        let name = format!("waydroid-pogue-{pid}.scope");
        let call = Command::new("busctl")
            .args(["--user", "--quiet", "call", "org.freedesktop.systemd1", "/org/freedesktop/systemd1"])
            .args(["org.freedesktop.systemd1.Manager", "StartTransientUnit", "ssa(sv)a(sa(sv))", &name, "fail", "4"])
            .args(["Description", "s", "Android (waydroid-pogue)"])
            .args(["Delegate", "b", "true"])
            .args(["CollectMode", "s", "inactive-or-failed"])
            .args(["PIDs", "au", "1", &pid.to_string(), "0"])
            .env("XDG_RUNTIME_DIR", &session.runtime_dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .context("running busctl (systemd)")?;
        Ok(Scope { pid, name, call })
    }

    /// Waits until the process is in it. Returns the cgroup's folder.
    fn wait(self) -> Result<PathBuf> {
        let out = self.call.wait_with_output()?;
        if !out.status.success() {
            bail!("systemd gave Android no cgroup: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(c) = cgroup_of(self.pid).filter(|c| c.ends_with(&self.name)) {
                return Ok(c);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        bail!("systemd did not put Android in its cgroup")
    }
}

/// The folder of a process's cgroup.
pub fn cgroup_of(pid: i32) -> Option<PathBuf> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let path = s.lines().find_map(|l| l.strip_prefix("0::/"))?;
    Some(Path::new(CGROUPS).join(path))
}

/// Signals the pasta that `start_network` started last, if it is still there.
fn signal_network(paths: &Paths, signals: &[libc::c_int]) {
    let pidfile = paths.run.join("pasta.pid");
    let Some(pid) = std::fs::read_to_string(&pidfile).ok().and_then(|s| s.trim().parse::<i32>().ok()) else { return };
    // Not some later process with its number: the file's name is among its arguments.
    let args = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    if args.split(|&b| b == 0).any(|a| a == pidfile.as_os_str().as_encoded_bytes()) {
        for &s in signals {
            unsafe { libc::kill(pid, s) };
        }
    }
}

/// pasta ends by itself when Android does, but not while it is paused.
fn stop_network(paths: &Paths) {
    signal_network(paths, &[libc::SIGTERM, libc::SIGCONT]);
}

/// Whether it can keep single games to the internet.
fn start_network(pid: i32, paths: &Paths, network: Network) -> Result<bool> {
    let Some(pasta) = which("pasta") else {
        log::warn("pasta not found: Android has no network");
        return Ok(false);
    };
    let ours = ours(&pasta);
    if !ours {
        match network {
            Network::Local => bail!("the system's pasta can't keep Android to the local network"),
            Network::Remote => bail!("the system's pasta can't keep Android to the internet"),
            _ => {}
        }
        log::warn("using the system's pasta: Android can reach services on this computer's other addresses");
    }
    let pidfile = paths.run.join("pasta.pid");
    stop_network(paths); // one left paused by an Android that died on its first start
    let _ = std::fs::remove_file(&pidfile);
    // No ports forwarded in either direction and the host's own services out of reach
    // (--no-map-gw, on all of its addresses with patches/passt): Android only reaches out. DNS goes to the host's resolver through
    // DNS_ADDR, which works with a local stub resolver like systemd-resolved's. In pasta
    // mode DHCP leaves DNS out unless asked (--dhcp-dns), and giving -D would stop pasta
    // reading the host's resolv.conf, leaving nothing to forward to.
    let status = Command::new(pasta)
        .args(["--quiet", "-I", "eth0", "-t", "none", "-u", "none", "-T", "none", "-U", "none"])
        // (these are patches/passt's too)
        .args((network == Network::Local).then_some("--local-only"))
        .args((network == Network::Remote).then_some("--internet-only"))
        .args(crate::filter::FROM.iter().filter(|_| ours).flat_map(|a| ["--internet-only-from".into(), a.to_string()]))
        .args(["--no-map-gw", "--dns-forward", DNS_ADDR, "--dhcp-dns", "-P"])
        .arg(&pidfile)
        // It joins the container's user namespace as well, and runs as the player.
        .arg(pid.to_string())
        // pasta's warnings (e.g. no IPv6 nameserver) belong in the log, not the terminal.
        .stdout(std::process::Stdio::null())
        .stderr(log_file(paths))
        .status()
        .context("starting networking (pasta)")?;
    if !status.success() {
        bail!("pasta failed ({status})");
    }
    Ok(ours)
}

/// Removes a cgroup and every cgroup inside it (deepest first).
fn remove_cgroup(dir: &Path) -> std::io::Result<()> {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_type().map_or(false, |t| t.is_dir()) {
                let _ = remove_cgroup(&e.path());
            }
        }
    }
    std::fs::remove_dir(dir)
}

pub fn log_file(paths: &Paths) -> std::process::Stdio {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.log())
        .map_or_else(|_| std::process::Stdio::null(), Into::into)
}

pub fn which(name: &str) -> Option<PathBuf> {
    beside(name).or_else(|| std::env::var_os("PATH")?.to_str()?.split(':').map(|d| Path::new(d).join(name)).find(|p| p.exists()))
}

/// Lets Android's users read what is in this folder, and no others write to it, however it was unpacked.
fn for_everyone(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(m) = std::fs::symlink_metadata(path) else { return };
    let (mode, wanted) = (m.permissions().mode(), if m.is_dir() { 0o555 } else { 0o444 });
    if m.is_symlink() {
        return;
    }
    // (Android's init passes over files that others could write to)
    if mode & wanted != wanted || mode & 0o022 != 0 {
        let _ = std::fs::set_permissions(path, PermissionsExt::from_mode((mode | wanted) & !0o022));
    }
    for e in m.is_dir().then(|| std::fs::read_dir(path).ok()).flatten().into_iter().flatten().flatten() {
        for_everyone(&e.path());
    }
}

/// Whether `which` found it among this program's own.
fn ours(program: &Path) -> bool {
    program.file_name().and_then(|n| n.to_str()).and_then(beside).as_deref() == Some(program)
}

/// A program that came with this one.
pub fn beside(name: &str) -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("WAYDROID_POGUE_LIBEXEC") {
        let p = Path::new(&dir).join(name);
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let p = exe.with_file_name(name);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------
// The container's first process

fn spawn(args: &ChildArgs, log: std::fs::File) -> Result<i32> {
    const STACK: usize = 1 << 20;
    let mut stack = vec![0u8; STACK];
    let flags = libc::CLONE_NEWNS | libc::CLONE_NEWPID | libc::CLONE_NEWUTS | libc::CLONE_NEWIPC | libc::CLONE_NEWNET
        | libc::CLONE_NEWUSER;
    let payload = Box::new((args as *const ChildArgs, log));
    extern "C" fn entry(arg: *mut libc::c_void) -> libc::c_int {
        let (args, log) = unsafe { *Box::from_raw(arg as *mut (*const ChildArgs, std::fs::File)) };
        let args = unsafe { &*args };
        let err = match child(args, log) {
            Ok(never) => match never {},
            Err(e) => format!("{e:#}"),
        };
        unsafe { libc::write(args.err_write, err.as_ptr() as *const libc::c_void, err.len()) };
        127
    }
    let pid = unsafe {
        libc::clone(
            entry,
            stack.as_mut_ptr().add(STACK) as *mut libc::c_void,
            flags | libc::SIGCHLD,
            Box::into_raw(payload) as *mut libc::c_void,
        )
    };
    if pid < 0 {
        return Err(std::io::Error::last_os_error()).context("creating the container (clone)");
    }
    Ok(pid)
}

fn child(a: &ChildArgs, log: std::fs::File) -> Result<std::convert::Infallible> {
    use std::os::fd::AsRawFd;
    // Wait for the parent: cgroup and network first.
    unsafe { libc::close(a.go_write) };
    let mut b = [0u8; 1];
    if unsafe { libc::read(a.go_read, b.as_mut_ptr() as *mut libc::c_void, 1) } != 1 {
        bail!("cancelled");
    }
    unsafe { libc::close(a.go_read) };
    userns::become_root()?;
    unsafe { libc::setsid() };
    sys::check(unsafe { libc::unshare(libc::CLONE_NEWCGROUP) }, "new cgroup namespace")?;
    sys::mount(None, Path::new("/"), None, libc::MS_REC | libc::MS_PRIVATE, None)?;

    let st = &a.stage;
    sys::mount(Some("tmpfs"), st, Some("tmpfs"), 0, Some("mode=0755"))?;
    let lower = st.join("system");
    let root = st.join("root");
    std::fs::create_dir_all(&lower)?;
    std::fs::create_dir_all(&root)?;

    // System image, with add-ons laid over it.
    sys::bind(&a.system, &lower, true)?;
    let over = st.join("rootless");
    for (name, text) in ROOTLESS_FILES {
        let file = over.join(name);
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(file, text)?;
    }
    // (what came with this program by a path without the signs that mean something to overlay)
    let own = |from: &Option<PathBuf>, name: &str| -> Result<Option<PathBuf>> {
        let Some(from) = from else { return Ok(None) };
        let to = st.join(name);
        std::fs::create_dir_all(&to)?;
        sys::bind(from, &to, true)?;
        Ok(Some(to))
    };
    let (driver, icu, midi) = (own(&a.driver, "driver")?, own(&a.icu, "icu")?, own(&a.midi, "midi")?);
    let own_roots: Vec<_> = driver.iter().chain(&icu).chain(&midi).map(|d| d.join("root")).collect();
    if a.quick {
        // (the one Android would read: an add-on's, if it has one)
        for name in crate::rc::FILES {
            let theirs = own_roots.iter().chain(&a.addons).chain([&lower]).map(|d| d.join(name)).find(|f| f.exists());
            if let Some(new) = theirs.and_then(|f| std::fs::read_to_string(f).ok()).and_then(|text| crate::rc::quicker(&text)) {
                let file = over.join(name);
                std::fs::create_dir_all(file.parent().unwrap())?;
                std::fs::write(file, new)?;
            }
        }
    }
    let dirs: Vec<_> = [&over].into_iter().chain(&own_roots).chain(&a.addons).chain([&lower]).map(|p| p.to_string_lossy()).collect();
    sys::mount(Some("overlay"), &root, Some("overlay"), libc::MS_RDONLY, Some(&format!("lowerdir={}", dirs.join(":"))))?;

    // Vendor image and the generated properties.
    match &driver {
        Some(d) => {
            let options = format!("lowerdir={}:{}", d.join("vendor").display(), a.vendor.display());
            sys::mount(Some("overlay"), &root.join("vendor"), Some("overlay"), libc::MS_RDONLY, Some(&options))?;
        }
        None => sys::bind(&a.vendor, &root.join("vendor"), true)?,
    }
    sys::bind(&a.props, &root.join("vendor/waydroid.prop"), true)?;
    allow_kernel(&root, st).context("telling Android of the kernel")?;
    show_videos(&root, st).context("letting Android's player show videos")?;

    sys::bind(&a.data, &root.join("data"), false)?;

    // /dev: only what Android needs.
    let dev = root.join("dev");
    sys::mount(Some("tmpfs"), &dev, Some("tmpfs"), libc::MS_NOSUID, Some("mode=0755"))?;
    // In a user namespace no one can make devices: random and urandom are put here too, and
    // sandbox.rs tells init that it made them.
    for n in ["null", "zero", "full", "tty", "fuse", "random", "urandom"] {
        let host = Path::new("/dev").join(n);
        if host.exists() {
            sys::bind_file(&host, &dev.join(n))?;
        }
    }
    // Where the display driver makes its pipes for the mouse, keyboard and touch. It runs as
    // Android's system user (1000) and can't make the folder itself; without it, games get no
    // input. (1004 is Android's group for input.)
    let input = dev.join("input");
    std::fs::create_dir_all(&input)?;
    std::fs::set_permissions(&input, std::os::unix::fs::PermissionsExt::from_mode(0o775))?;
    std::os::unix::fs::chown(&input, Some(1000), Some(1004)).context("giving Android its input folder")?;
    // The controllers: pads.rs puts links to them in there. The way to them is open to the system user alone, who is the
    // player and can read what the player can.
    let pads = dev.join("pads");
    std::fs::create_dir(&pads)?;
    if Path::new("/dev/input").is_dir() {
        std::fs::create_dir(pads.join("input"))?;
        sys::bind(Path::new("/dev/input"), &pads.join("input"), false)?;
    }
    std::fs::set_permissions(&pads, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    std::os::unix::fs::chown(&pads, Some(1000), Some(1000)).context("closing the controllers to games")?;
    if Path::new("/dev/net/tun").exists() {
        sys::bind_file(Path::new("/dev/net/tun"), &dev.join("tun"))?;
    }
    let binderfs = st.join("binderfs");
    binder::mount(&binderfs)?;
    for n in binder::DEVICES {
        sys::bind_file(&binderfs.join(n), &dev.join(n))?;
    }
    for node in &a.gpu_devices {
        sys::bind_file(node, &dev.join(node.strip_prefix("/dev").context("the graphics card's device file")?))?;
    }
    if let Ok(heaps) = std::fs::read_dir("/dev/dma_heap") {
        for h in heaps.filter_map(|e| e.ok()) {
            sys::bind_file(&h.path(), &dev.join("dma_heap").join(h.file_name()))?;
        }
    }
    let pts = dev.join("pts");
    std::fs::create_dir_all(&pts)?;
    sys::mount(Some("devpts"), &pts, Some("devpts"), libc::MS_NOSUID | libc::MS_NOEXEC, Some("newinstance,ptmxmode=0666,mode=0620"))?;
    std::os::unix::fs::symlink("pts/ptmx", dev.join("ptmx"))?;

    sys::mount(Some("proc"), &root.join("proc"), Some("proc"), libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC, None)?;
    // init insists on changing this file's mode, and the host's isn't its to change.
    // Nothing in the host's boot options is meant for Android.
    let cmdline = st.join("cmdline");
    std::fs::write(&cmdline, "androidboot.hardware=panther\n")?;
    sys::bind_file(&cmdline, &root.join("proc/cmdline"))?;
    sys::mount(Some("sysfs"), &root.join("sys"), Some("sysfs"), libc::MS_RDONLY | libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC, None)?;
    let _ = sys::mount(Some("cgroup2"), &root.join("sys/fs/cgroup"), Some("cgroup2"), libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC, None);

    for d in ["tmp", "var", "run", "mnt_extra"] {
        let p = root.join(d);
        if p.is_dir() {
            sys::mount(Some("tmpfs"), &p, Some("tmpfs"), libc::MS_NODEV, None)?;
        }
    }
    let xdg = root.join(props::XDG_RUNTIME_DIR.trim_start_matches('/'));
    std::fs::create_dir_all(&xdg)?;
    // The player's display and sound: for Android's display driver (the system user, 1000) and
    // sound driver (group audio, 1005). Games go through those, so none can listen in directly.
    std::os::unix::fs::chown(&xdg, Some(1000), Some(1005)).context("closing the display and sound to games")?;
    std::fs::set_permissions(&xdg, std::os::unix::fs::PermissionsExt::from_mode(0o710))?;
    if let Some(w) = &a.wayland {
        sys::bind_file(w, &xdg.join(props::WAYLAND_DISPLAY))?;
    }
    if let Some(p) = &a.pulse {
        sys::bind_file(p, &xdg.join("pulse/native"))?;
    }

    // Into Android's root.
    let root_c = sys::cstr(&root);
    sys::check(unsafe { libc::chdir(root_c.as_ptr()) }, "chdir to new root")?;
    let dot = CString::new(".").unwrap();
    sys::check(unsafe { libc::syscall(libc::SYS_pivot_root, dot.as_ptr(), dot.as_ptr()) as libc::c_int }, "pivot_root")?;
    sys::check(unsafe { libc::umount2(dot.as_ptr(), libc::MNT_DETACH) }, "detaching the old root")?;
    let slash = CString::new("/").unwrap();
    sys::check(unsafe { libc::chdir(slash.as_ptr()) }, "chdir /")?;
    let host = b"localhost";
    unsafe { libc::sethostname(host.as_ptr() as *const libc::c_char, host.len()) };

    // Output goes to the log until Android's init takes over.
    unsafe {
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        libc::dup2(null, 0);
        libc::dup2(log.as_raw_fd(), 1);
        libc::dup2(log.as_raw_fd(), 2);
    }
    if let Some(calls) = sandbox::apply(true)? {
        sys::send_fd(a.watcher, &calls)?;
    }
    let init = CString::new("/init").unwrap();
    let argv = [init.as_ptr(), std::ptr::null()];
    let env = [CString::new("container=lxc").unwrap(), CString::new("PATH=/system/bin:/system/xbin:/vendor/bin").unwrap()];
    let envp: Vec<*const libc::c_char> = env.iter().map(|c| c.as_ptr()).chain(std::iter::once(std::ptr::null())).collect();
    unsafe { libc::execve(init.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
    Err(std::io::Error::last_os_error()).context("starting Android's /init")
}

// ---------------------------------------------------------------------------------------

struct Fd(OwnedFd);
impl Fd {
    fn as_raw(&self) -> RawFd {
        use std::os::fd::AsRawFd;
        self.0.as_raw_fd()
    }
    fn write_byte(&self) -> Result<()> {
        sys::check(unsafe { libc::write(self.as_raw(), b"g".as_ptr() as *const libc::c_void, 1) } as libc::c_int, "pipe write")
    }
    fn read_all(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = unsafe { libc::read(self.as_raw(), buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e.into());
            }
            if n == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&buf[..n as usize]);
        }
    }
}

fn pipe() -> Result<(Fd, Fd)> {
    let mut fds = [0; 2];
    sys::check(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, "pipe")?;
    Ok(unsafe { (Fd(OwnedFd::from_raw_fd(fds[0])), Fd(OwnedFd::from_raw_fd(fds[1]))) })
}

pub mod log {
    pub fn info(m: &str) {
        if std::env::var_os("WAYDROID_POGUE_QUIET").is_none() {
            eprintln!("waydroid-pogue: {m}");
        }
    }
    pub fn warn(m: &str) {
        eprintln!("waydroid-pogue: warning: {m}");
    }
}

/// Android warns the player, over the game, if its kernel isn't one of those its makers list. The
/// image lists none (image/phone.py), and here the one in use is added.
fn allow_kernel(root: &Path, st: &Path) -> Result<()> {
    // (3: the level the image's drivers are of)
    let list = root.join("system/etc/vintf/compatibility_matrix.3.xml");
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease")?;
    let text = with_kernel(&std::fs::read_to_string(&list)?, &release).context("unexpected list of kernels")?;
    let ours = st.join("kernels.xml");
    std::fs::write(&ours, text)?;
    sys::bind_file(&ours, &list)
}

fn with_kernel(list: &str, release: &str) -> Option<String> {
    let mut numbers = release.split(|c: char| !c.is_ascii_digit()).map(|n| n.parse::<u32>().ok());
    let (major, minor) = (numbers.next()??, numbers.next()??);
    let end = list.rfind("</compatibility-matrix>")?;
    Some(format!("{}    <kernel version=\"{major}.{minor}.0\"/>\n{}", &list[..end], &list[end..]))
}

/// Android's media player draws videos itself, for which it needs the graphics card. That is open to the group every app is
/// in (setup.rs), but the player isn't an app: without it, it ends at the first picture.
fn show_videos(root: &Path, st: &Path) -> Result<()> {
    let service = root.join("system/etc/init/mediaserver.rc");
    let text = in_group(&std::fs::read_to_string(&service)?, "everybody").context("unexpected mediaserver.rc")?;
    let ours = st.join("mediaserver.rc");
    std::fs::write(&ours, text)?;
    std::fs::set_permissions(&ours, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
    sys::bind_file(&ours, &service)
}

/// The service of an init file, in one more group.
fn in_group(service: &str, group: &str) -> Option<String> {
    let line = service.lines().find(|l| l.trim_start().starts_with("group "))?;
    Some(service.replacen(line, &format!("{line} {group}"), 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_gets_a_group() {
        let text = "service media /system/bin/mediaserver\n    user media\n    group audio camera\n    ioprio rt 4\n";
        assert_eq!(in_group(text, "everybody").unwrap(), text.replace("camera", "camera everybody"));
        assert_eq!(in_group("service media /system/bin/mediaserver\n", "everybody"), None);
    }

    #[test]
    fn a_folder_is_one() {
        let dir = crate::sys::test_dir("folder");
        let (other, icons) = (dir.join("other"), dir.join("icons"));
        std::fs::create_dir(&other).unwrap();
        for to in [&other, &dir.join("nowhere")] {
            std::os::unix::fs::symlink(to, &icons).unwrap();
            super::own_folder(&icons).unwrap();
            assert!(std::fs::symlink_metadata(&icons).unwrap().is_dir());
            std::fs::write(icons.join("a.png"), "").unwrap();
            super::own_folder(&icons).unwrap();
            assert!(icons.join("a.png").exists());
            std::fs::remove_dir_all(&icons).unwrap();
        }
        assert!(other.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A process that stands for an Android, noted in `run` as `home`'s.
    fn pretend(run: &Path, home: &Path, program: &str) -> (std::process::Child, State) {
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        let pid = child.id() as i32;
        let state = State {
            pid,
            start_time: sys::start_time(pid).unwrap(),
            network: false,
            local: false,
            remote: false,
            marks: false,
            asked: vec![],
            blocks: false,
            cgroup: "/nonexistent".into(),
            home: home.into(),
            program: program.into(),
        };
        ensure_dir(run).unwrap();
        state.save(&Paths { root: home.into(), run: run.into(), system: None }).unwrap();
        (child, state)
    }

    #[test]
    fn another_homes_android_is_left_alone() {
        let dir = crate::sys::test_dir("two");
        let of = |home: &str, run: &str| Paths { root: dir.join(home), run: dir.join(run), system: None };
        let (one, two) = (of("one", "waydroid-pogue"), of("two", "waydroid-pogue-2"));
        let (mut a, _) = pretend(&one.run, &one.root, "/opt/a");
        assert!(running(&one).is_some() && surely_running(&one) && running(&two).is_none());
        assert!(!stop(&two).unwrap());
        let (mut b, _) = pretend(&two.run, &two.root, "/opt/b");
        // the program that is running can't be replaced, another can
        let error = |programs: &[&str]| {
            let programs: Vec<&Path> = programs.iter().map(Path::new).collect();
            stopped(&of("three", "waydroid-pogue-3"), &programs).err().map(|e| e.to_string())
        };
        assert!(error(&["/opt/x", "/opt/b"]).unwrap().contains(two.root.to_str().unwrap()) && error(&["/opt/x"]).is_none());
        // one that is noted in this home's folder, but isn't its: neither used nor stopped, and nothing of its is removed
        let lost = Paths { root: dir.join("two"), run: one.run.clone(), system: None };
        std::fs::write(lost.run.join("pasta.pid"), "x").unwrap();
        assert!(running(&lost).is_none() && !surely_running(&lost) && !stop(&lost).unwrap() && one.state().exists());
        let session = Session { uid: 0, gid: 0, user: "player".into(), home: dir.clone(), runtime_dir: dir.clone(), wayland_display: None };
        let e = start(&session, &lost, Network::None, Show { windowed: true, menu: false }).unwrap_err().to_string();
        assert!(e.starts_with("another Android is open"), "{e}");
        // and one with the same games by another way
        let same = Paths { root: dir.join("one"), run: dir.join("waydroid-pogue-1"), system: None };
        let e = start(&session, &same, Network::None, Show { windowed: true, menu: false }).unwrap_err().to_string();
        assert!(e.starts_with("another Android is open with the same games"), "{e}");

        assert!(a.try_wait().unwrap().is_none() && b.try_wait().unwrap().is_none());
        assert!(stop(&two).unwrap() && running(&two).is_none() && running(&one).is_some());
        for c in [&mut a, &mut b] {
            let _ = c.kill();
            let _ = c.wait();
        }
        assert!(running(&one).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_kernel_in_use_is_listed() {
        let list = "<compatibility-matrix>\n</compatibility-matrix>\n";
        let with = "<compatibility-matrix>\n    <kernel version=\"6.11.0\"/>\n</compatibility-matrix>\n";
        assert_eq!(with_kernel(list, "6.11.11-valve12-1-neptune-611\n").as_deref(), Some(with));
        assert_eq!(with_kernel(list, "6.11-rc3\n").as_deref(), Some(with));
        assert_eq!(with_kernel("", "6.11.0"), None);
    }

    #[test]
    fn what_android_may_reach() {
        let of = |a: &[&str]| Network::of(&a.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        assert_eq!((of(&["launch", "a.b"]), of(&["a.b", "--local-network"])), (None, Some(Network::Local)));
        // (the stricter one)
        assert_eq!(of(&["--local-network", "--no-network"]), Some(Network::None));
        assert_eq!((of(&["a.b", "--internet-only"]), of(&["--internet-only", "--local-network"])), (Some(Network::Remote), Some(Network::None)));
        // (as an older one wrote it)
        let old: State = serde_json::from_str(r#"{"pid":1,"start_time":2,"network":true,"cgroup":"/x"}"#).unwrap();
        assert_eq!(old.reaches(), Network::Internet);
    }
}
