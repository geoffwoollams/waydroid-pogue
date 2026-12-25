//! Hearing of changes to files and of the end of processes, instead of looking again and again.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::time::Duration;

/// Linux's inotify.
pub struct Files(OwnedFd);

impl Files {
    pub fn new() -> Option<Files> {
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
        (fd >= 0).then(|| Files(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    /// Whether changes of this kind (libc::IN_...) to it will be heard of.
    pub fn watch(&self, path: &Path, kind: u32) -> bool {
        unsafe { libc::inotify_add_watch(self.0.as_raw_fd(), crate::sys::cstr(path).as_ptr(), kind) >= 0 }
    }

    /// Whether anything has changed since this was last asked.
    pub fn changed(&self) -> bool {
        let mut any = false;
        let mut buf = [0u8; 4096];
        while unsafe { libc::read(self.0.as_raw_fd(), buf.as_mut_ptr() as *mut _, buf.len()) } > 0 {
            any = true;
        }
        any
    }
}

impl AsRawFd for Files {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

/// Something to wait on for a process's end.
pub fn process(pid: i32) -> Option<OwnedFd> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as RawFd;
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Waits until one of them has something to say, or the time is over.
pub fn wait(on: &[RawFd], most: Duration) {
    let mut fds: Vec<_> = on.iter().map(|fd| crate::bar::poll_in(*fd)).collect();
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, most.as_millis() as i32) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_change_to_a_file_is_heard_of() {
        let dir = crate::sys::test_dir("notify");
        let file = dir.join("home");
        std::fs::write(&file, "").unwrap();
        let files = Files::new().unwrap();
        assert!(files.watch(&file, libc::IN_MODIFY));
        assert!(!files.watch(&dir.join("absent"), libc::IN_MODIFY));
        assert!(!files.changed());
        std::fs::write(&file, "P 1\n").unwrap();
        let t = Instant::now();
        wait(&[files.as_raw_fd()], Duration::from_secs(20));
        assert!(t.elapsed() < Duration::from_secs(10));
        assert!(files.changed() && !files.changed());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_process_ends() {
        let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let end = process(child.id() as i32).unwrap();
        child.kill().unwrap();
        let t = Instant::now();
        wait(&[end.as_raw_fd()], Duration::from_secs(20));
        assert!(t.elapsed() < Duration::from_secs(10));
        child.wait().unwrap();
    }
}
