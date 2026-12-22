//! Binder devices for Android, from a private binderfs instance.

use crate::sys;
use anyhow::{bail, Context, Result};
use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Command;

pub const DEVICES: [&str; 3] = ["binder", "hwbinder", "vndbinder"];

#[repr(C)]
struct BinderfsDevice {
    name: [u8; 256],
    major: u32,
    minor: u32,
}

// _IOWR('b', 1, struct binderfs_device)
const BINDER_CTL_ADD: libc::c_ulong = 0xC108_6201;

/// Whether the kernel has binderfs (its module loaded, when it is one).
pub fn available() -> bool {
    has_filesystem("binder")
}

fn has_filesystem(name: &str) -> bool {
    std::fs::read_to_string("/proc/filesystems")
        .map(|s| s.lines().any(|l| l.split_whitespace().last() == Some(name)))
        .unwrap_or(false)
}

/// Loads the binder module if need be, which only root can do.
pub fn load() -> Result<()> {
    if !available() && sys::is_root() {
        let _ = Command::new("modprobe").arg("binder_linux").status();
    }
    if !available() {
        let hint = if sys::is_root() { "" } else { " (or its module is not loaded; `waydroid-pogue setup`, as root, loads it)" };
        bail!("this Linux kernel has no binderfs (CONFIG_ANDROID_BINDERFS){hint}; Android apps cannot run without it");
    }
    Ok(())
}

/// Mounts a binderfs with Android's three devices. A user namespace may do this too.
pub fn mount(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    if !sys::is_mountpoint(dir)? {
        sys::mount(Some("binder"), dir, Some("binder"), 0, None).context("mounting binderfs")?;
    }
    for name in DEVICES {
        if dir.join(name).exists() {
            continue;
        }
        let ctl = OpenOptions::new().read(true).write(true).open(dir.join("binder-control"))?;
        let mut dev = BinderfsDevice { name: [0; 256], major: 0, minor: 0 };
        dev.name[..name.len()].copy_from_slice(name.as_bytes());
        let rc = unsafe { libc::ioctl(ctl.as_raw_fd(), BINDER_CTL_ADD, &mut dev) };
        if rc < 0 {
            return Err(std::io::Error::last_os_error()).with_context(|| format!("creating binder device {name}"));
        }
    }
    // Android's service managers and apps run as ordinary users.
    for name in DEVICES {
        std::fs::set_permissions(dir.join(name), std::os::unix::fs::PermissionsExt::from_mode(0o666))?;
    }
    Ok(())
}
