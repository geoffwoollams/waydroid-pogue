//! Limits for everything that runs inside Android: the same as Waydroid's LXC setup.
//! Android must not load kernel modules, set the host's clock, use the host's keyrings
//! or swap, so those calls are refused or answered with a harmless "done".

use anyhow::Result;
use std::os::fd::{FromRawFd, OwnedFd};

/// Capabilities Android keeps (Waydroid's lxc.cap.keep); every other one is dropped.
const KEEP: [u32; 24] = [
    0,  // chown
    1,  // dac_override
    2,  // dac_read_search
    3,  // fowner
    4,  // fsetid
    5,  // kill
    6,  // setgid
    7,  // setuid
    8,  // setpcap
    10, // net_bind_service
    12, // net_admin
    13, // net_raw
    14, // ipc_lock
    18, // sys_chroot
    19, // sys_ptrace
    21, // sys_admin
    23, // sys_nice
    24, // sys_resource
    25, // sys_time
    27, // mknod
    30, // audit_control
    34, // syslog
    35, // wake_alarm
    36, // block_suspend
];

const AUDIT_ARCH_X86_64: u32 = 0xC000_003E;
const AUDIT_ARCH_I386: u32 = 0x4000_0003;
const AUDIT_ARCH_AARCH64: u32 = 0xC000_00B7;
const AUDIT_ARCH_ARM: u32 = 0x4000_0028;
/// The kinds of programs that run in Android here: 64-bit and 32-bit ones.
const ARCHES: [u32; 2] = if cfg!(target_arch = "aarch64") {
    [AUDIT_ARCH_AARCH64, AUDIT_ARCH_ARM]
} else {
    [AUDIT_ARCH_X86_64, AUDIT_ARCH_I386]
};
const RET_ALLOW: u32 = 0x7FFF_0000;
const RET_ERRNO: u32 = 0x0005_0000;
const X32_BIT: u32 = 0x4000_0000;

/// (syscall number, errno). errno 0 means "pretend it worked".
fn rules(arch: u32) -> &'static [(u32, u32)] {
    const EPERM: u32 = libc::EPERM as u32;
    const ENOSYS: u32 = libc::ENOSYS as u32;
    match arch {
        AUDIT_ARCH_X86_64 => &[
            (175, EPERM), (176, EPERM), (313, EPERM), // init_module, delete_module, finit_module
            (246, EPERM), (320, EPERM),               // kexec_load, kexec_file_load
            (156, EPERM),                             // _sysctl
            (304, ENOSYS),                            // open_by_handle_at
            (159, 0), (305, 0), (227, 0), (164, 0),   // adjtimex, clock_adjtime, clock_settime, settimeofday
            (248, 0), (249, 0), (250, 0),             // add_key, request_key, keyctl
            (167, 0), (168, 0),                       // swapon, swapoff
        ],
        AUDIT_ARCH_I386 => &[
            (128, EPERM), (129, EPERM), (350, EPERM), // init_module, delete_module, finit_module
            (283, EPERM), (149, EPERM),               // kexec_load, _sysctl
            (342, ENOSYS),                            // open_by_handle_at
            (124, 0), (343, 0), (405, 0),             // adjtimex, clock_adjtime, clock_adjtime64
            (264, 0), (404, 0), (79, 0), (25, 0),     // clock_settime(64), settimeofday, stime
            (286, 0), (287, 0), (288, 0),             // add_key, request_key, keyctl
            (87, 0), (115, 0),                        // swapon, swapoff
        ],
        AUDIT_ARCH_AARCH64 => &[
            (105, EPERM), (106, EPERM), (273, EPERM), // init_module, delete_module, finit_module
            (104, EPERM), (294, EPERM),               // kexec_load, kexec_file_load
            (265, ENOSYS),                            // open_by_handle_at
            (171, 0), (266, 0), (112, 0), (170, 0),   // adjtimex, clock_adjtime, clock_settime, settimeofday
            (217, 0), (218, 0), (219, 0),             // add_key, request_key, keyctl
            (224, 0), (225, 0),                       // swapon, swapoff
        ],
        AUDIT_ARCH_ARM => &[
            (128, EPERM), (129, EPERM), (379, EPERM), // init_module, delete_module, finit_module
            (347, EPERM), (401, EPERM), (149, EPERM), // kexec_load, kexec_file_load, _sysctl
            (371, ENOSYS),                            // open_by_handle_at
            (124, 0), (372, 0), (405, 0),             // adjtimex, clock_adjtime, clock_adjtime64
            (262, 0), (404, 0), (79, 0),              // clock_settime(64), settimeofday
            (309, 0), (310, 0), (311, 0),             // add_key, request_key, keyctl
            (87, 0), (115, 0),                        // swapon, swapoff
        ],
        _ => &[],
    }
}

