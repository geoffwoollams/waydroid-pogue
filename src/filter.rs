//! Keeps users of Android's from the network where packets leave: a filter in Android's network namespace (Linux's nf_tables,
//! by its netlink interface), which goes by who made the socket, whatever the socket was told to do. What those send that may
//! use only the internet gets an address of its own as its source: pasta knows what the internet is (patches/passt).

use crate::sys;
use anyhow::{bail, Context, Result};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::{Command, Stdio};

const TABLE: &[u8] = b"pogue\0";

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
const OIFNAME: u32 = 7;
const SKUID: u32 = 10;
const NFPROTO: u32 = 15;
const EQUAL: u32 = 0;
const NOT_EQUAL: u32 = 1;

/// Where packets come from that may go only to the internet, as far as pasta sees.
pub const FROM: [IpAddr; 2] = [IpAddr::V4(Ipv4Addr::new(10, 0, 2, 4)), IpAddr::V6(Ipv6Addr::new(0xfd70, 0x6f67, 0x7565, 0, 0, 0, 0, 4))];
/// The interface that pasta makes.
const OUT: &[u8; 16] = b"eth0\0\0\0\0\0\0\0\0\0\0\0\0";

/// Has these users of the running Android, as (first, last), kept from every interface but loopback, the `limited` ones from
/// every other but pasta's, where what they send comes from FROM, and nobody else.
pub fn set(pid: i32, blocked: &[(u32, u32)], limited: &[(u32, u32)]) -> Result<()> {
    let word = |(a, b): &(u32, u32)| format!("{a}-{b}");
    let users = blocked.iter().map(word).chain(["--".into()]).chain(limited.iter().map(word));
    let out = Command::new(std::env::current_exe()?).arg("__filter").arg(pid.to_string()).args(users).stdin(Stdio::null()).output()?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim().trim_start_matches("waydroid-pogue: "));
    }
    Ok(())
}

