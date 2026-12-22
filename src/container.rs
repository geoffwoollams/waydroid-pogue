//! Starting and stopping Android: a set of namespaces with Android's /init as PID 1.
//!
//! Everything is mounted inside the container's own mount namespace, so nothing is left
//! mounted on the host, and the loop devices detach by themselves when Android stops.

use crate::paths::{ensure_dir, Paths, Session};
use crate::{binder, gpu, loopdev, props, sandbox, sys};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::ffi::CString;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const CGROUP: &str = "/sys/fs/cgroup/waydroid-pogue";
const NETNS: &str = "/run/netns/waydroid-pogue";
const DNS_ADDR: &str = "10.0.2.3";

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct State {
    pub pid: i32,
    pub start_time: u64,
    pub pasta_pid: Option<i32>,
    pub started_at_ms: u128,
}

impl State {
    pub fn load(paths: &Paths) -> Option<State> {
        let s: State = serde_json::from_slice(&std::fs::read(paths.state()).ok()?).ok()?;
        (sys::start_time(s.pid) == Some(s.start_time)).then_some(s)
    }
}

/// What the container's first process needs; copied into it by clone().
struct ChildArgs {
    system_img: PathBuf,
    vendor_img: PathBuf,
    addons: Vec<PathBuf>,
    props: PathBuf,
    data: PathBuf,
    binderfs: PathBuf,
    render_node: Option<PathBuf>,
    wayland: Option<PathBuf>,
    pulse: Option<PathBuf>,
    stage: PathBuf,
    go_read: RawFd,
    err_write: RawFd,
}

pub fn running(paths: &Paths) -> Option<State> {
    State::load(paths)
}

