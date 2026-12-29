//! Running Android as the player: a user namespace in which Android's users are the player
//! and the spare user ids /etc/subuid sets aside for them.
//!
//! Android's "system" user (1000) is the player: it is the one that opens the Wayland and
//! sound sockets and the GPU. Every other user, Android's root included, is a spare id
//! that owns nothing on the host.

use crate::paths::Session;
use crate::sys;
use anyhow::{bail, Context, Result};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

/// Android's id for its "system" user.
const SYSTEM: u32 = 1000;

/// The Android ids in use, as (first, how many). Together they must fit in the 65536 ids a
/// user is normally given, so not everything is there: 5000 apps rather than 10000.
const RANGES: [(u32, u32); 9] = [
    (0, 10000),     // the system's own
    (10000, 5000),  // apps
    (20000, 5000),  // apps' cache groups
    (30000, 5000),  // apps' external data groups
    (40000, 5000),  // apps' external cache groups
    (50000, 5000),  // groups shared by an app's copies
    (60000, 5536),  // the vendor's, and nobody (65534)
    (90000, 10000), // isolated processes
    // No one's, but netd's routing rule for "all users" ends here, and Linux refuses a rule
    // whose ends don't exist. It must come last: its host id has to be the highest.
    (i32::MAX as u32, 1),
];

const fn total() -> u32 {
    let (mut n, mut i) = (0, 0);
    while i < RANGES.len() {
        n += RANGES[i].1;
        i += 1;
    }
    n
}
/// How many spare ids Android takes.
pub const IDS: u32 = total();

/// The first of a user's spare ids, from /etc/subuid or /etc/subgid.
fn spare(file: &str, session: &Session) -> Option<u32> {
    parse_spare(&std::fs::read_to_string(file).ok()?, &session.user, session.uid)
}

fn parse_spare(text: &str, user: &str, uid: u32) -> Option<u32> {
    text.lines().find_map(|l| {
        let mut f = l.trim().split(':');
        let who = f.next()?;
        let (first, count): (u32, u32) = (f.next()?.parse().ok()?, f.next()?.parse().ok()?);
        ((who == user || who.parse() == Ok(uid)) && count >= IDS).then_some(first)
    })
}

pub fn has_spare_ids(session: &Session) -> bool {
    spare("/etc/subuid", session).is_some() && spare("/etc/subgid", session).is_some()
}

/// (id in Android, id on the host, how many)
type Extent = (u32, u32, u32);

fn extents(me: u32, first_spare: u32) -> Vec<Extent> {
    let mut v = Vec::new();
    let mut host = first_spare;
    for (start, count) in RANGES {
        if start <= SYSTEM && SYSTEM < start + count {
            let before = SYSTEM - start;
            v.push((start, host, before));
            v.push((SYSTEM, me, 1));
            // (the spare id that would have been the system user's stays unused)
            v.push((SYSTEM + 1, host + before + 1, count - before - 1));
        } else {
            v.push((start, host, count));
        }
        host += count;
    }
    v
}

/// The host's user and group ids for all of Android's.
pub struct Map {
    uids: Vec<Extent>,
    gids: Vec<Extent>,
}

fn find(map: &[Extent], id: u32) -> Option<u32> {
    map.iter().find(|(a, _, n)| id >= *a && id - a < *n).map(|(a, h, _)| h + (id - a))
}

impl Map {
    pub fn new(session: &Session) -> Result<Map> {
        let (Some(u), Some(g)) = (spare("/etc/subuid", session), spare("/etc/subgid", session)) else {
            bail!("{} has no {IDS} spare user ids in /etc/subuid and /etc/subgid; `waydroid-pogue setup` (as root) adds them", session.user);
        };
        Ok(Map { uids: extents(session.uid, u), gids: extents(session.gid, g) })
    }
    /// The host's group for one of Android's.
    pub fn gid(&self, android: u32) -> Option<u32> {
        find(&self.gids, android)
    }

    /// Gives `pid`'s new user namespace these ids. newuidmap and newgidmap (setuid, from
    /// the shadow package) check them against /etc/subuid and /etc/subgid.
    pub fn apply(&self, pid: i32) -> Result<()> {
        for (tool, map) in [("newuidmap", &self.uids), ("newgidmap", &self.gids)] {
            let out = Command::new(tool)
                .arg(pid.to_string())
                .args(map.iter().flat_map(|(a, h, n)| [a.to_string(), h.to_string(), n.to_string()]))
                .stdin(Stdio::null())
                .output()
                .with_context(|| format!("running {tool}"))?;
            if !out.status.success() {
                bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
            }
        }
        Ok(())
    }
}

/// newuidmap and newgidmap can't be brought along: they have to be setuid.
pub fn check_tools() -> Result<()> {
    if ["newuidmap", "newgidmap"].iter().any(|t| crate::container::which(t).is_none()) {
        bail!("newuidmap and newgidmap are missing: install them first (the package is called uidmap, shadow or shadow-utils)");
    }
    Ok(())
}

