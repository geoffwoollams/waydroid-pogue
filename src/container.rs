//! Starting and stopping Android: a set of namespaces with Android's /init as PID 1.
//!
//! Run by the player, those are inside a user namespace (see userns.rs) and nothing needs
//! root. Run by root, there is none, and the images are mounted rather than unpacked.
//!
//! Everything is mounted inside the container's own mount namespace, so nothing is left
//! mounted on the host, and the loop devices detach by themselves when Android stops.

use crate::paths::{ensure_dir, Display, Paths, Session};
use crate::{bar, binder, gpu, loopdev, props, sandbox, setup, sys, userns, watcher, x11};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::ffi::CString;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const CGROUPS: &str = "/sys/fs/cgroup";
const ROOT_CGROUP: &str = "/sys/fs/cgroup/waydroid-pogue";
const NETNS: &str = "/run/netns/waydroid-pogue";
const DNS_ADDR: &str = "10.0.2.3";

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct State {
    pub pid: i32,
    pub start_time: u64,
    pub pasta_pid: Option<i32>,
    /// Whether Android was started with a network.
    pub network: bool,
    pub cgroup: PathBuf,
    pub started_at_ms: u128,
}

impl State {
    pub fn load(paths: &Paths) -> Option<State> {
        let s: State = serde_json::from_slice(&std::fs::read(paths.state()).ok()?).ok()?;
        (sys::start_time(s.pid) == Some(s.start_time)).then_some(s)
    }
}

/// Laid over the system image when Android runs as the player.
const ROOTLESS_FILES: [(&str, &str); 1] =
    [("system/etc/init/bpfloader.rc", include_str!("rootless/system/etc/init/bpfloader.rc"))];

/// What the container's first process needs; copied into it by clone().
struct ChildArgs {
    system: PathBuf,
    vendor: PathBuf,
    /// In a user namespace: system and vendor are folders, not images
    rootless: bool,
    addons: Vec<PathBuf>,
    props: PathBuf,
    data: PathBuf,
    render_node: Option<PathBuf>,
    wayland: Option<PathBuf>,
    pulse: Option<PathBuf>,
    stage: PathBuf,
    go_read: RawFd,
    /// Where to send the watcher's end of the seccomp filter
    watcher: RawFd,
    err_write: RawFd,
}

pub fn running(paths: &Paths) -> Option<State> {
    State::load(paths)
}

