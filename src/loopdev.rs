//! Read-only loop devices that go away by themselves once unmounted.

use anyhow::{Context, Result};
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

const LOOP_SET_FD: libc::c_ulong = 0x4C00;
const LOOP_SET_STATUS64: libc::c_ulong = 0x4C04;
const LOOP_CONFIGURE: libc::c_ulong = 0x4C0A;
const LOOP_CTL_GET_FREE: libc::c_ulong = 0x4C82;
const LO_FLAGS_READ_ONLY: u32 = 1;
const LO_FLAGS_AUTOCLEAR: u32 = 4;

#[repr(C)]
struct LoopInfo64 {
    lo_device: u64,
    lo_inode: u64,
    lo_rdevice: u64,
    lo_offset: u64,
    lo_sizelimit: u64,
    lo_number: u32,
    lo_encrypt_type: u32,
    lo_encrypt_key_size: u32,
    lo_flags: u32,
    lo_file_name: [u8; 64],
    lo_crypt_name: [u8; 64],
    lo_encrypt_key: [u8; 32],
    lo_init: [u64; 2],
}

#[repr(C)]
struct LoopConfig {
    fd: u32,
    block_size: u32,
    info: LoopInfo64,
    reserved: [u64; 8],
}

/// An attached loop device. Keep it until the file system on it is mounted:
/// with autoclear, the device detaches when the last user (this, then the mount) lets go.
pub struct Loop {
    pub path: PathBuf,
    _dev: File,
}

pub fn attach(image: &Path) -> Result<Loop> {
    let backing = File::open(image).with_context(|| format!("opening {}", image.display()))?;
    let ctl = OpenOptions::new().read(true).write(true).open("/dev/loop-control").context("opening /dev/loop-control")?;
    for _ in 0..20 {
        let n = unsafe { libc::ioctl(ctl.as_raw_fd(), LOOP_CTL_GET_FREE) };
        if n < 0 {
            return Err(std::io::Error::last_os_error()).context("finding a free loop device");
        }
        let path = PathBuf::from(format!("/dev/loop{n}"));
        let dev = OpenOptions::new().read(true).open(&path).with_context(|| format!("opening {}", path.display()))?;
        let mut info: LoopInfo64 = unsafe { std::mem::zeroed() };
        info.lo_flags = LO_FLAGS_READ_ONLY | LO_FLAGS_AUTOCLEAR;
        let name = image.as_os_str().as_encoded_bytes();
        let len = name.len().min(63);
        info.lo_file_name[..len].copy_from_slice(&name[..len]);
        let cfg = LoopConfig { fd: backing.as_raw_fd() as u32, block_size: 0, info, reserved: [0; 8] };
        let rc = unsafe { libc::ioctl(dev.as_raw_fd(), LOOP_CONFIGURE, &cfg) };
        if rc == 0 {
            return Ok(Loop { path, _dev: dev });
        }
        let err = std::io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EBUSY) => continue, // someone else took it
            Some(libc::EINVAL) | Some(libc::ENOTTY) => {
                // Kernels before 5.8: set up in two steps.
                if unsafe { libc::ioctl(dev.as_raw_fd(), LOOP_SET_FD, backing.as_raw_fd()) } < 0 {
                    let e = std::io::Error::last_os_error();
                    if e.raw_os_error() == Some(libc::EBUSY) {
                        continue;
                    }
                    return Err(e).context("attaching loop device");
                }
                if unsafe { libc::ioctl(dev.as_raw_fd(), LOOP_SET_STATUS64, &cfg.info) } < 0 {
                    return Err(std::io::Error::last_os_error()).context("configuring loop device");
                }
                return Ok(Loop { path, _dev: dev });
            }
            _ => return Err(err).with_context(|| format!("attaching {}", image.display())),
        }
    }
    anyhow::bail!("no free loop device")
}

/// "erofs" or "ext4", by the file system's magic number.
pub fn fs_type(image: &Path) -> Result<&'static str> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = File::open(image)?;
    let mut buf = [0u8; 4];
    f.seek(SeekFrom::Start(1024))?;
    f.read_exact(&mut buf)?;
    if u32::from_le_bytes(buf) == 0xE0F5_E1E2 {
        return Ok("erofs");
    }
    let mut m = [0u8; 2];
    f.seek(SeekFrom::Start(1080))?;
    f.read_exact(&mut m)?;
    if u16::from_le_bytes(m) == 0xEF53 {
        return Ok("ext4");
    }
    anyhow::bail!("{} is neither EROFS nor ext4", image.display())
}
