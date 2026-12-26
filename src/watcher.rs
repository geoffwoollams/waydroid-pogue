//! The watcher: a small process that stands in for BPF maps when Android runs as the player.
//!
//! Android counts and limits each app's network use with BPF, which only the host's root may
//! load. We need none of it, but system_server crashes (when an app is uninstalled, for one)
//! if the maps are missing. So every map is there, and always empty: the seccomp filter
//! (sandbox.rs) answers reads and writes itself, and passes on the two calls it can't answer:
//! opening a map, and asking what kind of map it is.
//!
//! It lives as long as Android does, as Android's root in Android's user namespace: that lets
//! it read the callers' memory, and keeps it from everything else of the player's.

use anyhow::Result;
use std::ffi::CStr;
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;

/// The maps in Android 13's netd.o: name, type (1 hash, 2 array), size of a key, of a value,
/// and how many. Android's own code stops if these are not what it expects.
const MAPS: [(&[u8], [u32; 4]); 10] = [
    (b"configuration_map", [2, 4, 4, 2]),
    (b"cookie_tag_map", [1, 8, 8, 10000]),
    (b"uid_counterset_map", [1, 4, 1, 4000]),
    (b"app_uid_stats_map", [1, 4, 32, 10000]),
    (b"stats_map_A", [1, 16, 32, 5000]),
    (b"stats_map_B", [1, 16, 32, 5000]),
    (b"iface_stats_map", [1, 4, 32, 1000]),
    (b"uid_owner_map", [1, 4, 8, 4000]),
    (b"uid_permission_map", [1, 4, 1, 4000]),
    (b"iface_index_name_map", [1, 4, 16, 1000]),
];
const PREFIX: &[u8] = b"/sys/fs/bpf/netd_shared/map_netd_";

/// The start of Linux's struct bpf_map_info: type, id, key size, value size, entries, flags.
const INFO: usize = 24;