pub fn start(session: &Session, paths: &Paths, network: bool, windowed: bool) -> Result<State> {
    if let Some(s) = running(paths) {
        return Ok(s);
    }
    let display = session.display().context("there is no desktop to show games on (neither Wayland nor X11)")?;
    let ids = if sys::is_root() {
        if display == Display::X11 {
            bail!("on an X11 desktop this can't be run as root");
        }
        None
    } else {
        let missing = setup::missing(session);
        if !missing.is_empty() {
            bail!("this computer needs `waydroid-pogue setup` run once as root (missing: {})", serde_json::to_string(&missing)?);
        }
        Some(userns::Map::new(session)?)
    };
    binder::load()?;
    ensure_dir(&paths.run)?;
    let images = paths.images();
    let system_img = images.join("system.img");
    let vendor_img = images.join("vendor.img");
    for img in [&system_img, &vendor_img] {
        if !img.exists() && (ids.is_none() || !unpacked(paths, img)) {
            bail!("{} is missing", img.display());
        }
    }
    if ids.is_some() {
        // What is inside belongs to Android's users; no one else on this computer may get
        // at it (its files can be setuid, and one of those users is the player).
        std::fs::set_permissions(&paths.root, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        unpack_images(session, paths, [("system", &system_img), ("vendor", &vendor_img)])?;
        // An image from before the title bar: its init waits for good on the input pipes.
        if paths.rootfs().join("system/system/system_ext/etc/init/init.lineage-system_ext.rc").exists() {
            bail!("the Android images are older than this program: replace them with the ones it came with");
        }
    }
    let t0 = Instant::now();
    let data = paths.data();
    if !data.exists() {
        ensure_dir(&data)?;
    }
    check_data_owner(&data, ids.is_some())?;
    // Shared with PogueHome: it notes here when the home screen comes back (a game ended).
    let pogue_dir = data.join("pogue");
    ensure_dir(&pogue_dir)?;
    let _ = std::fs::set_permissions(&pogue_dir, std::os::unix::fs::PermissionsExt::from_mode(0o777));
    let events = pogue_dir.join("home");
    // Made here so that the player can read it whichever Android user writes to it, and new
    // each time: its times are the computer's uptime, which starts over.
    let _ = std::fs::remove_file(&events);
    std::fs::write(&events, b"")?;
    std::fs::set_permissions(&events, std::os::unix::fs::PermissionsExt::from_mode(0o666))?;

    let gpu = match display {
        Display::X11 if std::env::var_os("WAYDROID_POGUE_DRM").is_none() => match x11::card(paths)? {
            x11::Card::Node(node) => gpu::usable(node),
            x11::Card::None => None,
        },
        _ => gpu::detect(),
    };
    if gpu.is_none() {
        log::info("no graphics card Android can use: drawing with the processor");
    }
    let props_path = paths.run.join("waydroid.prop");
    std::fs::write(&props_path, props::generate(session, paths, gpu.as_ref())?)?;
    // (init ignores it if others could write to it)
    std::fs::set_permissions(&props_path, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;

    let mut addons: Vec<PathBuf> = std::fs::read_dir(paths.addons())
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.path().join("root")).filter(|p| p.is_dir()).collect())
        .unwrap_or_default();
    addons.sort();

    if ids.is_none() {
        // Leftovers from a container that was killed.
        let _ = std::fs::write(Path::new(ROOT_CGROUP).join("cgroup.kill"), "1");
        let _ = remove_cgroup(Path::new(ROOT_CGROUP));
        std::fs::create_dir_all(ROOT_CGROUP).context("making Android's cgroup")?;
    }

    let (go_read, go_write) = pipe()?;
    let (err_read, err_write) = pipe()?;
    let (watcher_read, watcher_write) = std::os::unix::net::UnixStream::pair()?;
    // Android's window goes by way of the title bar. Not in Steam's game mode, where there are no
    // windows, nor as root. On X11 there is no other way.
    let gamescope = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d == "gamescope") || std::env::var_os("GAMESCOPE_WAYLAND_DISPLAY").is_some();
    let wanted = display == Display::X11 || (ids.is_some() && !gamescope && std::env::var("WAYDROID_POGUE_BAR").as_deref() != Ok("0"));
    let bar = wanted.then(|| {
        let socket = paths.run.join("window");
        let _ = std::fs::remove_file(&socket);
        let l = std::os::unix::net::UnixListener::bind(&socket).map_err(|e| log::warn(&format!("no title bar: {e}"))).ok()?;
        Some((l, socket))
    });
    let bar = bar.flatten();
    let _ = std::fs::remove_file(x11::unshared(paths));
    let args = ChildArgs {
        system: if ids.is_some() { paths.rootfs().join("system") } else { system_img },
        vendor: if ids.is_some() { paths.rootfs().join("vendor") } else { vendor_img },
        rootless: ids.is_some(),
        addons,
        props: props_path,
        data,
        render_node: gpu.as_ref().map(|g| g.render_node.clone()),
        wayland: bar.as_ref().map(|b| b.1.clone()).or(session.wayland_socket()),
        pulse: session.pulse_socket(),
        stage: paths.run.join("stage"),
        go_read: go_read.as_raw(),
        watcher: std::os::fd::AsRawFd::as_raw_fd(&watcher_write),
        err_write: err_write.as_raw(),
    };
    ensure_dir(&args.stage)?;
    let log = std::fs::File::create(paths.log())?;

    let pid = spawn(&args, log)?;
    drop(go_read);
    drop(err_write);
    drop(watcher_write);
    if let Some((listener, _)) = bar {
        bar::spawn(listener, bar::Start { container: pid, display: &display, windowed }, log_file(paths))?;
    }

    let result = (|| -> Result<(PathBuf, Option<i32>)> {
        let cgroup;
        let pasta;
        let mut userns = None;
        if let Some(ids) = &ids {
            ids.apply(pid).context("giving Android its user ids")?;
            userns = Some(std::fs::File::open(format!("/proc/{pid}/ns/user"))?);
            // systemd takes a moment: start the network meanwhile.
            let scope = Scope::ask(session, pid)?;
            pasta = if network { start_network(pid, paths, true).context("starting networking (pasta)")? } else { None };
            cgroup = scope.wait()?;
        } else {
            cgroup = PathBuf::from(ROOT_CGROUP);
            std::fs::write(cgroup.join("cgroup.procs"), pid.to_string()).context("moving Android into its cgroup")?;
            pasta = if network { start_network(pid, paths, false).context("starting networking (pasta)")? } else { None };
        }
        // Let the container go on.
        go_write.write_byte()?;
        drop(go_write);
        if let Some(userns) = userns {
            // (none comes when the container failed before that; the error pipe tells why)
            if let Some(calls) = sys::receive_fd(&watcher_read)? {
                let pid = watcher::start(calls, userns)?;
                let _ = std::fs::write(cgroup.join("cgroup.procs"), pid.to_string());
            }
        }
        // The error pipe closes on exec (success) or brings back a message.
        let msg = err_read.read_all()?;
        if !msg.is_empty() {
            bail!("{}", String::from_utf8_lossy(&msg));
        }
        Ok((cgroup, pasta))
    })();
    let (cgroup, pasta_pid) = match result {
        Ok(p) => p,
        Err(e) => {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) };
            if ids.is_none() {
                release_netns();
            }
            return Err(e);
        }
    };

    let state = State {
        pid,
        start_time: sys::start_time(pid).unwrap_or(0),
        pasta_pid,
        network,
        cgroup,
        started_at_ms: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis(),
    };
    std::fs::write(paths.state(), serde_json::to_vec(&state)?)?;
    log::info(&format!("container started in {} ms (pid {pid})", t0.elapsed().as_millis()));
    Ok(state)
}

