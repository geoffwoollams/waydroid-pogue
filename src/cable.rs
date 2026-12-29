//! A network cable between two Androids of the player's, so that a game in one finds the same game in the other, as two
//! phones in one Wi-Fi do (`launch --with`).
//!
//! Each gets a network interface of its own (a TAP device in its network namespace), and a process here passes what
//! one sends to the other. Nothing of the computer's network is on that cable, and only packets from one end's address to
//! the other's, or to all, go through it: neither Android can be the other's way to anywhere else.
//!
//! There is none while a game that may not use the network, or only the internet, is being played at either end. The rules that keep other games
//! from the network (access.rs) come before those that lead to the cable.

use crate::android::Android;
use crate::container::{self, log, Network, State};
use crate::paths::{real, Paths, Session};
use crate::{access, sys};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const NAME: &str = "lan0";
/// The first of these that none of the computer's own networks is in is the cable's (all /24).
const NETS: [[u8; 3]; 4] = [[192, 168, 77], [192, 168, 177], [10, 77, 77], [172, 29, 77]];
/// How often to look whether what is being played may have it.
const LOOK: Duration = Duration::from_millis(500);
const TUNSETIFF: libc::c_ulong = 0x4004_54ca;

/// The home given with --with.
pub fn asked(args: &[String]) -> Result<Option<PathBuf>> {
    let Some(at) = args.iter().position(|a| a == "--with") else { return Ok(None) };
    let home = args.get(at + 1).filter(|h| !h.is_empty() && !h.starts_with("--")).context("--with takes the other Android's folder")?;
    if args[at + 1..].iter().any(|a| a == "--with") {
        bail!("--with takes one other Android");
    }
    Ok(Some(real(Path::new(home))))
}

/// The process that is the cable, noted in the run folder of the home it was asked for.
#[derive(Serialize, Deserialize)]
struct Laid {
    pid: i32,
    start_time: u64,
}

fn noted(paths: &Paths) -> PathBuf {
    paths.run.join("cable")
}

/// Ends the cable that an earlier launch asked for, if there is one.
pub fn take_away(paths: &Paths) {
    let Some(old) = std::fs::read(noted(paths)).ok().and_then(|t| serde_json::from_slice::<Laid>(&t).ok()) else { return };
    let there = || sys::start_time(old.pid) == Some(old.start_time);
    let deadline = Instant::now() + Duration::from_secs(2);
    if there() {
        unsafe { libc::kill(old.pid, libc::SIGTERM) };
    }
    while there() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = std::fs::remove_file(noted(paths));
}

/// Starts the process that is the cable, for as long as this home's Android runs. If the other Android is up, the cable is
/// there when this returns.
pub fn lay(paths: &Paths, other: &Path) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(std::env::current_exe()?);
    c.arg("__cable").arg(other).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(container::log_file(paths)).current_dir("/");
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        })
    };
    let mut child = c.spawn().context("starting the cable")?;
    let laid = Laid { pid: child.id() as i32, start_time: sys::start_time(child.id() as i32).unwrap_or(0) };
    sys::replace(&noted(paths), &serde_json::to_vec(&laid)?)?;
    let mut said = child.stdout.take().unwrap();
    let mut wait = [poll_in(said.as_raw_fd())];
    unsafe { libc::poll(wait.as_mut_ptr(), 1, 5000) };
    let mut word = [0];
    if wait[0].revents != 0 && said.read(&mut word)? == 0 {
        bail!("no cable to the other Android: {} says why", paths.log().display());
    }
    log::info(if word == *b"y" { "the cable to the other Android is there" } else { "the cable to the other Android comes when that one is up" });
    Ok(())
}

fn poll_in(fd: RawFd) -> libc::pollfd {
    libc::pollfd { fd, events: libc::POLLIN, revents: 0 }
}

