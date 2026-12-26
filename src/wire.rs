//! Wayland's messages, as they go over its socket.

use anyhow::{bail, Result};
use std::collections::VecDeque;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

/// One side's outgoing messages, with the files that go along.
#[derive(Default)]
pub struct Queue {
    chunks: VecDeque<(Vec<u8>, usize, Vec<OwnedFd>)>,
    pub size: usize,
}

impl Queue {
    pub fn push(&mut self, bytes: Vec<u8>, fds: Vec<OwnedFd>) {
        if !bytes.is_empty() {
            self.size += bytes.len();
            self.chunks.push_back((bytes, 0, fds));
        }
    }
    /// Sends what the other side takes without waiting.
    pub fn send(&mut self, to: RawFd) -> std::io::Result<()> {
        while let Some((bytes, done, fds)) = self.chunks.front_mut() {
            match send(to, &bytes[*done..], fds) {
                Ok(n) => {
                    fds.clear();
                    *done += n;
                    self.size -= n;
                    if *done == bytes.len() {
                        self.chunks.pop_front();
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// libwayland passes at most 28 files at once.
pub const MAX_FDS: usize = 28;
pub type FdRoom = [u64; 32];

pub fn send(to: RawFd, bytes: &[u8], fds: &[OwnedFd]) -> std::io::Result<usize> {
    if fds.len() > MAX_FDS {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut room: FdRoom = [0; 32];
    let mut iov = libc::iovec { iov_base: bytes.as_ptr() as *mut _, iov_len: bytes.len() };
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    m.msg_iov = &mut iov;
    m.msg_iovlen = 1;
    if !fds.is_empty() {
        let raw: Vec<RawFd> = fds.iter().map(|f| f.as_raw_fd()).collect();
        let len = std::mem::size_of_val(&raw[..]);
        m.msg_control = room.as_mut_ptr() as *mut _;
        unsafe {
            m.msg_controllen = libc::CMSG_SPACE(len as u32) as _;
            let c = libc::CMSG_FIRSTHDR(&m);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(len as u32) as _;
            std::ptr::copy_nonoverlapping(raw.as_ptr() as *const u8, libc::CMSG_DATA(c), len);
        }
    }
    let n = unsafe { libc::sendmsg(to, &m, libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL) };
    if n < 0 { Err(std::io::Error::last_os_error()) } else { Ok(n as usize) }
}

/// What has arrived, or None when there is nothing yet. No bytes: the other side is gone.
pub fn receive(from: RawFd) -> std::io::Result<Option<(Vec<u8>, Vec<OwnedFd>)>> {
    let mut room: FdRoom = [0; 32];
    let mut buf = vec![0u8; 16384];
    let mut iov = libc::iovec { iov_base: buf.as_mut_ptr() as *mut _, iov_len: buf.len() };
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    m.msg_iov = &mut iov;
    m.msg_iovlen = 1;
    m.msg_control = room.as_mut_ptr() as *mut _;
    m.msg_controllen = unsafe { libc::CMSG_SPACE((MAX_FDS * 4) as u32) } as _;
    let n = unsafe { libc::recvmsg(from, &mut m, libc::MSG_DONTWAIT | libc::MSG_CMSG_CLOEXEC) };
    if n < 0 {
        let e = std::io::Error::last_os_error();
        return match e.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted => Ok(None),
            std::io::ErrorKind::ConnectionReset => Ok(Some((vec![], vec![]))),
            _ => Err(e),
        };
    }
    let mut fds = Vec::new();
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&m);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let count = ((*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / 4;
                for i in 0..count {
                    let fd = std::ptr::read_unaligned((libc::CMSG_DATA(c) as *const RawFd).add(i));
                    fds.push(OwnedFd::from_raw_fd(fd));
                }
            }
            c = libc::CMSG_NXTHDR(&m, c);
        }
    }
    buf.truncate(n as usize);
    Ok(Some((buf, fds)))
}

/// A message's arguments.
#[derive(Clone, Copy)]
pub struct Args<'a>(pub &'a [u8]);

impl<'a> Args<'a> {
    pub fn u(&self, word: usize) -> u32 {
        self.0.get(word * 4..word * 4 + 4).map_or(0, |b| u32::from_ne_bytes(b.try_into().unwrap()))
    }
    pub fn i(&self, word: usize) -> i32 {
        self.u(word) as i32
    }
    /// A position in the window, in whole pixels.
    pub fn fixed(&self, word: usize) -> i32 {
        self.i(word) >> 8
    }
    /// The bytes of a string or array at `word`, and the word after it.
    pub fn bytes(&self, word: usize) -> (&'a [u8], usize) {
        let len = self.u(word) as usize;
        let from = (word + 1) * 4;
        (self.0.get(from..from.saturating_add(len)).unwrap_or(&[]), word + 1 + len.div_ceil(4))
    }
    pub fn string(&self, word: usize) -> (String, usize) {
        let (b, next) = self.bytes(word);
        (String::from_utf8_lossy(b.strip_suffix(&[0]).unwrap_or(b)).into_owned(), next)
    }
}

pub fn put(out: &mut Vec<u8>, id: u32, op: u32, args: &[u32]) {
    put_bytes(out, id, op, &args.iter().flat_map(|a| a.to_ne_bytes()).collect::<Vec<_>>());
}

pub fn put_bytes(out: &mut Vec<u8>, id: u32, op: u32, args: &[u8]) {
    out.extend(id.to_ne_bytes());
    out.extend((((args.len() as u32 + 8) << 16) | op).to_ne_bytes());
    out.extend(args);
}

pub fn array_arg(b: &[u8]) -> Vec<u8> {
    let mut v = (b.len() as u32).to_ne_bytes().to_vec();
    v.extend(b);
    v.resize(v.len().next_multiple_of(4), 0);
    v
}

pub fn string_arg(s: &str) -> Vec<u8> {
    let mut v = (s.len() as u32 + 1).to_ne_bytes().to_vec();
    v.extend(s.as_bytes());
    v.push(0);
    v.resize(v.len().next_multiple_of(4), 0);
    v
}

/// Takes the whole messages off the front of `buf`.
pub fn split(buf: &mut Vec<u8>) -> Result<Vec<(u32, u32, Vec<u8>)>> {
    let mut v = Vec::new();
    let mut at = 0;
    while buf.len() - at >= 8 {
        let word = |i: usize| u32::from_ne_bytes(buf[at + i..at + i + 4].try_into().unwrap());
        let (id, second) = (word(0), word(4));
        let size = (second >> 16) as usize;
        if size < 8 {
            bail!("a broken message");
        }
        if buf.len() - at < size {
            break;
        }
        v.push((id, second & 0xffff, buf[at + 8..at + size].to_vec()));
        at += size;
    }
    buf.drain(..at);
    Ok(v)
}
