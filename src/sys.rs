//! Thin wrappers over the system calls the runtime needs.

use anyhow::{Context, Result};
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub fn cstr(p: &Path) -> CString {
    CString::new(p.as_os_str().as_bytes()).expect("path with a NUL byte")
}

pub fn mount(src: Option<&str>, target: &Path, fstype: Option<&str>, flags: libc::c_ulong, data: Option<&str>) -> Result<()> {
    let src_c = src.map(|s| CString::new(s).unwrap());
    let fs_c = fstype.map(|s| CString::new(s).unwrap());
    let data_c = data.map(|s| CString::new(s).unwrap());
    let t = cstr(target);
    let rc = unsafe {
        libc::mount(
            src_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            t.as_ptr(),
            fs_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            flags,
            data_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr() as *const libc::c_void),
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("mount {} on {} ({})", src.unwrap_or("-"), target.display(), fstype.unwrap_or("bind")));
    }
    Ok(())
}

pub fn bind(src: &Path, target: &Path, readonly: bool) -> Result<()> {
    let s = src.to_string_lossy().into_owned();
    mount(Some(&s), target, None, libc::MS_BIND | libc::MS_REC, None)?;
    if readonly {
        // In a user namespace the host's own limits on that file system must be repeated.
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        check(unsafe { libc::statvfs(cstr(target).as_ptr(), &mut st) }, "statvfs")?;
        let mut keep = st.f_flag & (libc::ST_NOSUID | libc::ST_NODEV | libc::ST_NOEXEC | libc::ST_NOATIME | libc::ST_NODIRATIME);
        if st.f_flag & libc::ST_RELATIME != 0 {
            keep |= libc::MS_RELATIME;
        }
        mount(None, target, None, libc::MS_BIND | libc::MS_REMOUNT | libc::MS_RDONLY | keep, None)?;
    }
    Ok(())
}

/// Binds a file or device node, creating the mount point first.
pub fn bind_file(src: &Path, target: &Path) -> Result<()> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if !target.exists() {
        std::fs::File::create(target).with_context(|| format!("creating {}", target.display()))?;
    }
    bind(src, target, false)
}

pub fn check(rc: libc::c_int, what: &str) -> Result<()> {
    if rc < 0 {
        return Err(std::io::Error::last_os_error()).context(what.to_string());
    }
    Ok(())
}

/// Now, for a file's name: 2026-01-31 23-59-59
pub fn local_time() -> String {
    let mut buf = [0u8; 32];
    let n = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut t: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut t);
        libc::strftime(buf.as_mut_ptr() as *mut _, buf.len(), c"%Y-%m-%d %H-%M-%S".as_ptr(), &t)
    };
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// Replaces a file in one step: whoever reads it meanwhile finds the old or the new, never half of one.
pub fn replace(path: &Path, text: &[u8]) -> Result<()> {
    let new = path.with_extension("new");
    std::fs::write(&new, text).with_context(|| format!("writing {}", new.display()))?;
    std::fs::rename(&new, path).with_context(|| format!("replacing {}", path.display()))
}

/// Has two files or folders change places, in one go.
pub fn exchange(a: &Path, b: &Path) -> std::io::Result<()> {
    let done = unsafe { libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, cstr(a).as_ptr(), libc::AT_FDCWD, cstr(b).as_ptr(), libc::RENAME_EXCHANGE) };
    if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Has the disk hold everything written to its file system so far.
