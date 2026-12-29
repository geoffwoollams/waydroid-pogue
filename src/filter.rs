//! Keeps users of Android's from the network where packets leave: a filter in Android's network namespace (Linux's nf_tables,
//! by its netlink interface), which goes by who made the socket, whatever the socket was told to do.

use crate::sys;
use anyhow::{bail, Context, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::{Command, Stdio};

const TABLE: &[u8] = b"pogue\0";
const CHAIN: &[u8] = b"out\0";

// linux/netfilter/nfnetlink.h, nf_tables.h
const BATCH_BEGIN: u16 = 16;
const BATCH_END: u16 = 17;
const NFTABLES: u16 = 10;
const NEW_TABLE: u16 = NFTABLES << 8;
const DEL_TABLE: u16 = NFTABLES << 8 | 2;
const NEW_CHAIN: u16 = NFTABLES << 8 | 3;
const NEW_RULE: u16 = NFTABLES << 8 | 6;
const INET: u8 = 1; // IPv4 and IPv6
const NESTED: u16 = 0x8000;
const REQUEST: u16 = 1;
const ACK: u16 = 4;
const CREATE: u16 = 0x400;
const APPEND: u16 = 0x800;
const LOOPBACK: u32 = 1; // always the first interface
const OIF: u32 = 5;
const SKUID: u32 = 10;
const NOT_EQUAL: u32 = 1;

/// Has these users of the running Android, as (first, last), kept from every interface but loopback, and no others.
pub fn set(pid: i32, blocked: &[(u32, u32)]) -> Result<()> {
    let users = blocked.iter().map(|(a, b)| format!("{a}-{b}"));
    let out = Command::new(std::env::current_exe()?).arg("__filter").arg(pid.to_string()).args(users).stdin(Stdio::null()).output()?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim().trim_start_matches("waydroid-pogue: "));
    }
    Ok(())
}

/// `__filter PID FIRST-LAST...`: the other side of `set`, in Android's network namespace.
pub fn main(args: &[String]) -> Result<i32> {
    let (pid, users) = args.split_first().context("__filter <pid> <first>-<last>...")?;
    let users = users.iter().map(|u| {
        let (a, b) = u.split_once('-').context("__filter: not users")?;
        Ok((a.parse()?, b.parse()?))
    });
    let users = users.collect::<Result<Vec<(u32, u32)>>>()?;
    crate::cable::enter(pid.parse()?)?;
    send(&messages(&users)).context("Linux's packet filter (nf_tables), which keeping single games from the network takes, doesn't work here")?;
    Ok(0)
}

fn attribute(kind: u16, value: &[u8]) -> Vec<u8> {
    let mut a = [&(4 + value.len() as u16).to_ne_bytes()[..], &kind.to_ne_bytes(), value].concat();
    a.resize(a.len().next_multiple_of(4), 0);
    a
}
fn number(kind: u16, n: u32) -> Vec<u8> {
    attribute(kind, &n.to_be_bytes())
}
fn nested(kind: u16, parts: &[Vec<u8>]) -> Vec<u8> {
    attribute(kind | NESTED, &parts.concat())
}
fn expression(name: &[u8], parts: &[Vec<u8>]) -> Vec<u8> {
    nested(1, &[attribute(1, name), nested(2, parts)])
}