/// `__cable HOME`: the process itself. Says "y" once the cable is there, or "n" when it has to wait for the other Android.
pub fn main(session: &Session, paths: &Paths, args: &[String]) -> Result<i32> {
    let [other] = args else { bail!("__cable <folder>") };
    let other = Paths::of(other.into(), session);
    let own = container::running(paths).context("Android is not running")?;
    let ended = pidfd(own.pid)?;
    let mut answer = Some(std::io::stdout());
    let mut say = |word: &[u8]| {
        use std::io::Write;
        if let Some(mut to) = answer.take() {
            let _ = to.write_all(word).and_then(|_| to.flush());
        }
    };
    let mut told = String::new();
    loop {
        match both(paths, &own, &other) {
            Ok(Some((theirs, net, ends))) => {
                say(b"y");
                told.clear();
                log::info(&format!("cable to the Android with the games in {}", other.root.display()));
                pass(net, &ends, &[&ended, &pidfd(theirs.pid)?], &mut || may(paths, &own) && may(&other, &theirs))?;
                log::info("cable taken away");
            }
            Ok(None) => say(b"n"),
            // (it may be starting still)
            Err(e) => {
                say(b"n");
                let why = format!("{e:#}");
                if why != told {
                    log::info(&format!("no cable yet: {why}"));
                    told = why;
                }
            }
        }
        let mut wait = [poll_in(ended.as_raw_fd())];
        unsafe { libc::poll(wait.as_mut_ptr(), 1, LOOK.as_millis() as i32) };
        if wait[0].revents != 0 {
            return Ok(0);
        }
    }
}

fn pidfd(pid: i32) -> Result<OwnedFd> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as RawFd;
    sys::check(fd, "watching Android")?;
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Whether the game launched there last may use the network. (Also when it has ended: a launch is what tells of the next one.)
fn may(paths: &Paths, state: &State) -> bool {
    let playing = std::fs::read_to_string(paths.playing()).unwrap_or_default();
    // (one that can't be told may not)
    playing.is_empty() || access::may_reach_local(paths, state, &playing).unwrap_or(false)
}