/// One test on a system call: (argument number, mask, values it may have).
type Test = (u32, u32, &'static [u32]);

/// What to answer a system call when all the tests hold. Rules are tried in order.
type Rule = (u32, &'static [Test], u32);

const DONE: u32 = RET_ERRNO;
const NO_ENTRY: u32 = RET_ERRNO | libc::ENOENT as u32;
const REFUSED: u32 = RET_ERRNO | libc::EPERM as u32;
/// The watcher (watcher.rs) answers.
const WATCHER: u32 = 0x7FC0_0000; // SECCOMP_RET_USER_NOTIF

/// In a user namespace: calls only the host's root may make, that Android gives up over when
/// refused, though it can do without.
fn rootless_rules(arch: u32) -> &'static [Rule] {
    // Making device nodes: the ones Android needs are already there.
    const DEVICE: &[u32] = &[libc::S_IFCHR, libc::S_IFBLK];
    // Socket buffers past the host's limit: ueventd asks for the ordinary kind first.
    const SOCKET: &[u32] = &[libc::SOL_SOCKET as u32];
    const FORCE_BUFFER: &[u32] = &[libc::SO_SNDBUFFORCE as u32, libc::SO_RCVBUFFORCE as u32];
    // Priorities above the player's own: init won't start a service that is refused one, and
    // apps can crash on it. Lowering must be "done" too, or a thread that lowers itself for a
    // while (Android's do, all the time) could never come back up.
    const PRIORITY_LIMITS: &[u32] = &[libc::RLIMIT_NICE, libc::RLIMIT_RTPRIO];
    // BPF maps are there, but empty: watcher.rs explains.
    const BPF_OPEN: &[Test] = &[(0, !0, &[7, 15])]; // open, information
    const BPF_READ: &[Test] = &[(0, !0, &[1, 3, 4])]; // look up, delete, next key
    const BPF_WRITE: &[Test] = &[(0, !0, &[2, 8, 9])]; // update, attach and detach a program
    match arch {
        AUDIT_ARCH_X86_64 => &[
            (321, BPF_OPEN, WATCHER),
            (321, BPF_READ, NO_ENTRY),
            (321, BPF_WRITE, DONE),
            (321, &[], REFUSED),
            (141, &[], DONE),                                     // setpriority
            (160, &[(0, !0, PRIORITY_LIMITS)], DONE),             // setrlimit
            (302, &[(1, !0, PRIORITY_LIMITS)], DONE),             // prlimit64
            (133, &[(1, libc::S_IFMT, DEVICE)], DONE),            // mknod
            (259, &[(2, libc::S_IFMT, DEVICE)], DONE),            // mknodat
            (54, &[(1, !0, SOCKET), (2, !0, FORCE_BUFFER)], DONE), // setsockopt
        ],
        AUDIT_ARCH_I386 => &[
            (357, BPF_OPEN, WATCHER),
            (357, BPF_READ, NO_ENTRY),
            (357, BPF_WRITE, DONE),
            (357, &[], REFUSED),
            (97, &[], DONE),                           // setpriority
            (75, &[(0, !0, PRIORITY_LIMITS)], DONE),   // setrlimit
            (340, &[(1, !0, PRIORITY_LIMITS)], DONE),  // prlimit64
            (14, &[(1, libc::S_IFMT, DEVICE)], DONE),  // mknod
            (297, &[(2, libc::S_IFMT, DEVICE)], DONE), // mknodat
        ],
        AUDIT_ARCH_AARCH64 => &[
            (280, BPF_OPEN, WATCHER),
            (280, BPF_READ, NO_ENTRY),
            (280, BPF_WRITE, DONE),
            (280, &[], REFUSED),
            (140, &[], DONE),                                      // setpriority
            (164, &[(0, !0, PRIORITY_LIMITS)], DONE),              // setrlimit
            (261, &[(1, !0, PRIORITY_LIMITS)], DONE),              // prlimit64
            (33, &[(2, libc::S_IFMT, DEVICE)], DONE),              // mknodat
            (208, &[(1, !0, SOCKET), (2, !0, FORCE_BUFFER)], DONE), // setsockopt
        ],
        AUDIT_ARCH_ARM => &[
            (386, BPF_OPEN, WATCHER),
            (386, BPF_READ, NO_ENTRY),
            (386, BPF_WRITE, DONE),
            (386, &[], REFUSED),
            (97, &[], DONE),                                       // setpriority
            (75, &[(0, !0, PRIORITY_LIMITS)], DONE),               // setrlimit
            (369, &[(1, !0, PRIORITY_LIMITS)], DONE),              // prlimit64
            (14, &[(1, libc::S_IFMT, DEVICE)], DONE),              // mknod
            (324, &[(2, libc::S_IFMT, DEVICE)], DONE),             // mknodat
            (294, &[(1, !0, SOCKET), (2, !0, FORCE_BUFFER)], DONE), // setsockopt
        ],
        _ => &[],
    }
}

fn stmt(code: u16, k: u32) -> libc::sock_filter {
    libc::sock_filter { code, jt: 0, jf: 0, k }
}
fn jump(code: u16, k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

/// A seccomp program that checks the architecture (64- and 32-bit processes both
/// run in Android), then applies that architecture's rules. Anything else is allowed.
/// `watched`: Android itself, with a watcher; otherwise a command run inside it.
fn program(watched: bool, arches: [u32; 2]) -> Vec<libc::sock_filter> {
    const LD_W_ABS: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
    const JEQ: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
    const JGE: u16 = (libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K) as u16;
    const AND: u16 = (libc::BPF_ALU | libc::BPF_AND | libc::BPF_K) as u16;
    const RET: u16 = (libc::BPF_RET | libc::BPF_K) as u16;

    const FAIL: u8 = 255; // filled in below

    let mut blocks: Vec<(u32, Vec<libc::sock_filter>)> = Vec::new();
    for arch in arches {
        let mut b = vec![stmt(LD_W_ABS, 0)]; // seccomp_data.nr
        if arch == AUDIT_ARCH_X86_64 {
            // x32 system calls: refuse them all rather than check each again
            b.push(jump(JGE, X32_BIT, 0, 1));
            b.push(stmt(RET, RET_ERRNO | libc::EPERM as u32));
        }
        for &(nr, tests, answer) in rootless_rules(arch) {
            // Every test must hold; the first that doesn't leads to the next rule.
            let mut rule = Vec::new();
            for &(arg, mask, values) in tests {
                rule.push(stmt(LD_W_ABS, 16 + 8 * arg)); // low half of the argument
                rule.push(stmt(AND, mask));
                for (n, &v) in values.iter().enumerate() {
                    let left = (values.len() - 1 - n) as u8;
                    rule.push(jump(JEQ, v, left, if left > 0 { 0 } else { FAIL }));
                }
            }
            let answer = if answer == WATCHER && !watched { REFUSED } else { answer };
            rule.push(stmt(RET, answer));
            let len = rule.len();
            for (n, r) in rule.iter_mut().enumerate() {
                if r.jf == FAIL {
                    r.jf = (len - 1 - n) as u8;
                }
            }
            b.push(jump(JEQ, nr, 0, len as u8 + 1));
            b.extend(rule);
            b.push(stmt(LD_W_ABS, 0)); // the number again, for the next rule
        }
        for &(nr, errno) in rules(arch) {
            b.push(jump(JEQ, nr, 0, 1));
            b.push(stmt(RET, RET_ERRNO | errno));
        }
        b.push(stmt(RET, RET_ALLOW));
        blocks.push((arch, b));
    }
    // Header: load arch, then one test per block jumping to it.
    let mut prog = vec![stmt(LD_W_ABS, 4)]; // seccomp_data.arch
    let header_len = 1 + blocks.len() + 1;
    let mut offset = header_len;
    for (i, (arch, b)) in blocks.iter().enumerate() {
        let here = 1 + i; // index of this jump
        let jt = u8::try_from(offset - here - 1).expect("seccomp rules too long for one jump");
        prog.push(jump(JEQ, *arch, jt, 0));
        offset += b.len();
    }
    prog.push(stmt(RET, RET_ALLOW)); // unknown architecture
    for (_, b) in blocks {
        prog.extend(b);
    }
    prog
}

/// Drops capabilities from the bounding set (so the next exec runs without them),
/// sets no_new_privs and installs the system call filter. With `watched`, returns
/// where the watcher hears of system calls.
pub fn apply(watched: bool) -> Result<Option<OwnedFd>> {
    let last: u32 = std::fs::read_to_string("/proc/sys/kernel/cap_last_cap")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(40);
    for cap in 0..=last {
        if !KEEP.contains(&cap) {
            unsafe { libc::prctl(libc::PR_CAPBSET_DROP, cap as libc::c_ulong, 0, 0, 0) };
        }
    }
    crate::sys::check(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) }, "no_new_privs")?;
    let prog = program(watched, ARCHES);
    let fprog = libc::sock_fprog { len: prog.len() as u16, filter: prog.as_ptr() as *mut libc::sock_filter };
    let flags = if watched { libc::SECCOMP_FILTER_FLAG_NEW_LISTENER } else { 0 };
    let fd = unsafe { libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, flags, &fprog) } as libc::c_int;
    crate::sys::check(fd, "installing seccomp filter")?;
    Ok(watched.then(|| unsafe { OwnedFd::from_raw_fd(fd) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the filter as the kernel would.
    fn answer(watched: bool, arch: u32, nr: u32, args: [u32; 6]) -> u32 {
        let arm = [AUDIT_ARCH_AARCH64, AUDIT_ARCH_ARM];
        let prog = program(watched, if arm.contains(&arch) { arm } else { [AUDIT_ARCH_X86_64, AUDIT_ARCH_I386] });
        let (mut a, mut pc) = (0, 0);
        loop {
            let i = prog[pc];
            pc += 1;
            match (i.code as u32, i.k) {
                (0x20, 0) => a = nr,
                (0x20, 4) => a = arch,
                (0x20, k) => a = args[(k as usize - 16) / 8],
                (0x54, k) => a &= k,
                (0x15, k) => pc += if a == k { i.jt } else { i.jf } as usize,
                (0x35, k) => pc += if a >= k { i.jt } else { i.jf } as usize,
                (0x06, k) => return k,
                (c, _) => panic!("unexpected instruction {c:#x}"),
            }
        }
    }

    #[test]
    fn filter() {
        let x = |nr, args| answer(true, AUDIT_ARCH_X86_64, nr, args);
        assert_eq!(x(133, [0, libc::S_IFCHR | 0o600, 0, 0, 0, 0]), DONE);
        assert_eq!(x(133, [0, libc::S_IFIFO | 0o600, 0, 0, 0, 0]), RET_ALLOW);
        assert_eq!(x(54, [5, 1, 33, 0, 0, 0]), DONE);
        assert_eq!(x(54, [5, 0, 33, 0, 0, 0]), RET_ALLOW);
        assert_eq!(x(54, [5, 1, 8, 0, 0, 0]), RET_ALLOW);
        assert_eq!(x(302, [0, libc::RLIMIT_NOFILE, 0, 0, 0, 0]), RET_ALLOW);
        assert_eq!(x(321, [7, 0, 0, 0, 0, 0]), WATCHER);
        assert_eq!(x(321, [15, 0, 0, 0, 0, 0]), WATCHER);
        assert_eq!(x(321, [4, 0, 0, 0, 0, 0]), NO_ENTRY);
        assert_eq!(x(321, [2, 0, 0, 0, 0, 0]), DONE);
        assert_eq!(x(321, [5, 0, 0, 0, 0, 0]), REFUSED);
        assert_eq!(x(175, [0; 6]), REFUSED); // init_module
        assert_eq!(x(0, [0; 6]), RET_ALLOW); // read
        assert_eq!(answer(true, AUDIT_ARCH_I386, 357, [7, 0, 0, 0, 0, 0]), WATCHER);
        assert_eq!(answer(true, AUDIT_ARCH_I386, 128, [0; 6]), REFUSED);
        assert_eq!(answer(false, AUDIT_ARCH_X86_64, 321, [7, 0, 0, 0, 0, 0]), REFUSED);
    }
    #[test]
    fn filter_arm() {
        let a = |nr, args| answer(true, AUDIT_ARCH_AARCH64, nr, args);
        assert_eq!(a(33, [0, 0, libc::S_IFCHR | 0o600, 0, 0, 0]), DONE);
        assert_eq!(a(33, [0, 0, libc::S_IFIFO | 0o600, 0, 0, 0]), RET_ALLOW);
        assert_eq!(a(208, [5, 1, 33, 0, 0, 0]), DONE);
        assert_eq!(a(208, [5, 1, 8, 0, 0, 0]), RET_ALLOW);
        assert_eq!(a(261, [0, libc::RLIMIT_NICE as u32, 0, 0, 0, 0]), DONE);
        assert_eq!(a(261, [0, libc::RLIMIT_NOFILE as u32, 0, 0, 0, 0]), RET_ALLOW);
        assert_eq!(a(280, [7, 0, 0, 0, 0, 0]), WATCHER);
        assert_eq!(a(280, [4, 0, 0, 0, 0, 0]), NO_ENTRY);
        assert_eq!(a(280, [5, 0, 0, 0, 0, 0]), REFUSED);
        assert_eq!(a(105, [0; 6]), REFUSED); // init_module
        assert_eq!(a(63, [0; 6]), RET_ALLOW); // read
        assert_eq!(answer(true, AUDIT_ARCH_ARM, 386, [15, 0, 0, 0, 0, 0]), WATCHER);
        assert_eq!(answer(true, AUDIT_ARCH_ARM, 379, [0; 6]), REFUSED);
        assert_eq!(answer(false, AUDIT_ARCH_AARCH64, 280, [7, 0, 0, 0, 0, 0]), REFUSED);
    }
}