/// Whether this Linux lets only chosen programs use user namespaces (Ubuntu's AppArmor).
pub fn restricted() -> bool {
    std::fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns").is_ok_and(|s| s.trim() == "1")
}

/// Runs `waydroid-pogue __userns-in COMMAND` as root in an existing user namespace, even one
/// whose processes are gone.
pub fn command_in(ns: std::fs::File, command: &str) -> Result<Command> {
    let mut c = Command::new(std::env::current_exe()?);
    c.arg("__userns-in").arg(command).stdin(ns);
    Ok(c)
}

/// The other side of `command_in`: the namespace is standard input.
pub fn in_main(args: &[String]) -> Result<i32> {
    sys::check(unsafe { libc::setns(0, libc::CLONE_NEWUSER) }, "entering Android's user namespace")?;
    become_root()?;
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["empty-scope", dir] => {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            crate::container::empty_scope(Path::new(dir), deadline);
        }
        _ => bail!("__userns-in: unknown command"),
    }
    Ok(0)
}

/// Android's root, in a user namespace just made or entered.
pub fn become_root() -> Result<()> {
    unsafe {
        sys::check(libc::setresgid(0, 0, 0), "becoming Android's root (group)")?;
        sys::check(libc::setgroups(0, std::ptr::null()), "dropping groups")?;
        sys::check(libc::setresuid(0, 0, 0), "becoming Android's root")
    }
}

/// Runs `waydroid-pogue __userns ARGS` as Android's root, in a user namespace of its own:
/// for files that belong to Android's users.
pub fn run(session: &Session, args: &[&std::ffi::OsStr]) -> Result<()> {
    ask(session, args).map(|_| ())
}

/// The same, and returns what it says.
pub fn ask(session: &Session, args: &[&std::ffi::OsStr]) -> Result<String> {
    let map = Map::new(session)?;
    let mut child = Command::new(std::env::current_exe()?)
        .arg("__userns")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    // The namespace is there once the child says so; it goes on once it has its ids.
    let mut from = child.stdout.take().unwrap();
    let mapped = from.read_exact(&mut [0]).map_err(Into::into).and_then(|_| map.apply(child.id() as i32));
    let mut go = child.stdin.take().unwrap();
    if mapped.is_ok() {
        let _ = go.write_all(b"g");
    }
    drop(go);
    let mut said = String::new();
    let read = from.read_to_string(&mut said);
    let status = child.wait()?;
    mapped.context("making a user namespace")?;
    if !status.success() {
        bail!("failed as Android's root ({status})");
    }
    read?;
    Ok(said)
}

/// The other side of `ask`.
pub fn child_main(args: &[String]) -> Result<i32> {
    sys::check(unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) }, "making a user namespace")?;
    std::io::stdout().write_all(b"r")?;
    std::io::stdout().flush()?;
    if std::io::stdin().read_exact(&mut [0]).is_err() {
        return Ok(1); // the parent reports why
    }
    become_root()?;
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        // Can this namespace mount at all? (Ubuntu's AppArmor may forbid it.)
        ["probe"] => {
            sys::mount(None, Path::new("/"), None, libc::MS_REC | libc::MS_PRIVATE, None)?;
            sys::mount(Some("tmpfs"), Path::new("/tmp"), Some("tmpfs"), 0, None)?;
        }
        ["unpack", image, dest] => crate::erofs::unpack(Path::new(image), Path::new(dest))?,
        ["remove", dir] => std::fs::remove_dir_all(dir)?,
        ["sizes", data] => print!("{}", crate::packages::sizes(Path::new(data))?),
        ["clear", data, package, what] => crate::packages::clear(Path::new(data), package, what)?,
        ["clear-shared", data, package] => crate::packages::clear_shared(Path::new(data), package)?,
        ["save", data, package, file] => crate::backup::save(Path::new(data), package, file)?,
        ["copy-obb", from, data, package] => crate::backup::copy_obb(Path::new(from), Path::new(data), package)?,
        ["load", data, package, file] => crate::backup::load(Path::new(data), package, file)?,
        _ => bail!("__userns: unknown command"),
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_fit_and_map() {
        assert!(IDS <= 65536);
        let m = extents(1000, 100000);
        assert_eq!(find(&m, 0), Some(100000));
        assert_eq!(find(&m, 999), Some(100999));
        assert_eq!(find(&m, 1000), Some(1000));
        assert_eq!(find(&m, 1001), Some(101001));
        assert_eq!(find(&m, 10000), Some(110000));
        assert_eq!(find(&m, 15000), None);
        assert_eq!(find(&m, 20000), Some(115000));
        assert_eq!(find(&m, 99999), Some(100000 + IDS - 2));
        assert_eq!(find(&m, i32::MAX as u32), Some(100000 + IDS - 1));
    }

    #[test]
    fn spare_ids() {
        let t = "other:100000:65536\nme:165536:1000\nme:200000:65536\n";
        assert_eq!(parse_spare(t, "me", 1000), Some(200000));
        assert_eq!(parse_spare("1000:5:65536", "me", 1000), Some(5));
        assert_eq!(parse_spare(t, "nobody", 1), None);
    }
}
