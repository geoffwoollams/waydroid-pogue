//! Unpacks an EROFS image into a directory. Linux lets only root mount EROFS, so when
//! Android runs as the player it runs from an unpacked copy.
//!
//! It reads what image/build.sh makes (mkfs.erofs -zlz4hc): plain and inline files, and LZ4
//! in one-block clusters. Any other feature is refused rather than misread. Extended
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
const INCOMPAT_LZ4_0PADDING: u32 = 1;
const ADVISE_COMPACTED_2B: u16 = 1;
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
        ensure!(features & !INCOMPAT_LZ4_0PADDING == 0, "EROFS features {features:#x} are not supported");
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
    fn block(&self, addr: usize) -> Result<&[u8]> {
        self.bytes(addr.checked_mul(BLOCK).context("damaged image")?, BLOCK)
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
            1 | 3 => self.read_compressed(i, out)?,
            n => bail!("EROFS data layout {n} is not supported"),
        }
        Ok(())
    }

    fn read_compressed(&self, i: &Inode, out: &mut dyn Write) -> Result<()> {
        let header = i.end.next_multiple_of(8);
        let advise = self.u16(header + 4)?;
        ensure!(advise & !ADVISE_COMPACTED_2B == 0, "EROFS compression flags {advise:#x} are not supported");
        ensure!(self.bytes(header + 6, 2)? == [0, 0], "only LZ4 in 4 KiB clusters is supported");
        // Each extent: where it starts in the file, whether it is compressed, its one block.
        let mut extents: Vec<(usize, bool, usize)> = Vec::new();
        let clusters = i.size.div_ceil(BLOCK);
        if i.layout == 1 {
            for n in 0..clusters {
                let at = header + 16 + n * 8;
                let kind = self.u16(at)? & 3;
                if kind != 2 {
                    ensure!(kind != 3, "a second EROFS compression algorithm is not supported");
                    extents.push((n * BLOCK + self.u16(at + 2)? as usize, kind == 1, self.u32(at + 4)? as usize));
                }
            }
        } else {
            // Compact index: packs of 2 entries in 8 bytes up to a 32-byte boundary, then of
            // 16 in 32 bytes, then of 2 again. A pack ends with the block before its first.
            let base = header + 8;
            let initial = (32 - base % 32) / 4 & 7;
            let dense = if advise & ADVISE_COMPACTED_2B != 0 && initial < clusters { (clusters - initial) / 16 * 16 } else { 0 };
            let (mut n, mut at) = (0, base);
            while n < clusters {
                let (count, bits) = if n >= initial && n < initial + dense { (16, 14) } else { (2, 16) };
                let pack = self.bytes(at, count * bits / 8 + 4)?;
                let mut block = u32::from_le_bytes(pack[pack.len() - 4..].try_into()?) as usize;
                for e in 0..count.min(clusters - n) {
                    let bit = e * bits;
                    let word = u32::from_le_bytes(pack[bit / 8..bit / 8 + 4].try_into()?) >> (bit % 8);
                    let kind = word >> 12 & 3;
                    if kind != 2 {
                        ensure!(kind != 3, "a second EROFS compression algorithm is not supported");
                        block = (block as u32).wrapping_add(1) as usize;
                        extents.push(((n + e) * BLOCK + (word & 0xFFF) as usize, kind == 1, block));
                    }
                }
                n += count;
                at += pack.len();
            }
        }
        // mkfs closes the list with an empty extent where the file ends.
        if extents.last().is_some_and(|e| e.0 == i.size) {
            extents.pop();
        }
        ensure!(extents.first().map_or(i.size == 0, |e| e.0 == 0), "damaged image (no start of file)");
        let mut buf = Vec::new();
        for (n, &(start, compressed, block)) in extents.iter().enumerate() {
            let end = extents.get(n + 1).map_or(i.size, |e| e.0);
            ensure!(start < end && end <= i.size, "damaged image (extents out of order)");
            let data = self.block(block)?;
            if compressed {
                // Aligned to the end of the block: zeros come first.
                let skip = data.iter().position(|&b| b != 0).context("damaged image (empty block)")?;
                buf.clear();
                lz4_block(&data[skip..], &mut buf, end - start)?;
                out.write_all(&buf)?;
            } else {
                out.write_all(data.get(..end - start).context("damaged image (long plain block)")?)?;
            }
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

/// Decodes one LZ4 block into exactly `want` bytes.
fn lz4_block(src: &[u8], out: &mut Vec<u8>, want: usize) -> Result<()> {
    const BAD: &str = "damaged image (LZ4)";
    fn length(src: &[u8], p: &mut usize, nibble: u8) -> Result<usize> {
        let mut n = nibble as usize;
        if nibble == 15 {
            loop {
                let b = *src.get(*p).context(BAD)?;
                *p += 1;
                n += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        Ok(n)
    }
    let mut p = 0;
    while out.len() < want {
        let token = *src.get(p).context(BAD)?;
        p += 1;
        let literals = length(src, &mut p, token >> 4)?;
        out.extend_from_slice(src.get(p..p + literals).context(BAD)?);
        p += literals;
        if out.len() >= want {
            break;
        }
        let offset = u16::from_le_bytes(src.get(p..p + 2).context(BAD)?.try_into()?) as usize;
        p += 2;
        let mut n = length(src, &mut p, token & 15)? + 4;
        ensure!(offset > 0 && offset <= out.len() && out.len() + n <= want, BAD);
        // A match may overlap what it writes: copy it in pieces that don't.
        let from = out.len() - offset;
        while n > 0 {
            let piece = n.min(out.len() - from);
            out.extend_from_within(from..from + piece);
            n -= piece;
        }
    }
    ensure!(out.len() == want && p == src.len(), BAD);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lz4() {
        // "abc", then 9 more bytes from 3 back (an overlapping match), then "xyzzy"
        let src = [0x35, b'a', b'b', b'c', 3, 0, 0x50, b'x', b'y', b'z', b'z', b'y'];
        let mut out = Vec::new();
        lz4_block(&src, &mut out, 17).unwrap();
        assert_eq!(out, b"abcabcabcabcxyzzy");
        assert!(lz4_block(&src, &mut Vec::new(), 16).is_err());
        assert!(lz4_block(&src[..6], &mut Vec::new(), 17).is_err());
    }
}