pub fn stop(paths: &Paths) -> Result<bool> {
    let Some(state) = running(paths) else {
        let _ = std::fs::remove_file(paths.state());
        return Ok(false);
    };
    // Android keeps nothing in memory that matters: apps' files are already in the host's
    // page cache, so stopping it at once is safe and instant.
    let userns = std::fs::File::open(format!("/proc/{}/ns/user", state.pid))?;
    if std::fs::write(state.cgroup.join("cgroup.kill"), "1").is_err() {
        unsafe { libc::kill(state.pid, libc::SIGKILL) };
    }
    if let Some(p) = state.pasta_pid {
        unsafe { libc::kill(p, libc::SIGTERM) };
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while sys::start_time(state.pid) == Some(state.start_time) && Instant::now() < deadline {
        // When this process started Android, init is our child: reap it.
        unsafe { libc::waitpid(state.pid, std::ptr::null_mut(), libc::WNOHANG) };
        std::thread::sleep(Duration::from_millis(10));
    }
    // Android makes its own cgroups inside ours (uid_N/pid_N); remove them first.
    if sys::is_root() {
        remove_cgroup_wait(&state.cgroup, deadline);
        release_netns();
    } else {
        // Those belong to Android's users: remove them as Android's root.
        let _ = userns::command_in(userns, "empty-scope")?.arg(&state.cgroup).status();
    }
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

/// Unpacks the images again when they have changed (or for the first time).
fn unpack_images(session: &Session, paths: &Paths, images: [(&str, &PathBuf); 2]) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let base = paths.rootfs();
    ensure_dir(&base)?;
    let unpack = |name: &str, image: &Path| -> Result<()> {
        if !image.exists() {
            return Ok(()); // deleted once unpacked, to save space
        }
        let m = std::fs::metadata(image)?;
        let stamp = format!("{} {}.{}", m.len(), m.mtime(), m.mtime_nsec());
        let (dir, new, noted) = (base.join(name), base.join(format!("{name}.new")), base.join(format!("{name}.stamp")));
        if dir.exists() && std::fs::read_to_string(&noted).is_ok_and(|s| s == stamp) {
            return Ok(());
        }
        log::info(&format!("unpacking {} (only the first time)", image.display()));
        let _ = std::fs::remove_file(&noted);
        for old in [&dir, &new] {
            if old.exists() {
                userns::run(session, &["remove".as_ref(), old.as_os_str()])?;
            }
        }
        std::fs::create_dir(&new)?;
        userns::run(session, &["unpack".as_ref(), image.as_os_str(), new.as_os_str()]).with_context(|| format!("unpacking {}", image.display()))?;
        std::fs::rename(&new, &dir)?;
        std::fs::write(&noted, stamp)?;
        Ok(())
    };
    std::thread::scope(|s| {
        let jobs: Vec<_> = images.iter().map(|(n, i)| s.spawn(|| unpack(n, i))).collect();
        jobs.into_iter().try_for_each(|j| j.join().expect("unpacking thread"))
    })
}

/// Deletes data/ and rootfs/, which a plain `rm` can't: most of it belongs to Android's users.
pub fn purge(session: &Session, paths: &Paths) -> Result<()> {
    if running(paths).is_some() {
        bail!("Android is running: stop it first");
    }
    for dir in [paths.data(), paths.rootfs()].iter().filter(|d| d.exists()) {
        if sys::is_root() {
            std::fs::remove_dir_all(dir)?;
        } else {
            userns::run(session, &["remove".as_ref(), dir.as_os_str()])?;
        }
    }
    Ok(())
}

/// Android's files have different owners on the host when it runs as root and when it runs
/// as the player. Using one's with the other would spoil them.
fn check_data_owner(data: &Path, rootless: bool) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let owners: Vec<u32> = std::fs::read_dir(data)?.flatten().filter_map(|e| Some(e.metadata().ok()?.uid())).collect();
    if rootless && owners.contains(&0) {
        bail!("{} was made by Android running as root; scripts/data-to-rootless.py converts it", data.display());
    }
    if !rootless && owners.iter().any(|&u| u >= 100_000) {
        bail!("{} was made without root: run waydroid-pogue without sudo", data.display());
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

fn start_network(pid: i32, paths: &Paths, rootless: bool) -> Result<Option<i32>> {
    let Some(pasta) = which("pasta") else {
        log::warn("pasta not found: Android has no network");
        return Ok(None);
    };
    let target = if rootless {
        // It joins the container's user namespace as well, and runs as the player.
        vec![pid.to_string()]
    } else {
        // As root it joins namespaces by name from /run/netns (AppArmor confines it to that
        // on Ubuntu).
        let netns = Path::new(NETNS);
        ensure_dir(netns.parent().unwrap())?;
        let _ = unsafe { libc::umount2(sys::cstr(netns).as_ptr(), libc::MNT_DETACH) };
        std::fs::write(netns, b"")?;
        sys::bind(Path::new(&format!("/proc/{pid}/ns/net")), netns, false)?;
        ["--runas", "0:0", "--netns", "waydroid-pogue"].map(String::from).to_vec()
    };
    let pidfile = paths.run.join("pasta.pid");
    let _ = std::fs::remove_file(&pidfile);
    // No ports forwarded in either direction and the host's own services out of reach
    // (--no-map-gw): Android only reaches out. DNS goes to the host's resolver through
    // DNS_ADDR, which works with a local stub resolver like systemd-resolved's. In pasta
    // mode DHCP leaves DNS out unless asked (--dhcp-dns), and giving -D would stop pasta
    // reading the host's resolv.conf, leaving nothing to forward to.
    let status = Command::new(pasta)
        .args(["--quiet", "-I", "eth0", "-t", "none", "-u", "none", "-T", "none", "-U", "none"])
        .args(["--no-map-gw", "--dns-forward", DNS_ADDR, "--dhcp-dns", "-P"])
        .arg(&pidfile)
        .args(target)
        // pasta's warnings (e.g. no IPv6 nameserver) belong in the log, not the terminal.
        .stdout(std::process::Stdio::null())
        .stderr(log_file(paths))
        .status()?;
    if !status.success() {
        bail!("pasta failed ({status})");
    }
    Ok(std::fs::read_to_string(&pidfile).ok().and_then(|s| s.trim().parse().ok()))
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

fn log_file(paths: &Paths) -> std::process::Stdio {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.log())
        .map_or_else(|_| std::process::Stdio::null(), Into::into)
}

fn release_netns() {
    let netns = Path::new(NETNS);
    unsafe { libc::umount2(sys::cstr(netns).as_ptr(), libc::MNT_DETACH) };
    let _ = std::fs::remove_file(netns);
}

pub fn which(name: &str) -> Option<PathBuf> {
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
    std::env::var_os("PATH")?.to_str()?.split(':').map(|d| Path::new(d).join(name)).find(|p| p.exists())
}

// ---------------------------------------------------------------------------------------
// The container's first process

fn spawn(args: &ChildArgs, log: std::fs::File) -> Result<i32> {
    const STACK: usize = 1 << 20;
    let mut stack = vec![0u8; STACK];
    let flags = libc::CLONE_NEWNS | libc::CLONE_NEWPID | libc::CLONE_NEWUTS | libc::CLONE_NEWIPC | libc::CLONE_NEWNET
        | if args.rootless { libc::CLONE_NEWUSER } else { 0 };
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
    let mut b = [0u8; 1];
    if unsafe { libc::read(a.go_read, b.as_mut_ptr() as *mut libc::c_void, 1) } != 1 {
        bail!("cancelled");
    }
    unsafe { libc::close(a.go_read) };
    if a.rootless {
        userns::become_root()?;
    }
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
    mount_system(a, &a.system, &lower)?;
    let mut dirs: Vec<String> = a.addons.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    if a.rootless {
        let over = st.join("rootless");
        for (name, text) in ROOTLESS_FILES {
            let file = over.join(name);
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::write(file, text)?;
        }
        dirs.insert(0, over.to_string_lossy().into_owned());
    }
    if dirs.is_empty() {
        sys::bind(&lower, &root, false)?;
    } else {
        dirs.push(lower.to_string_lossy().into_owned());
        sys::mount(Some("overlay"), &root, Some("overlay"), libc::MS_RDONLY, Some(&format!("lowerdir={}", dirs.join(":"))))?;
    }

    // Vendor image and the generated properties.
    mount_system(a, &a.vendor, &root.join("vendor"))?;
    sys::bind(&a.props, &root.join("vendor/waydroid.prop"), true)?;
    allow_kernel(&root, st).context("telling Android of the kernel")?;

    sys::bind(&a.data, &root.join("data"), false)?;

    // /dev: only what Android needs.
    let dev = root.join("dev");
    sys::mount(Some("tmpfs"), &dev, Some("tmpfs"), libc::MS_NOSUID, Some("mode=0755"))?;
    // init makes random and urandom itself, and stops if they already exist. In a user
    // namespace no one can make devices: they are put here, and sandbox.rs tells init that
    // it made them.
    let more: &[&str] = if a.rootless { &["random", "urandom"] } else { &["uhid"] };
    for n in ["null", "zero", "full", "tty", "fuse"].iter().chain(more) {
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
    if Path::new("/dev/net/tun").exists() {
        sys::bind_file(Path::new("/dev/net/tun"), &dev.join("tun"))?;
    }
    let binderfs = st.join("binderfs");
    binder::mount(&binderfs)?;
    for n in binder::DEVICES {
        sys::bind_file(&binderfs.join(n), &dev.join(n))?;
    }
    if let Some(node) = &a.render_node {
        sys::bind_file(node, &dev.join("dri").join(node.file_name().unwrap()))?;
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
    if a.rootless {
        // init insists on changing this file's mode, and the host's isn't its to change.
        // Nothing in the host's boot options is meant for Android.
        let cmdline = st.join("cmdline");
        std::fs::write(&cmdline, "androidboot.hardware=panther\n")?;
        sys::bind_file(&cmdline, &root.join("proc/cmdline"))?;
    }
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
    if let Some(calls) = sandbox::apply(if a.rootless { sandbox::For::RootlessWatched } else { sandbox::For::Root })? {
        sys::send_fd(a.watcher, &calls)?;
    }
    let init = CString::new("/init").unwrap();
    let argv = [init.as_ptr(), std::ptr::null()];
    let env = [CString::new("container=lxc").unwrap(), CString::new("PATH=/system/bin:/system/xbin:/vendor/bin").unwrap()];
    let envp: Vec<*const libc::c_char> = env.iter().map(|c| c.as_ptr()).chain(std::iter::once(std::ptr::null())).collect();
    unsafe { libc::execve(init.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
    Err(std::io::Error::last_os_error()).context("starting Android's /init")
}

/// Puts an image's files, read-only, at `target`.
fn mount_system(a: &ChildArgs, from: &Path, target: &Path) -> Result<()> {
    if a.rootless {
        return sys::bind(from, target, true);
    }
    let dev = loopdev::attach(from)?;
    sys::mount(Some(&dev.path.to_string_lossy()), target, Some(loopdev::fs_type(from)?), libc::MS_RDONLY, None)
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

#[cfg(test)]
mod tests {
    use super::with_kernel;

    #[test]
    fn the_kernel_in_use_is_listed() {
        let list = "<compatibility-matrix>\n</compatibility-matrix>\n";
        let with = "<compatibility-matrix>\n    <kernel version=\"6.11.0\"/>\n</compatibility-matrix>\n";
        assert_eq!(with_kernel(list, "6.11.11-valve12-1-neptune-611\n").as_deref(), Some(with));
        assert_eq!(with_kernel(list, "6.11-rc3\n").as_deref(), Some(with));
        assert_eq!(with_kernel("", "6.11.0"), None);
    }
}
