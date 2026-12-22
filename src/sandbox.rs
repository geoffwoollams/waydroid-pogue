//! Limits for everything that runs inside Android: the same as Waydroid's LXC setup.
//! Android must not load kernel modules, set the host's clock, use the host's keyrings
//! or swap, so those calls are refused or answered with a harmless "done".

use anyhow::Result;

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
        _ => &[],
    }
}

fn stmt(code: u16, k: u32) -> libc::sock_filter {
    libc::sock_filter { code, jt: 0, jf: 0, k }
}
fn jump(code: u16, k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

/// A seccomp program that checks the architecture (64- and 32-bit x86 processes both
/// run in Android), then applies that architecture's rules. Anything else is allowed.
fn program() -> Vec<libc::sock_filter> {
    const LD_W_ABS: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
    const JEQ: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
    const JGE: u16 = (libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K) as u16;
    const RET: u16 = (libc::BPF_RET | libc::BPF_K) as u16;

    let native = if cfg!(target_arch = "aarch64") { AUDIT_ARCH_AARCH64 } else { AUDIT_ARCH_X86_64 };
    let mut blocks: Vec<(u32, Vec<libc::sock_filter>)> = Vec::new();
    for arch in [native, AUDIT_ARCH_I386] {
        if arch == AUDIT_ARCH_I386 && native != AUDIT_ARCH_X86_64 {
            continue;
        }
        let mut b = vec![stmt(LD_W_ABS, 0)]; // seccomp_data.nr
        if arch == AUDIT_ARCH_X86_64 {
            // x32 system calls: refuse them all rather than check each again
            b.push(jump(JGE, X32_BIT, 0, 1));
            b.push(stmt(RET, RET_ERRNO | libc::EPERM as u32));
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
        let jt = (offset - here - 1) as u8;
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
/// sets no_new_privs and installs the system call filter.
pub fn apply() -> Result<()> {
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
    let prog = program();
    let fprog = libc::sock_fprog { len: prog.len() as u16, filter: prog.as_ptr() as *mut libc::sock_filter };
    crate::sys::check(
        unsafe { libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &fprog as *const _ as libc::c_ulong, 0, 0) },
        "installing seccomp filter",
    )?;
    Ok(())
}
