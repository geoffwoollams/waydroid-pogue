//! Ending a game: it is sent away first, as a phone's home button does, which has it save, and Android is stopped
//! once it has. A game or an Android that is stuck is not waited for: each step goes on only as long as there is a
//! sign of work.

use crate::android::Android;
use crate::sys;
use anyhow::{Context, Result};
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// Without any sign of work for this long, something is stuck.
const STUCK: Duration = Duration::from_secs(2);
/// The longest a game may take to save. (Launchers end what takes much longer.)
const WHOLE: Duration = Duration::from_secs(6);
/// What a game may still write once Android has its answer.
const AFTERWARDS: Duration = Duration::from_millis(500);

// ---------------------------------------------------------------------------------------
// Being asked to end (SIGTERM, Ctrl+C, a closed terminal)

/// How often that was, and what tells of it.
static ASKED: AtomicU32 = AtomicU32::new(0);
static TELL: AtomicI32 = AtomicI32::new(-1);
static WANTED: AtomicBool = AtomicBool::new(false);

/// From `listen` on, this program ends the game when it is asked to end, not itself alone.
pub fn expect() {
    WANTED.store(true, Ordering::SeqCst);
}

/// Called when there is an Android to be stopped: until then, ending at once is right.
pub fn listen() {
    extern "C" fn note(_: libc::c_int) {
        ASKED.fetch_add(1, Ordering::SeqCst);
        unsafe {
            let errno = *libc::__errno_location();
            libc::write(TELL.load(Ordering::SeqCst), 1u64.to_ne_bytes().as_ptr() as *const _, 8);
            *libc::__errno_location() = errno;
        }
    }
    if !WANTED.swap(false, Ordering::SeqCst) {
        return;
    }
    unsafe {
        TELL.store(libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK), Ordering::SeqCst);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            let mut now: libc::sigaction = std::mem::zeroed();
            // (one that our caller has ignored, as nohup does, stays so)
            if libc::sigaction(signal, std::ptr::null(), &mut now) == 0 && now.sa_sigaction == libc::SIG_DFL {
                now.sa_sigaction = note as extern "C" fn(libc::c_int) as usize;
                now.sa_flags = libc::SA_RESTART;
                libc::sigaction(signal, &now, std::ptr::null_mut());
            }
        }
    }
}

pub fn asked() -> bool {
    times() > 0
}

pub fn times() -> u32 {
    ASKED.load(Ordering::SeqCst)
}

/// Something to wait on for that; it stays that way.
pub fn news() -> Option<RawFd> {
    Some(TELL.load(Ordering::SeqCst)).filter(|fd| *fd >= 0)
}

// ---------------------------------------------------------------------------------------

/// How long to go on waiting for some processes: as long as they work, but not for ever.
pub struct Patience {
    of: Vec<i32>,
    used: u64,
    worked: Instant,
    end: Instant,
    /// How often this program had been asked to end: once more means at once.
    asked: u32,
}

impl Patience {
    pub fn new(of: Vec<i32>, end: Instant) -> Patience {
        Patience { used: work(&of).0, of, worked: Instant::now(), end, asked: times() }
    }

    /// Whether they are stuck, or have had long enough.
    pub fn over(&mut self) -> bool {
        let now = Instant::now();
        let (used, busy) = work(&self.of);
        if used != self.used || busy {
            (self.used, self.worked) = (used, now);
        }
        now >= self.end || now - self.worked >= STUCK || times() > self.asked
    }
}

/// The processor time these processes have used (ns), and whether one of them waits for a disk.
fn work(of: &[i32]) -> (u64, bool) {
    let (mut used, mut busy) = (0u64, false);
    for pid in of {
        for t in std::fs::read_dir(format!("/proc/{pid}/task")).into_iter().flatten().flatten() {
            let read = |f: &str| std::fs::read_to_string(t.path().join(f)).unwrap_or_default();
            used = used.wrapping_add(read("schedstat").split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0));
            busy |= read("stat").rsplit(')').next().is_some_and(|s| s.starts_with(" D"));
        }
    }
    (used, busy)
}

/// Sends the game away and waits until it has saved. An error: Android doesn't answer. Either way it can be stopped now.
pub fn goodbye(a: &Android, package: &str) -> Result<()> {
    let end = Instant::now() + WHOLE;
    let game = a.game_pids(package);
    if game.is_empty() {
        return Ok(());
    }
    // One that the menu has paused can't save.
    for pid in &game {
        unsafe { libc::kill(*pid, libc::SIGCONT) };
    }
    let since = Android::uptime_ms();
    a.go_home_until(end).context("sending the game away")?;
    let_save(a, package, since, end);
    Ok(())
}

/// Waits until the game, sent away at `since` (uptime_ms), has saved.
pub fn has_left(a: &Android, package: &str, since: u64) {
    let_save(a, package, since, Instant::now() + WHOLE);
}

fn let_save(a: &Android, package: &str, since: u64, end: Instant) {
    let game = a.game_pids(package);
    // Android's own numbers for them
    let inside: Vec<i32> = game.iter().filter_map(|pid| sys::inner_pid(*pid)).collect();
    let mut patience = Patience::new(game.clone(), end);
    let mut told: Option<Instant> = None;
    while !patience.over() && a.game_pids(package).iter().any(|pid| game.contains(pid)) {
        // An app writes this down when its onStop is over, and what it saved in the background by then is written too.
        if told.is_none() && a.stopped_since(since, &inside, &mut patience) {
            told = Some(Instant::now());
        }
        if told.is_some_and(|t| t.elapsed() >= AFTERWARDS) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn what_works_is_waited_for_and_what_is_stuck_is_not() {
        let far = Instant::now() + Duration::from_secs(60);
        let mut busy = Command::new("sh").args(["-c", "while :; do :; done"]).spawn().unwrap();
        let mut still = Command::new("sleep").arg("60").spawn().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let (mut one, mut other) = (Patience::new(vec![busy.id() as i32], far), Patience::new(vec![still.id() as i32], far));
        let t = Instant::now();
        while !other.over() {
            assert!(!one.over() && t.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(t.elapsed() >= STUCK);
        assert!(Patience::new(vec![busy.id() as i32], Instant::now()).over());
        for c in [&mut busy, &mut still] {
            c.kill().unwrap();
            c.wait().unwrap();
        }
    }
}