/// Before a game is started: notes that it is the one, for the cable to go if it may not have it, and waits for that.
pub fn before(paths: &Paths, state: &State, package: &str) -> Result<()> {
    std::fs::write(paths.playing(), package)?;
    let there = || std::fs::read_to_string(format!("/proc/{}/net/dev", state.pid)).is_ok_and(|t| t.contains(NAME));
    let deadline = Instant::now() + 6 * LOOK;
    while !may(paths, state) && there() {
        if Instant::now() > deadline {
            bail!("{package} may not use the network, but the cable to another Android is still there");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Lays the cable, if the other Android is up and both may have it.
fn both(own: &Paths, state: &State, other: &Paths) -> Result<Option<(State, [u8; 3], [OwnedFd; 2])>> {
    let Some(theirs) = container::running(other) else { return Ok(None) };
    // (the cable is a local network)
    let local = |s: &State| matches!(s.reaches(), Network::Internet | Network::Local);
    if !local(&theirs) || !local(state) || !may(own, state) || !may(other, &theirs) {
        return Ok(None);
    }
    let net = free(&std::fs::read_to_string("/proc/net/route").unwrap_or_default()).context("the computer is in all the networks the cable could be")?;
    // (always the same one first: of two processes that were asked for the same cable, one lays it)
    let mut ends = [(own, state), (other, &theirs)];
    ends.sort_by_key(|(p, _)| real(&p.root));
    let first = tap(ends[0].1)?;
    let second = tap(ends[1].1)?;
    for (n, (paths, state)) in ends.iter().enumerate() {
        Android::of(paths, state).sh(&script(net, n as u8 + 1)).context("setting up the cable")?;
    }
    // (a launch may have come between)
    Ok((may(own, state) && may(other, &theirs)).then(|| (theirs.clone(), net, [first, second])))
}

/// The first of NETS that isn't part of one of these networks, nor they of it (/proc/net/route).
fn free(routes: &str) -> Option<[u8; 3]> {
    let taken: Vec<(u32, u32)> = routes
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let hex = |n: usize| Some(u32::from_str_radix(f.get(n)?, 16).ok()?.swap_bytes());
            Some((hex(1)?, hex(7)?))
        })
        // (the ways to everywhere, whole or in halves)
        .filter(|(_, mask)| mask.leading_ones() > 1)
        .collect();
    NETS.into_iter().find(|n| {
        let net = u32::from_be_bytes([n[0], n[1], n[2], 0]);
        !taken.iter().any(|(to, mask)| (net ^ to) & mask & 0xffff_ff00 == 0)
    })
}

/// What Android's root does for its end. An app that names no network, as games do, sends to the other end's address, to all
/// and to groups over the cable; netd's own rules, which come later, lead the rest to eth0 as before.
fn script(net: [u8; 3], host: u8) -> String {
    let net = format!("{}.{}.{}", net[0], net[1], net[2]);
    format!(
        "ip -4 rule | grep -q '^32000:' || {{ echo 'Android has no network yet' >&2; exit 1; }}; \
         echo 1 > /proc/sys/net/ipv6/conf/{NAME}/disable_ipv6; \
         for p in 10 11 12; do while ip -4 rule del pref $p 2>/dev/null; do :; done; done; \
         ip addr add {net}.{host}/24 broadcast {net}.255 dev {NAME} && ip link set {NAME} up \
         && ip route add 255.255.255.255 dev {NAME} table 77 && ip route add 224.0.0.0/4 dev {NAME} table 77 \
         && ip rule add pref 10 to {net}.0/24 lookup main && ip rule add pref 11 to 255.255.255.255 lookup 77 \
         && ip rule add pref 12 to 224.0.0.0/4 lookup 77"
    )
}

/// A TAP device in this Android. It is there for as long as it is open.
fn tap(state: &State) -> Result<OwnedFd> {
    let (ours, its) = std::os::unix::net::UnixStream::pair()?;
    let mut child = Command::new(std::env::current_exe()?).arg("__cable-end").arg(state.pid.to_string()).stdin(OwnedFd::from(its)).stdout(Stdio::null()).spawn()?;
    let got = sys::receive_fd(&ours);
    let status = child.wait()?;
    got?.with_context(|| format!("making the cable's end failed ({status})"))
}

/// Takes this process into an Android's network.
pub fn enter(pid: i32) -> Result<()> {
    // (the user namespace first: it is what allows entering the other)
    let open = |ns: &str| std::fs::File::open(format!("/proc/{pid}/ns/{ns}")).with_context(|| format!("opening Android's {ns} namespace"));
    for (ns, kind) in [(open("user")?, libc::CLONE_NEWUSER), (open("net")?, libc::CLONE_NEWNET)] {
        sys::check(unsafe { libc::setns(ns.as_raw_fd(), kind) }, "entering Android's network")?;
    }
    Ok(())
}

/// `__cable-end PID`: makes the device in that Android's network and hands it to standard input.
pub fn end_main(args: &[String]) -> Result<i32> {
    let [pid] = args else { bail!("__cable-end <pid>") };
    enter(pid.parse()?)?;
    let tun = std::fs::OpenOptions::new().read(true).write(true).open("/dev/net/tun").context("opening /dev/net/tun")?;
    // struct ifreq: the name, and flags in what follows
    let mut wanted = [0u8; 40];
    wanted[..NAME.len()].copy_from_slice(NAME.as_bytes());
    wanted[16..18].copy_from_slice(&((libc::IFF_TAP | libc::IFF_NO_PI) as u16).to_ne_bytes());
    sys::check(unsafe { libc::ioctl(tun.as_raw_fd(), TUNSETIFF as _, wanted.as_mut_ptr()) }, "making the cable's end")?;
    let flags = unsafe { libc::fcntl(tun.as_raw_fd(), libc::F_GETFL) };
    sys::check(unsafe { libc::fcntl(tun.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) }, "making the cable's end")?;
    sys::send_fd(0, &tun.into())?;
    Ok(0)
}

/// Passes on what each end sends, until one of `ended` is readable or it may no longer be.
fn pass(net: [u8; 3], ends: &[OwnedFd; 2], ended: &[&OwnedFd; 2], may: &mut dyn FnMut() -> bool) -> Result<()> {
    let mut frame = vec![0u8; 65536];
    let mut looked = Instant::now();
    loop {
        let mut fds = [&ends[0], &ends[1], ended[0], ended[1]].map(|f| poll_in(f.as_raw_fd()));
        let left = LOOK.saturating_sub(looked.elapsed()).as_millis() as i32;
        if unsafe { libc::poll(fds.as_mut_ptr(), 4, left) } < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            bail!("waiting for the cable: {}", std::io::Error::last_os_error());
        }
        if fds[2].revents != 0 || fds[3].revents != 0 {
            return Ok(());
        }
        if looked.elapsed() >= LOOK {
            if !may() {
                return Ok(());
            }
            looked = Instant::now();
        }
        for (from, to) in [(0, 1), (1, 0)] {
            if fds[from].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                return Ok(());
            }
            // (some at a time, so that neither end waits for the other)
            for _ in 0..64 {
                if fds[from].revents == 0 {
                    break;
                }
                let n = unsafe { libc::read(ends[from].as_raw_fd(), frame.as_mut_ptr().cast(), frame.len()) };
                if n <= 0 {
                    break;
                }
                // (what doesn't go in is lost, as on any network)
                if passes(&frame[..n as usize], net) {
                    unsafe { libc::write(ends[to].as_raw_fd(), frame.as_ptr().cast(), n as usize) };
                }
            }
        }
    }
}