/// What a map's path stands for, or None when there is no such map.
fn describe(path: &[u8]) -> Option<[u8; INFO]> {
    let name = path.strip_prefix(PREFIX)?;
    let (n, (_, [kind, key, value, entries])) = MAPS.iter().enumerate().find(|(_, m)| m.0 == name)?;
    let mut info = [0; INFO];
    for (at, v) in [*kind, n as u32 + 1, *key, *value, *entries].iter().enumerate() {
        info[at * 4..at * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    Some(info)
}

// Linux's seccomp notification interface
#[repr(C)]
struct Call {
    id: u64,
    pid: u32,
    flags: u32,
    nr: u32,
    arch: u32,
    ip: u64,
    args: [u64; 6],
}
#[repr(C)]
struct Answer {
    id: u64,
    val: i64,
    error: i32,
    flags: u32,
}
#[repr(C)]
struct AddFd {
    id: u64,
    flags: u32,
    srcfd: u32,
    newfd: u32,
    newfd_flags: u32,
}
const RECV: libc::c_ulong = 0xC050_2100;
const SEND: libc::c_ulong = 0xC018_2101;
const ID_VALID: libc::c_ulong = 0x4008_2102;
const ADDFD: libc::c_ulong = 0x4018_2103;
/// The new descriptor is also the call's answer.
const ADDFD_FLAG_SEND: u32 = 2;

const BPF_OBJ_GET: u64 = 7;

/// Starts the watcher on the seccomp filter's notifications, in Android's user namespace.
/// Returns its PID.
pub fn start(calls: OwnedFd, userns: File) -> Result<i32> {
    let null = File::options().read(true).write(true).open("/dev/null")?;
    // (this program has one thread by now, so its copy may do anything)
    let pid = unsafe { libc::fork() };
    crate::sys::check(pid, "starting the watcher")?;
    if pid > 0 {
        return Ok(pid);
    }
    unsafe {
        if libc::setns(userns.as_raw_fd(), libc::CLONE_NEWUSER) != 0 || crate::userns::become_root().is_err() {
            libc::_exit(1);
        }
        libc::setsid();
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::signal(signal, libc::SIG_DFL);
        }
        for fd in 0..3 {
            libc::dup2(null.as_raw_fd(), fd);
        }
        // Nothing else of our caller's stays open.
        libc::dup2(calls.as_raw_fd(), 3);
        libc::syscall(libc::SYS_close_range, 4 as libc::c_uint, libc::c_uint::MAX, 0);
        libc::prctl(libc::PR_SET_NAME, c"pogue-watcher".as_ptr());
        libc::chdir(c"/".as_ptr());
        run(3)
    }
}

unsafe fn run(calls: i32) -> ! {
    let mut poll = libc::pollfd { fd: calls, events: libc::POLLIN, revents: 0 };
    loop {
        // (hung up: no process of Android's is left)
        if libc::poll(&mut poll, 1, -1) > 0 && poll.revents & libc::POLLIN == 0 {
            libc::_exit(0);
        }
        let mut call: Call = std::mem::zeroed();
        if libc::ioctl(calls, RECV, &mut call) != 0 {
            continue;
        }
        let error = if call.args[0] == BPF_OBJ_GET {
            match open_map(calls, &call) {
                Some(map) => {
                    let add = AddFd {
                        id: call.id,
                        flags: ADDFD_FLAG_SEND,
                        srcfd: map.as_raw_fd() as u32,
                        newfd: 0,
                        newfd_flags: libc::O_CLOEXEC as u32,
                    };
                    if libc::ioctl(calls, ADDFD, &add) >= 0 {
                        continue;
                    }
                    libc::EMFILE
                }
                None => libc::ENOENT,
            }
        } else if tell_info(calls, &call).is_some() {
            0
        } else {
            libc::EBADF
        };
        let answer = Answer { id: call.id, val: 0, error: -error, flags: 0 };
        libc::ioctl(calls, SEND, &answer);
    }
}

/// The caller's memory. The call is looked up again once it is open: a caller that ended
/// meanwhile could have left its PID to another process.
fn memory(calls: i32, call: &Call) -> Option<File> {
    let mem = File::options().read(true).write(true).open(format!("/proc/{}/mem", call.pid)).ok()?;
    (unsafe { libc::ioctl(calls, ID_VALID, &call.id) } == 0).then_some(mem)
}

/// BPF_OBJ_GET: a file holding the map's description, which `tell_info` recognises later.
fn open_map(calls: i32, call: &Call) -> Option<File> {
    let mem = memory(calls, call)?;
    let mut at = [0; 8]; // union bpf_attr: pathname
    mem.read_exact_at(&mut at, call.args[1]).ok()?;
    let mut path = [0; 128];
    let n = mem.read_at(&mut path, u64::from_le_bytes(at)).ok()?;
    let info = describe(CStr::from_bytes_until_nul(&path[..n]).ok()?.to_bytes())?;
    let fd = unsafe { libc::memfd_create(c"bpf-map".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let map = unsafe { File::from_raw_fd(fd) };
    map.write_all_at(&info, 0).ok()?;
    Some(map)
}

/// BPF_OBJ_GET_INFO_BY_FD: copies that description to where the caller wants it.
fn tell_info(calls: i32, call: &Call) -> Option<()> {
    let mem = memory(calls, call)?;
    let mut attr = [0; 16]; // union bpf_attr: bpf_fd, info_len, info
    mem.read_exact_at(&mut attr, call.args[1]).ok()?;
    let fd = u32::from_le_bytes(attr[0..4].try_into().ok()?);
    let len = u32::from_le_bytes(attr[4..8].try_into().ok()?) as usize;
    let to = u64::from_le_bytes(attr[8..16].try_into().ok()?);
    let info = description(&format!("/proc/{}/fd/{fd}", call.pid))?;
    let mut out = vec![0; len.min(256)];
    let n = out.len().min(INFO);
    out[..n].copy_from_slice(&info[..n]);
    mem.write_all_at(&out, to).ok()
}

/// What `open_map` put in the file this link leads to. Only one of ours will do: opening anything else
/// could do something. So it is held first (O_PATH, which doesn't open it), then checked, then read.
fn description(link: &str) -> Option<[u8; INFO]> {
    use std::os::unix::fs::OpenOptionsExt;
    let held = File::options().read(true).custom_flags(libc::O_PATH).open(link).ok()?;
    let held = format!("/proc/self/fd/{}", held.as_raw_fd());
    if !std::fs::read_link(&held).ok()?.to_str()?.starts_with("/memfd:bpf-map") {
        return None;
    }
    let mut info = [0; INFO];
    File::open(&held).ok()?.read_exact_at(&mut info, 0).ok()?;
    Some(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_map_of_ours_is_read() {
        let memory = |name: &CStr| {
            let f = unsafe { File::from_raw_fd(libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC)) };
            f.write_all_at(&[7; INFO], 0).unwrap();
            f
        };
        let link = |f: &File| format!("/proc/self/fd/{}", f.as_raw_fd());
        let (ours, other) = (memory(c"bpf-map"), memory(c"other"));
        assert_eq!(description(&link(&ours)), Some([7; INFO]));
        assert_eq!(description(&link(&other)), None);
        assert_eq!(description("/proc/self/exe"), None);
    }

    #[test]
    fn maps() {
        let info = describe(b"/sys/fs/bpf/netd_shared/map_netd_stats_map_A").unwrap();
        assert_eq!((info[0], info[8], info[12]), (1, 16, 32));
        assert!(describe(b"/sys/fs/bpf/netd_shared/map_netd_stats").is_none());
        assert!(describe(b"/sys/fs/bpf/netd_shared/prog_netd_x").is_none());
        assert_eq!(std::mem::size_of::<Call>(), 80);
        assert_eq!(std::mem::size_of::<Answer>(), 24);
        assert_eq!(std::mem::size_of::<AddFd>(), 24);
    }
}