/// What replaces the filter in one go.
fn messages(users: &[(u32, u32)]) -> Vec<Vec<u8>> {
    let table = || attribute(1, TABLE);
    // (made if it isn't there, so that there is one to delete)
    let mut all = vec![(BATCH_BEGIN, 0, vec![]), (NEW_TABLE, CREATE, table()), (DEL_TABLE, 0, table())];
    if !users.is_empty() {
        all.push((NEW_TABLE, CREATE, table()));
        // what this computer sends: hook 3, priority 0
        let hook = nested(4, &[number(1, 3), number(2, 0)]);
        all.push((NEW_CHAIN, CREATE, [table(), attribute(3, CHAIN), hook, attribute(7, b"filter\0")].concat()));
    }
    for (first, last) in users {
        let expressions = [
            expression(b"meta\0", &[number(2, OIF), number(1, 1)]),
            expression(b"cmp\0", &[number(1, 1), number(2, NOT_EQUAL), nested(3, &[attribute(1, &LOOPBACK.to_ne_bytes())])]),
            expression(b"meta\0", &[number(2, SKUID), number(1, 1)]),
            // (a range is compared byte by byte: the highest first)
            expression(b"byteorder\0", &[number(1, 1), number(2, 1), number(3, 1), number(4, 4), number(5, 4)]),
            expression(b"range\0", &[number(1, 1), number(2, 0), nested(3, &[number(1, *first)]), nested(4, &[number(1, *last)])]),
            // verdict: drop
            expression(b"immediate\0", &[number(1, 0), nested(2, &[nested(2, &[number(1, 0)])])]),
        ];
        all.push((NEW_RULE, CREATE | APPEND, [table(), attribute(2, CHAIN), nested(4, &expressions)].concat()));
    }
    all.push((BATCH_END, 0, vec![]));
    let message = |(n, (kind, flags, body)): (usize, (u16, u16, Vec<u8>))| {
        let batch = matches!(kind, BATCH_BEGIN | BATCH_END);
        let (family, about, ack) = if batch { (0, NFTABLES, 0) } else { (INET, 0, ACK) };
        let length = (20 + body.len()) as u32;
        let head = [&length.to_ne_bytes()[..], &kind.to_ne_bytes(), &(flags | REQUEST | ack).to_ne_bytes(), &(n as u32).to_ne_bytes(), &[0; 4]];
        [&head.concat()[..], &[family, 0], &about.to_be_bytes(), &body].concat()
    };
    all.into_iter().enumerate().map(message).collect()
}

/// Sends them, and waits until Linux has taken every one.
fn send(messages: &[Vec<u8>]) -> Result<()> {
    let fd = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_NETFILTER) };
    sys::check(fd, "opening it")?;
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    let patience = libc::timeval { tv_sec: 10, tv_usec: 0 };
    let size = std::mem::size_of_val(&patience) as libc::socklen_t;
    sys::check(unsafe { libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVTIMEO, (&raw const patience).cast(), size) }, "opening it")?;
    let mut to: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    to.nl_family = libc::AF_NETLINK as _;
    let all = messages.concat();
    let size = std::mem::size_of_val(&to) as libc::socklen_t;
    let sent = unsafe { libc::sendto(socket.as_raw_fd(), all.as_ptr().cast(), all.len(), 0, (&raw const to).cast(), size) };
    sys::check(sent as libc::c_int, "telling it")?;
    let mut left = messages.len() - 2; // (the ends of the batch aren't answered)
    let mut answer = [0u8; 16384];
    while left > 0 {
        let n = unsafe { libc::recv(fd, answer.as_mut_ptr().cast(), answer.len(), 0) };
        sys::check(n as libc::c_int, "waiting for its answer")?;
        let mut rest = &answer[..n as usize];
        while rest.len() >= 20 {
            let word = |at: usize| u32::from_ne_bytes(rest[at..at + 4].try_into().unwrap());
            let kind = u16::from_ne_bytes([rest[4], rest[5]]);
            if kind == libc::NLMSG_ERROR as u16 {
                match word(16) as i32 {
                    0 => left = left.saturating_sub(1),
                    e => return Err(std::io::Error::from_raw_os_error(-e).into()),
                }
            }
            rest = &rest[(word(0).max(20) as usize).next_multiple_of(4).min(rest.len())..];
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_whole() {
        for users in [&[][..], &[(10021, 10021)], &[(10000, 14999), (90000, 99999)]] {
            let all = messages(users);
            assert_eq!(all.len(), 4 + if users.is_empty() { 0 } else { 2 + users.len() });
            for m in &all {
                assert_eq!(u32::from_ne_bytes(m[..4].try_into().unwrap()) as usize, m.len());
                assert!(m.len() % 4 == 0);
            }
        }
        let rule = &messages(&[(10021, 10022)])[5];
        let has = |n: u32| rule.windows(4).any(|w| w == n.to_be_bytes());
        assert!(has(10021) && has(10022) && !has(10023));
    }
}