pub fn sync(folder: &Path) -> std::io::Result<()> {
    let dir = std::fs::File::open(folder)?;
    if unsafe { libc::syncfs(std::os::fd::AsRawFd::as_raw_fd(&dir)) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// The same for which names are in the folder of this. (Some file systems have no way to do it for a folder: it is as it is.)
pub fn sync_folder_of(path: &Path) {
    let _ = path.parent().and_then(|d| std::fs::File::open(d).ok()).map(|d| d.sync_all());
}

/// Replaces a file in one step, and it is on the disk before the old one goes.
pub fn replace_safely(path: &Path, text: &[u8]) -> Result<()> {
    let new = path.with_extension("new");
    std::fs::write(&new, text).with_context(|| format!("writing {}", new.display()))?;
    switch(&new, path).with_context(|| format!("replacing {}", path.display()))
}

/// A new file or folder, beside its place, takes the place of what is there. When the power goes, the old or the new one is
/// there: all of the new is on the disk before that, and the change is once this returns. Only then may an old folder go, which
/// is where the new one was, and anything say that the new one is here. After an error what was there before still is.
pub fn switch(new: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    switching::at("sync")?;
    sync(new)?;
    // (some file systems can't have them change places in one go)
    if !new.is_dir() || to.symlink_metadata().is_err() {
        std::fs::rename(new, to)?;
    } else if exchange(new, to).is_err() {
        let old = to.with_file_name(format!(".{}.old", to.file_name().unwrap_or_default().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&old);
        std::fs::rename(to, &old)?;
        if let Err(e) = std::fs::rename(new, to) {
            let _ = std::fs::rename(&old, to);
            return Err(e);
        }
        std::fs::rename(&old, new)?;
    }
    sync_folder_of(to);
    #[cfg(test)]
    switching::at("switched")?;
    Ok(())
}

/// What a test looks at, or has fail, while something is put in place: before the disk is to hold it ("sync"), and once it is
/// there, before the old one goes ("switched").
#[cfg(test)]
pub mod switching {
    type Look = Box<dyn FnMut(&str) -> std::io::Result<()>>;
    thread_local! {
        static LOOK: std::cell::RefCell<Option<Look>> = const { std::cell::RefCell::new(None) };
    }
    pub fn at(step: &str) -> std::io::Result<()> {
        LOOK.with(|l| l.borrow_mut().as_mut().map_or(Ok(()), |l| l(step)))
    }
    /// Do something with `look` called at each step of it.
    fn watched<T>(look: impl FnMut(&str) -> std::io::Result<()> + 'static, f: impl FnOnce() -> T) -> T {
        LOOK.with(|l| *l.borrow_mut() = Some(Box::new(look)));
        let r = f();
        LOOK.with(|l| *l.borrow_mut() = None);
        r
    }
    /// What `put` puts in place of something else, by what `is` says is there: the old one until the new one is on the disk, and
    /// the old one stays when the disk can't hold the new one.
    pub fn check(is: impl Fn() -> String + Clone + 'static, old: &str, new: &str, put: &dyn Fn() -> anyhow::Result<()>) {
        assert_eq!(is(), old);
        assert!(watched(|_| Err(std::io::Error::other("no disk")), put).is_err());
        assert_eq!(is(), old);
        let steps = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (seen, now) = (steps.clone(), is.clone());
        watched(move |s| {
            seen.borrow_mut().push((s.to_string(), now()));
            Ok(())
        }, put).unwrap();
        assert_eq!(*steps.borrow(), [("sync".to_string(), old.to_string()), ("switched".to_string(), new.to_string())]);
        assert_eq!(is(), new);
    }
}

/// An empty folder for one test.
#[cfg(test)]
pub fn test_dir(name: &str) -> std::path::PathBuf {
    // (tests run at the same time, and may ask for the same name)
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("waydroid-pogue-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// How many bytes are free there for this player, or 0.
pub fn free(folder: &Path) -> u64 {
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(cstr(folder).as_ptr(), &mut st) } == 0 { st.f_bavail * st.f_frsize } else { 0 }
}

pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// Start time of a process (field 22 of /proc/PID/stat), to tell a process from a later one with the same PID.
pub fn start_time(pid: i32) -> Option<u64> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &s[s.rfind(')')? + 2..];
    if rest.starts_with(['Z', 'X']) {
        return None; // ended, and only waiting for its parent to notice
    }
    rest.split(' ').nth(19)?.parse().ok()
}

/// Whether a process has ended, but for what it waits for: the first one of a container is there until the last of the others,
/// and the commands run in there, are gone.
pub fn ending(pid: i32) -> bool {
    const PF_EXITING: u32 = 4;
    let flags = || -> Option<u32> {
        let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        s[s.rfind(')')? + 2..].split(' ').nth(6)?.parse().ok()
    };
    flags().is_some_and(|f| f & PF_EXITING != 0)
}

/// A process's number in the innermost PID namespace it is in.
pub fn inner_pid(pid: i32) -> Option<i32> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    s.lines().find_map(|l| l.strip_prefix("NSpid:"))?.split_whitespace().last()?.parse().ok()
}

/// Room for one file descriptor's control message, aligned as cmsghdr needs.
type FdMessage = [u64; 8];

fn fd_message(iov: &mut libc::iovec, control: &mut FdMessage) -> libc::msghdr {
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    m.msg_iov = iov;
    m.msg_iovlen = 1;
    m.msg_control = control.as_mut_ptr() as *mut libc::c_void;
    m.msg_controllen = unsafe { libc::CMSG_SPACE(4) } as _;
    m
}

/// Hands a file descriptor to the process at the other end of a Unix socket.
pub fn send_fd(socket: RawFd, fd: &OwnedFd) -> Result<()> {
    send_fds(socket, &[0], std::slice::from_ref(fd))
}

/// The same with several, and a text they come with. (It is short, so it goes in one piece.)
pub fn send_fds(socket: RawFd, text: &[u8], fds: &[OwnedFd]) -> Result<()> {
    let mut iov = libc::iovec { iov_base: text.as_ptr() as *mut libc::c_void, iov_len: text.len() };
    let size = std::mem::size_of_val(fds) as u32;
    let mut control = vec![0u64; unsafe { libc::CMSG_SPACE(size) } as usize / 8 + 1];
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    m.msg_iov = &mut iov;
    m.msg_iovlen = 1;
    m.msg_control = control.as_mut_ptr() as *mut libc::c_void;
    m.msg_controllen = unsafe { libc::CMSG_SPACE(size) } as _;
    unsafe {
        let c = libc::CMSG_FIRSTHDR(&m);
        (*c).cmsg_level = libc::SOL_SOCKET;
        (*c).cmsg_type = libc::SCM_RIGHTS;
        (*c).cmsg_len = libc::CMSG_LEN(size) as _;
        for (n, fd) in fds.iter().enumerate() {
            (libc::CMSG_DATA(c) as *mut RawFd).add(n).write_unaligned(fd.as_raw_fd());
        }
        check(libc::sendmsg(socket, &m, libc::MSG_NOSIGNAL) as libc::c_int, "sending file descriptors")
    }
}

/// Takes the file descriptor `send_fd` sent, or None when the other end closed instead.
pub fn receive_fd(socket: &impl AsRawFd) -> Result<Option<OwnedFd>> {
    let mut byte = 0u8;
    let mut iov = libc::iovec { iov_base: &mut byte as *mut u8 as *mut libc::c_void, iov_len: 1 };
    let mut control = FdMessage::default();
    let mut m = fd_message(&mut iov, &mut control);
    unsafe {
        check(libc::recvmsg(socket.as_raw_fd(), &mut m, libc::MSG_CMSG_CLOEXEC) as libc::c_int, "receiving a file descriptor")?;
        let c = libc::CMSG_FIRSTHDR(&m);
        if c.is_null() || (*c).cmsg_type != libc::SCM_RIGHTS {
            return Ok(None);
        }
        Ok(Some(OwnedFd::from_raw_fd((libc::CMSG_DATA(c) as *const RawFd).read_unaligned())))
    }
}
