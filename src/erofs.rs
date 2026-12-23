//! Unpacks an EROFS image into a directory. Linux lets only root mount EROFS, so when
//! Android runs as the player it runs from an unpacked copy.
//!
//! It reads what image/build.sh makes (mkfs.erofs without compression): plain and inline files.
//! Any other feature is refused rather than misread. Extended
//! attributes are left out: they hold SELinux labels, which Android doesn't use here, and
//! file capabilities, which no_new_privs turns off anyway.

use anyhow::{bail, ensure, Context, Result};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const MAGIC: u32 = 0xE0F5_E1E2;
const BLOCK: usize = 4096;

struct Image {
    map: *const u8,
    len: usize,
    meta: usize,
    build_time: (i64, i64),
}

struct Inode {
    nid: u64,
    /// Where the inode's fixed part and extended attributes end
    end: usize,
    layout: u16,
    mode: u32,
    size: usize,
    blkaddr: usize,
    uid: u32,
    gid: u32,
    mtime: (i64, i64),
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.map as *mut libc::c_void, self.len) };
    }
}

impl Image {
    fn open(path: &Path) -> Result<Image> {
        let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let len = f.metadata()?.len() as usize;
        ensure!(len > 2 * 1024, "{} is not an EROFS image", path.display());
        let map = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_PRIVATE, f.as_raw_fd(), 0) };
        if map == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error()).context("mapping the image");
        }
        let mut img = Image { map: map as *const u8, len, meta: 0, build_time: (0, 0) };
        ensure!(img.u32(1024)? == MAGIC, "{} is not an EROFS image", path.display());
        let features = img.u32(1024 + 80)?;
        ensure!(features == 0, "EROFS features {features:#x} are not supported");
        ensure!(img.bytes(1024 + 12, 1)?[0] == 12, "only 4 KiB EROFS blocks are supported");
        img.meta = img.u32(1024 + 40)? as usize * BLOCK;
        img.build_time = (img.u64(1024 + 24)? as i64, img.u32(1024 + 32)? as i64);
        Ok(img)
    }

    fn bytes(&self, at: usize, n: usize) -> Result<&[u8]> {
        ensure!(at.checked_add(n).is_some_and(|e| e <= self.len), "damaged image (reads past its end)");
        Ok(unsafe { std::slice::from_raw_parts(self.map.add(at), n) })
    }
    fn u16(&self, at: usize) -> Result<u16> {
        Ok(u16::from_le_bytes(self.bytes(at, 2)?.try_into()?))
    }
    fn u32(&self, at: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes(at, 4)?.try_into()?))
    }
    fn u64(&self, at: usize) -> Result<u64> {
        Ok(u64::from_le_bytes(self.bytes(at, 8)?.try_into()?))
    }

    fn inode(&self, nid: u64) -> Result<Inode> {
        let at = (nid as usize).checked_mul(32).and_then(|o| o.checked_add(self.meta)).context("damaged image")?;
        let format = self.u16(at)?;
        let xattrs = match self.u16(at + 2)? as usize {
            0 => 0,
            n => 12 + (n - 1) * 4,
        };
        let layout = format >> 1 & 7;
        let mode = self.u16(at + 4)? as u32;
        Ok(if format & 1 == 0 {
            Inode {
                nid,
                end: at + 32 + xattrs,
                layout,
                mode,
                size: self.u32(at + 8)? as usize,
                blkaddr: self.u32(at + 16)? as usize,
                uid: self.u16(at + 24)? as u32,
                gid: self.u16(at + 26)? as u32,
                mtime: self.build_time,
            }
        } else {
            Inode {
                nid,
                end: at + 64 + xattrs,
                layout,
                mode,
                size: self.u64(at + 8)? as usize,
                blkaddr: self.u32(at + 16)? as usize,
                uid: self.u32(at + 24)?,
                gid: self.u32(at + 28)?,
                mtime: (self.u64(at + 32)? as i64, self.u32(at + 40)? as i64),
            }
        })
    }

    /// Writes a file's (or directory's, or symlink's) contents to `out`.
    fn read(&self, i: &Inode, out: &mut dyn Write) -> Result<()> {
        match i.layout {
            0 => out.write_all(self.bytes(i.blkaddr.checked_mul(BLOCK).context("damaged image")?, i.size)?)?,
            2 => {
                // Whole blocks elsewhere, the rest right after the inode.
                let whole = i.size.saturating_sub(1) / BLOCK * BLOCK;
                if whole > 0 {
                    out.write_all(self.bytes(i.blkaddr.checked_mul(BLOCK).context("damaged image")?, whole)?)?;
                }
                out.write_all(self.bytes(i.end, i.size - whole)?)?;
            }
            n => bail!("EROFS data layout {n} is not supported"),
        }
        Ok(())
    }

    fn unpack_dir(&self, dir: &Inode, dest: &Path, depth: usize) -> Result<()> {
        ensure!(depth < 64, "damaged image (folders too deep)");
        let mut data = Vec::new();
        self.read(dir, &mut data)?;
        for block in data.chunks(BLOCK) {
            let field = |at: usize| -> Result<usize> {
                Ok(u16::from_le_bytes(block.get(at..at + 2).context("damaged folder")?.try_into()?) as usize)
            };
            let count = field(8)? / 12;
            for e in 0..count {
                let from = field(e * 12 + 8)?;
                let to = if e + 1 < count { field((e + 1) * 12 + 8)? } else { block.len() };
                let name = block.get(from..to).context("damaged folder")?;
                let name = name.split(|&b| b == 0).next().unwrap();
                if name == b"." || name == b".." {
                    continue;
                }
                ensure!(!name.is_empty() && !name.contains(&b'/'), "damaged folder (bad name)");
                let nid = u64::from_le_bytes(block[e * 12..e * 12 + 8].try_into()?);
                let path = dest.join(OsStr::from_bytes(name));
                self.unpack(&self.inode(nid)?, &path, depth + 1).with_context(|| format!("unpacking {}", path.display()))?;
            }
        }
        Ok(())
    }

    fn unpack(&self, i: &Inode, dest: &Path, depth: usize) -> Result<()> {
        let kind = i.mode & libc::S_IFMT;
        match kind {
            libc::S_IFDIR => {
                if depth > 0 {
                    std::fs::create_dir(dest)?;
                }
                self.unpack_dir(i, dest, depth)?;
            }
            libc::S_IFLNK => {
                let mut target = Vec::new();
                self.read(i, &mut target)?;
                std::os::unix::fs::symlink(OsStr::from_bytes(&target), dest)?;
            }
            libc::S_IFREG => {
                let mut w = BufWriter::with_capacity(1 << 20, File::create_new(dest)?);
                self.read(i, &mut w)?;
                w.flush()?;
            }
            _ => bail!("inode {} is a device or pipe, which Android's images don't have", i.nid),
        }
        let c = crate::sys::cstr(dest);
        crate::sys::check(unsafe { libc::lchown(c.as_ptr(), i.uid, i.gid) }, "setting the owner")?;
        if kind != libc::S_IFLNK {
            std::fs::set_permissions(dest, std::fs::Permissions::from_mode(i.mode & 0o7777))?;
        }
        // Android compares its apps' dates with those it noted at the last start.
        let t = libc::timespec { tv_sec: i.mtime.0, tv_nsec: i.mtime.1 };
        crate::sys::check(
            unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), [t, t].as_ptr(), libc::AT_SYMLINK_NOFOLLOW) },
            "setting the date",
        )
    }
}

/// Unpacks `image` into `dest`, an empty directory, with the image's owners and dates.
pub fn unpack(image: &Path, dest: &Path) -> Result<()> {
    let img = Image::open(image)?;
    let root = img.inode(img.u16(1024 + 14)? as u64)?;
    img.unpack(&root, dest, 0)
}

#[cfg(test)]
mod tests {
    /// As root: IMAGE=system.img DEST=folder <test program> --ignored a_whole_image
    #[test]
    #[ignore = "needs an image, and root for its owners"]
    fn a_whole_image() {
        let from = |name| std::path::PathBuf::from(std::env::var_os(name).expect(name));
        super::unpack(&from("IMAGE"), &from("DEST")).unwrap();
    }
}