/// `__filter PID FIRST-LAST... -- FIRST-LAST...`: the other side of `set`, in Android's network namespace.
pub fn main(args: &[String]) -> Result<i32> {
    let usage = "__filter <pid> <first>-<last>... -- <first>-<last>...";
    let (pid, users) = args.split_first().context(usage)?;
    let middle = users.iter().position(|u| u == "--").context(usage)?;
    let read = |users: &[String]| {
        let read = |u: &String| {
            let (a, b) = u.split_once('-').context(usage)?;
            Ok((a.parse()?, b.parse()?))
        };
        users.iter().map(read).collect::<Result<Vec<(u32, u32)>>>()
    };
    let (blocked, limited) = (read(&users[..middle])?, read(&users[middle + 1..])?);
    crate::cable::enter(pid.parse()?)?;
    send(&messages(&blocked, &limited)).context("Linux's packet filter (nf_tables), which keeping single games from the network takes, doesn't work here")?;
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

fn load(what: u32) -> Vec<u8> {
    expression(b"meta\0", &[number(2, what), number(1, 1)])
}
fn compare(how: u32, with: &[u8]) -> Vec<u8> {
    expression(b"cmp\0", &[number(1, 1), number(2, how), nested(3, &[attribute(1, with)])])
}
/// What these users send, but for loopback.
fn sent_by((first, last): (u32, u32)) -> Vec<Vec<u8>> {
    vec![
        load(OIF),
        compare(NOT_EQUAL, &LOOPBACK.to_ne_bytes()),
        load(SKUID),
        // (a range is compared byte by byte: the highest first)
        expression(b"byteorder\0", &[number(1, 1), number(2, 1), number(3, 1), number(4, 4), number(5, 4)]),
        expression(b"range\0", &[number(1, 1), number(2, 0), nested(3, &[number(1, first)]), nested(4, &[number(1, last)])]),
    ]
}
fn drop() -> Vec<u8> {
    expression(b"immediate\0", &[number(1, 0), nested(2, &[nested(2, &[number(1, 0)])])])
}
/// What goes by IPv4 (NFPROTO_IPV4) or IPv6.
fn of(address: &IpAddr) -> [Vec<u8>; 2] {
    [load(NFPROTO), compare(EQUAL, &[if address.is_ipv4() { 2 } else { 10 }])]
}
fn bytes(address: &IpAddr) -> Vec<u8> {
    match address {
        IpAddr::V4(a) => a.octets().into(),
        IpAddr::V6(a) => a.octets().into(),
    }
}
/// Has it come from this address, for whoever gets it: what is answered finds its way back.
fn from(address: &IpAddr) -> Vec<Vec<u8>> {
    let family = if address.is_ipv4() { 2 } else { 10 };
    let to = expression(b"immediate\0", &[number(1, 1), nested(2, &[attribute(1, &bytes(address))])]);
    [&of(address)[..], &[to, expression(b"nat\0", &[number(1, 0), number(2, family), number(3, 1)])]].concat()
}
/// Drops it if it doesn't come from there.
fn only_from(address: &IpAddr) -> Vec<Vec<u8>> {
    let (at, length) = if address.is_ipv4() { (12, 4) } else { (8, 16) };
    let source = expression(b"payload\0", &[number(1, 1), number(2, 1), number(3, at), number(4, length)]);
    [&of(address)[..], &[source, compare(NOT_EQUAL, &bytes(address)), drop()]].concat()
}

/// What replaces the filter in one go.
fn messages(blocked: &[(u32, u32)], limited: &[(u32, u32)]) -> Vec<Vec<u8>> {
    let table = || attribute(1, TABLE);
    // (made if it isn't there, so that there is one to delete)
    let mut all = vec![(BATCH_BEGIN, 0, vec![]), (NEW_TABLE, CREATE, table()), (DEL_TABLE, 0, table())];
    if !blocked.is_empty() || !limited.is_empty() {
        all.push((NEW_TABLE, CREATE, table()));
    }
    let mut chain = |name: &[u8], kind: &[u8], hook: u32, priority: i32, rules: Vec<Vec<Vec<u8>>>| {
        if rules.is_empty() {
            return;
        }
        let hook = nested(4, &[number(1, hook), number(2, priority as u32)]);
        all.push((NEW_CHAIN, CREATE, [table(), attribute(3, name), hook, attribute(7, kind)].concat()));
        all.extend(rules.iter().map(|r| (NEW_RULE, CREATE | APPEND, [table(), attribute(2, name), nested(4, r)].concat())));
    };
    let each = |users: &[(u32, u32)], then: &[Vec<Vec<u8>>]| -> Vec<Vec<Vec<u8>>> {
        users.iter().flat_map(|u| then.iter().map(|t| [sent_by(*u), t.clone()].concat())).collect()
    };
    // (Linux's numbers for "what this computer sends" and "what leaves it")
    let (output, leaving) = (3, 4);
    let elsewhere = vec![load(OIFNAME), compare(NOT_EQUAL, OUT), drop()];
    chain(b"out\0", b"filter\0", output, 0, [each(blocked, &[vec![drop()]]), each(limited, &[elsewhere])].concat());
    chain(b"from\0", b"nat\0", leaving, 100, each(limited, &FROM.each_ref().map(from)));
    // (not all is seen by the one before: what belongs to no connection, for one)
    chain(b"check\0", b"filter\0", leaving, 200, each(limited, &FROM.each_ref().map(only_from)));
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
        let some = [(10000, 14999), (90000, 99999)];
        for (blocked, limited, rules) in [(&some[..0], &some[..0], None), (&some[..1], &some[..0], Some(1)), (&some[1..], &some[..], Some(13))] {
            let all = messages(blocked, limited);
            assert_eq!(all.len(), 4 + rules.map_or(0, |n| 2 + n), "{blocked:?} {limited:?}");
            for m in &all {
                assert_eq!(u32::from_ne_bytes(m[..4].try_into().unwrap()) as usize, m.len());
                assert!(m.len() % 4 == 0);
            }
        }
        let rule = &messages(&[(10021, 10022)], &[])[5];
        let has = |n: u32| rule.windows(4).any(|w| w == n.to_be_bytes());
        assert!(has(10021) && has(10022) && !has(10023));
    }
}