/// Whether this goes through: from an address on the cable to another, to all or to a group, and the question whose
/// an address is.
fn passes(frame: &[u8], net: [u8; 3]) -> bool {
    let on = |at: usize| frame.get(at..at + 3) == Some(&net[..]);
    match frame.get(12..14) {
        Some([0x08, 0x00]) => {
            let Some(to) = frame.get(30..34) else { return false };
            frame[14] >> 4 == 4 && on(26) && (on(30) || to == [255; 4] || to[0] >> 4 == 0xe)
        }
        // (Ethernet and IPv4)
        Some([0x08, 0x06]) => frame.get(14..20) == Some(&[0, 1, 8, 0, 6, 4]) && on(28) && on(38),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_ends_talk() {
        let net = NETS[0];
        let ip = |from: [u8; 4], to: [u8; 4]| [&[0u8; 12][..], &[8, 0, 0x45], &[0; 11], &from, &to, &[1, 2, 3]].concat();
        let arp = |from: [u8; 4], to: [u8; 4]| [&[0u8; 12][..], &[8, 6, 0, 1, 8, 0, 6, 4, 0, 1], &[0; 6], &from, &[0; 6], &to].concat();
        let (a, b) = ([192, 168, 77, 1], [192, 168, 77, 2]);
        for to in [b, [192, 168, 77, 255], [255; 4], [224, 0, 0, 251], [239, 1, 2, 3]] {
            assert!(passes(&ip(a, to), net), "{to:?}");
        }
        for (from, to) in [(a, [192, 168, 1, 1]), (a, [198, 51, 100, 1]), ([192, 168, 1, 5], b), ([0; 4], [255; 4]), (a, [240, 0, 0, 1])] {
            assert!(!passes(&ip(from, to), net), "{from:?} {to:?}");
        }
        assert!(passes(&arp(a, b), net) && !passes(&arp(a, [192, 168, 1, 1]), net) && !passes(&arp([10, 0, 0, 1], b), net));
        let mut v6 = ip(a, b);
        v6[12..14].copy_from_slice(&[0x86, 0xdd]);
        assert!(!passes(&v6, net));
        for n in 0..34 {
            assert!(!passes(&ip(a, b)[..n], net) && !passes(&arp(a, b)[..n], net));
        }
    }

    #[test]
    fn a_net_of_its_own() {
        let route = |to: &str, mask: &str| format!("Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\nlan0\t{to}\t00000000\t0001\t0\t0\t0\t{mask}\n");
        assert_eq!(free(""), Some(NETS[0]));
        // everywhere, and half of it
        assert_eq!(free(&route("00000000", "00000000")), Some(NETS[0]));
        assert_eq!(free(&route("00000080", "00000080")), Some(NETS[0]));
        // 192.168.77.0/24, 192.168.0.0/16, 192.168.77.128/25, and another
        assert_eq!(free(&route("004DA8C0", "00FFFFFF")), Some(NETS[1]));
        assert_eq!(free(&route("0000A8C0", "0000FFFF")), Some(NETS[2]));
        assert_eq!(free(&route("804DA8C0", "80FFFFFF")), Some(NETS[1]));
        assert_eq!(free(&route("0001A8C0", "00FFFFFF")), Some(NETS[0]));
    }

    #[test]
    fn the_other_android() {
        let args = |a: &str| asked(&a.split(' ').map(String::from).collect::<Vec<_>>());
        assert_eq!(args("launch a.b --with /games/one --menu").unwrap(), Some("/games/one".into()));
        assert_eq!(args("launch a.b").unwrap(), None);
        assert!(args("launch a.b --with").is_err() && args("launch a.b --with --menu").is_err() && args("launch a.b --with /a --with /b").is_err());
    }
}