pub fn start(session: &Session, paths: &Paths) -> Result<State> {
    if !sys::is_root() {
        bail!("starting Android needs root (for now)");
    }
    if let Some(s) = running(paths) {
        return Ok(s);
    }
    let t0 = Instant::now();
    ensure_dir(&paths.run)?;
    let images = paths.images();
    let system_img = images.join("system.img");
    let vendor_img = images.join("vendor.img");
    for img in [&system_img, &vendor_img] {
        if !img.exists() {
            bail!("{} is missing", img.display());
        }
    }
    let data = paths.data();
    if !data.exists() {
        ensure_dir(&data)?;
    }
    // Shared with PogueHome: it notes here when the home screen comes back (a game ended).
    let pogue_dir = data.join("pogue");
    ensure_dir(&pogue_dir)?;
    let _ = std::fs::set_permissions(&pogue_dir, std::os::unix::fs::PermissionsExt::from_mode(0o777));

    let binderfs = binder::setup(&paths.run)?;
    let gpu = gpu::detect();
    let props_path = paths.run.join("waydroid.prop");
    std::fs::write(&props_path, props::generate(session, paths, gpu.as_ref())?)?;

    let mut addons: Vec<PathBuf> = std::fs::read_dir(paths.addons())
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.path().join("root")).filter(|p| p.is_dir()).collect())
        .unwrap_or_default();
    addons.sort();

    // Leftovers from a container that was killed.
    let _ = std::fs::write(Path::new(CGROUP).join("cgroup.kill"), "1");
    let _ = remove_cgroup(Path::new(CGROUP));
    let cgroup_ok = std::fs::create_dir_all(CGROUP).is_ok();

    let (go_read, go_write) = pipe()?;
    let (err_read, err_write) = pipe()?;
    let args = ChildArgs {
        system_img,
        vendor_img,
        addons,
        props: props_path,
        data,
        binderfs,
        render_node: gpu.as_ref().map(|g| g.render_node.clone()),
        wayland: session.wayland_socket(),
        pulse: session.pulse_socket(),
        stage: paths.run.join("stage"),
        go_read: go_read.as_raw(),
        err_write: err_write.as_raw(),
    };
    ensure_dir(&args.stage)?;
    let log = std::fs::File::create(paths.log())?;

    let pid = spawn(&args, log)?;
    drop(go_read);
    drop(err_write);

    let result = (|| -> Result<Option<i32>> {
        if cgroup_ok {
            std::fs::write(Path::new(CGROUP).join("cgroup.procs"), pid.to_string()).context("moving Android into its cgroup")?;
        }
        let pasta = start_network(pid, paths).context("starting networking (pasta)")?;
        // Let the container go on.
        go_write.write_byte()?;
        drop(go_write);
        // The error pipe closes on exec (success) or brings back a message.
        let msg = err_read.read_all()?;
        if !msg.is_empty() {
            bail!("{}", String::from_utf8_lossy(&msg));
        }
        Ok(pasta)
    })();
    let pasta_pid = match result {
        Ok(p) => p,
        Err(e) => {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            release_netns();
            return Err(e);
        }
    };

    let state = State {
        pid,
        start_time: sys::start_time(pid).unwrap_or(0),
        pasta_pid,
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
    if std::fs::write(Path::new(CGROUP).join("cgroup.kill"), "1").is_err() {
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
    while remove_cgroup(Path::new(CGROUP)).is_err() && Path::new(CGROUP).exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = remove_cgroup(Path::new(CGROUP));
    release_netns();
    let _ = std::fs::remove_file(paths.state());
    Ok(true)
}

fn start_network(pid: i32, paths: &Paths) -> Result<Option<i32>> {
    let Some(pasta) = which("pasta") else {
        log::warn("pasta not found: Android has no network");
        return Ok(None);
    };
    // pasta joins namespaces by name from /run/netns (AppArmor confines it to that on Ubuntu).
    let netns = Path::new(NETNS);
    ensure_dir(netns.parent().unwrap())?;
    let _ = unsafe { libc::umount2(sys::cstr(netns).as_ptr(), libc::MNT_DETACH) };
    std::fs::write(netns, b"")?;
    sys::bind(Path::new(&format!("/proc/{pid}/ns/net")), netns, false)?;
    let pidfile = paths.run.join("pasta.pid");
    let _ = std::fs::remove_file(&pidfile);
    // No ports forwarded in either direction and the host's own services out of reach
    // (--no-map-gw): Android only reaches out. DNS goes to the host's resolver through
    // DNS_ADDR, which works with a local stub resolver like systemd-resolved's. In pasta
    // mode DHCP leaves DNS out unless asked (--dhcp-dns), and giving -D would stop pasta
    // reading the host's resolv.conf, leaving nothing to forward to.
    let status = Command::new(pasta)
        .args(["--quiet", "--runas", "0:0", "-I", "eth0", "-t", "none", "-u", "none", "-T", "none", "-U", "none"])
        .args(["--no-map-gw", "--dns-forward", DNS_ADDR, "--dhcp-dns", "-P"])
        .arg(&pidfile)
        .args(["--netns", netns.file_name().unwrap().to_str().unwrap()])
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
    let flags = libc::CLONE_NEWNS | libc::CLONE_NEWPID | libc::CLONE_NEWUTS | libc::CLONE_NEWIPC | libc::CLONE_NEWNET;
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
    unsafe { libc::read(a.go_read, b.as_mut_ptr() as *mut libc::c_void, 1) };
    unsafe { libc::close(a.go_read) };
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
    let sys_loop = loopdev::attach(&a.system_img)?;
    sys::mount(Some(&sys_loop.path.to_string_lossy()), &lower, Some(loopdev::fs_type(&a.system_img)?), libc::MS_RDONLY, None)?;
    drop(sys_loop);
    if a.addons.is_empty() {
        sys::bind(&lower, &root, false)?;
    } else {
        let mut dirs: Vec<String> = a.addons.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        dirs.push(lower.to_string_lossy().into_owned());
        sys::mount(Some("overlay"), &root, Some("overlay"), libc::MS_RDONLY, Some(&format!("lowerdir={}", dirs.join(":"))))?;
    }

    // Vendor image and the generated properties.
    let ven_loop = loopdev::attach(&a.vendor_img)?;
    sys::mount(Some(&ven_loop.path.to_string_lossy()), &root.join("vendor"), Some(loopdev::fs_type(&a.vendor_img)?), libc::MS_RDONLY, None)?;
    drop(ven_loop);
    sys::bind(&a.props, &root.join("vendor/waydroid.prop"), true)?;

    sys::bind(&a.data, &root.join("data"), false)?;

    // /dev: only what Android needs.
    let dev = root.join("dev");
    sys::mount(Some("tmpfs"), &dev, Some("tmpfs"), libc::MS_NOSUID, Some("mode=0755"))?;
    // (init makes random and urandom itself, and stops if they already exist)
    for n in ["null", "zero", "full", "tty", "fuse", "uhid"] {
        let host = Path::new("/dev").join(n);
        if host.exists() {
            sys::bind_file(&host, &dev.join(n))?;
        }
    }
    if Path::new("/dev/net/tun").exists() {
        sys::bind_file(Path::new("/dev/net/tun"), &dev.join("tun"))?;
    }
    for n in binder::DEVICES {
        sys::bind_file(&a.binderfs.join(n), &dev.join(n))?;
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
    let host = b"waydroid";
    unsafe { libc::sethostname(host.as_ptr() as *const libc::c_char, host.len()) };

    // Output goes to the log until Android's init takes over.
    unsafe {
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        libc::dup2(null, 0);
        libc::dup2(log.as_raw_fd(), 1);
        libc::dup2(log.as_raw_fd(), 2);
    }
    sandbox::apply()?;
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
