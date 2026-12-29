//! The menu over the game: pogue-overlay's, as Pogue's other runners have it. bar.rs shows it as two
//! more layers of the game's window (a dark tint, and the panel), and gives it the input first.
//!
//! What it does to the game is here: a pause stops the game's processes, and the rest is asked of
//! Android, which runs on.

use crate::android::Android;
use crate::container::log;
use crate::paths::Paths;
use anyhow::{Context, Result};
use pogue_overlay::overlay::{key, Action, Overlay};
use pogue_overlay::settings::{Disconnect, Settings};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Android's volume goes from 0 to this.
const STEPS: u32 = 15;
const MUSIC: &str = "cmd media_session volume --stream 3";

/// Android says that a game isn't responding when it doesn't take a press, or the letting go of one, for 5 seconds. So a
/// game is stopped only once the controllers are kept from it, unless a button is held for longer than this,
const HELD: Duration = Duration::from_millis(1000);
/// and as long as one is, it goes on for a moment this often, to take what there is by then.
const AGAIN: Duration = Duration::from_millis(2500);
/// How long it has to take it all: what is under way when it is asked to stop reaches it in the first of these.
const ARRIVES: Duration = Duration::from_millis(60);
const TAKES: Duration = Duration::from_millis(1500);

enum Job {
    /// Stopping one that is stopped lets it take its input first, too.
    Pause(bool),
    /// In percent.
    Volume(u32),
    Screenshot,
}
enum Done {
    /// Nothing came of it.
    Nothing,
    Volume(u32),
    Screenshot(bool),
}

pub struct Menu {
    pub overlay: Overlay,
    started: Instant,
    jobs: mpsc::Sender<Job>,
    done: mpsc::Receiver<Done>,
    working: usize,
    /// When to stop the game, if the controllers aren't kept from it before.
    pausing: Option<Instant>,
    battery: Option<Instant>,
    wheel: f32,
}

impl Menu {
    /// None when the launcher wants none.
    pub fn new(paths: &Paths, package: &str) -> Option<Menu> {
        let get = |name: &str| std::env::var(name).ok();
        let say = |line: &str| log::warn(&format!("menu: {line}"));
        let mut settings = Settings::from_environment(get, say);
        // The bar is bar.rs's own.
        settings.bar = false;
        // Most of Android's games are played without one.
        settings.disconnect = Disconnect::Nothing;
        if !settings.menu {
            return None;
        }
        let app = crate::android::known_apps(paths).ok().and_then(|a| a.into_iter().find(|a| a.package == package));
        if let Some(app) = app {
            if settings.title.is_empty() {
                settings.title = app.label;
            }
            settings.icon = settings.icon.or(app.icon);
        }
        if settings.title.is_empty() {
            settings.title = package.to_string();
        }
        let title = settings.title.clone();
        let mut overlay = Overlay::new(settings, get, Box::new(say));
        overlay.set_screenshot(true);
        let (jobs, work) = mpsc::channel();
        let (tell, done) = mpsc::channel();
        let (paths, package) = (paths.clone(), package.to_string());
        std::thread::spawn(move || worker(&paths, &package, &title, work, tell));
        Some(Menu { overlay, started: Instant::now(), jobs, done, working: 1, pausing: None, battery: None, wheel: 0.0 })
    }

    /// How long until `tick` may have something to do.
    pub fn wait(&self) -> Option<Duration> {
        let next = self.overlay.next_change().map(|ms| Duration::from_millis(ms.max(4)));
        let pause = self.pausing.map(|t| t.saturating_duration_since(Instant::now()));
        next.into_iter().chain((self.working > 0).then_some(Duration::from_millis(50))).chain(pause).min()
    }

    /// A notch turns it one item, however many events it comes in.
    pub fn wheel(&mut self, down: f32) {
        self.wheel += down;
        while self.wheel.abs() >= 10.0 {
            self.overlay.wheel(-self.wheel);
            self.wheel -= 10.0 * self.wheel.signum();
        }
    }

    pub fn tick(&mut self) {
        while let Ok(done) = self.done.try_recv() {
            self.working = self.working.saturating_sub(1);
            match done {
                Done::Nothing => {}
                Done::Volume(percent) => self.overlay.set_volume(Some(percent)),
                Done::Screenshot(worked) => self.overlay.screenshot_result(worked),
            }
        }
        if self.overlay.has_input() && self.battery.is_none_or(|t| t.elapsed().as_secs() >= 30) {
            self.battery = Some(Instant::now());
            self.overlay.set_battery(battery());
        }
        self.overlay.tick(self.started.elapsed().as_millis() as u64);
    }

    /// Does what the player chose. Quitting, and what the opening menu means for the game's input,
    /// are left to the caller.
    pub fn act(&mut self, action: &Action) {
        let job = match action {
            Action::SetPaused(true) => {
                self.pausing = Some(Instant::now() + HELD);
                return;
            }
            Action::SetPaused(false) => Job::Pause(false),
            Action::SetVolume(percent) => Job::Volume(*percent),
            Action::Screenshot => {
                self.working += 1;
                Job::Screenshot
            }
            // It has to be running to end.
            Action::Quit(_) => Job::Pause(false),
            _ => return,
        };
        if matches!(job, Job::Pause(_)) {
            self.pausing = None;
        }
        let _ = self.jobs.send(job);
    }

    /// Stops the game, if that is asked for and it is time. `kept`: whether the controllers are kept from it.
    pub fn pause_when(&mut self, kept: bool) {
        let now = Instant::now();
        if self.pausing.is_some_and(|at| kept || at <= now) {
            self.pausing = (!kept).then_some(now + AGAIN);
            let _ = self.jobs.send(Job::Pause(true));
        }
    }
}

/// Its thread ends with the menu, and the game isn't left stopped.
fn worker(paths: &Paths, package: &str, title: &str, work: mpsc::Receiver<Job>, tell: mpsc::Sender<Done>) {
    let volume = || -> Result<u32> {
        let out = Android::attach(paths)?.sh(&format!("{MUSIC} --get"))?;
        volume_of(&out).with_context(|| format!("Android's volume: {out}"))
    };
    match volume() {
        Ok(steps) => {
            let _ = tell.send(Done::Volume(steps * 100 / STEPS));
        }
        Err(e) => {
            log::warn(&format!("menu: {e:#}"));
            // (or the menu would keep looking for the answer)
            let _ = tell.send(Done::Nothing);
        }
    }
    let mut paused = false;
    let mut next = VecDeque::new();
    while let Some(job) = next.pop_front().or_else(|| work.recv().ok()) {
        let done = match job {
            Job::Pause(true) => {
                if std::mem::replace(&mut paused, true) {
                    let _ = pause(paths, package, false);
                }
                let taken = has_taken_all(paths, package, || {
                    next.extend(work.try_iter());
                    next.iter().any(|j| matches!(j, Job::Pause(_)))
                });
                // (not any more, if it is to go on by now)
                if taken { pause(paths, package, true) } else { Ok(()) }
            }
            Job::Pause(false) => {
                paused = false;
                pause(paths, package, false)
            }
            Job::Volume(mut percent) => {
                // Only the last of several, as the key is held.
                next.extend(work.try_iter());
                while let Some(Job::Volume(p)) = next.front() {
                    percent = *p;
                    next.pop_front();
                }
                let steps = (percent * STEPS + 50) / 100;
                // (the smallest is still heard)
                let steps = if percent > 0 { steps.max(1) } else { 0 };
                Android::attach(paths).and_then(|a| a.sh(&format!("{MUSIC} --set {steps}"))).map(|_| ())
            }
            Job::Screenshot => {
                let r = screenshot(paths, title);
                let _ = tell.send(Done::Screenshot(r.is_ok()));
                r
            }
        };
        if let Err(e) = done {
            log::warn(&format!("menu: {e:#}"));
        }
    }
    if paused {
        let _ = pause(paths, package, false);
    }
}

/// Waits until the game has taken the input there is for it, or for as long as it may take. False when `over` says so.
fn has_taken_all(paths: &Paths, package: &str, mut over: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + TAKES;
    std::thread::sleep(ARRIVES);
    while !over() {
        let waits = Android::attach(paths).and_then(|a| a.sh("dumpsys -t 1 input")).is_ok_and(|said| input_waits(&said, package));
        if over() {
            break;
        }
        if !waits || Instant::now() >= end {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Whether Android has input that one of the package's windows didn't take yet, or that it has yet to give to any.
fn input_waits(said: &str, package: &str) -> bool {
    let mut its = false;
    // (how it was when a game last didn't respond comes after it)
    said.lines().map(str::trim).take_while(|l| !l.contains("at time of last ANR")).any(|l| {
        if let Some((_, window)) = l.split_once("channelName='") {
            let name = window.split('\'').next().unwrap_or("");
            its = name.split([' ', '/']).any(|part| part == package);
        }
        let queue = |name: &str| l.strip_prefix(name).is_some_and(|rest| !rest.contains("<empty>"));
        queue("InboundQueue:") || its && (queue("OutboundQueue:") || queue("WaitQueue:"))
    })
}

fn pause(paths: &Paths, package: &str, on: bool) -> Result<()> {
    let a = Android::attach(paths)?;
    // Twice: it can have started another just then.
    for _ in 0..2 {
        for pid in a.game_pids(package) {
            unsafe { libc::kill(pid, if on { libc::SIGSTOP } else { libc::SIGCONT }) };
        }
    }
    Ok(())
}

/// "... volume is 5 in range [0..15]"
fn volume_of(out: &str) -> Option<u32> {
    out.lines().find_map(|l| l.split_once("volume is ")?.1.split(' ').next()?.parse().ok()).filter(|v| *v <= STEPS)
}

/// The game alone: Android knows nothing of the menu.
fn screenshot(paths: &Paths, title: &str) -> Result<()> {
    let out = Android::attach(paths)?.command(&["/system/bin/screencap", "-p"]).output().context("asking Android for its picture")?;
    if !out.stdout.starts_with(b"\x89PNG") {
        anyhow::bail!("Android gave no picture: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let folder = pictures(paths);
    std::fs::create_dir_all(&folder)?;
    let mut name: String = title.chars().map(|c| if c == '/' || c.is_control() { '_' } else { c }).take(60).collect();
    if name.is_empty() || name.starts_with('.') {
        name = format!("Game{name}");
    }
    let time = crate::sys::local_time();
    let named = |n: u32| if n < 2 { format!("{name} {time}.png") } else { format!("{name} {time} {n}.png") };
    let path = (1..).map(|n| folder.join(named(n))).find(|p| !p.exists()).unwrap();
    std::fs::write(&path, &out.stdout).with_context(|| format!("writing {}", path.display()))
}

/// The player's Pictures folder, where their desktop says it is.
fn pictures(paths: &Paths) -> PathBuf {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return paths.root.join("screenshots") };
    let config = std::env::var_os("XDG_CONFIG_HOME").map_or(home.join(".config"), PathBuf::from);
    let dirs = std::fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
    let set = dirs.lines().find_map(|l| l.trim().strip_prefix("XDG_PICTURES_DIR=")).map(|v| v.trim_matches('"'));
    let folder = match set {
        Some(v) if v.starts_with("$HOME/") => home.join(&v[6..]),
        Some(v) if v.starts_with('/') => v.into(),
        _ => home.join("Pictures"),
    };
    if folder.is_dir() { folder } else { paths.root.join("screenshots") }
}

/// In percent, and whether it is charging.
fn battery() -> Option<(u32, bool)> {
    std::fs::read_dir("/sys/class/power_supply").ok()?.flatten().find_map(|e| {
        let read = |f: &str| std::fs::read_to_string(e.path().join(f)).map(|s| s.trim().to_string()).unwrap_or_default();
        // (a controller's or mouse's says "Device")
        if read("type") != "Battery" || read("scope") == "Device" {
            return None;
        }
        Some((read("capacity").parse().ok()?, read("status") == "Charging"))
    })
}

/// The key's number for the menu, from the kernel's. Keys it has no use for still have one, so that
/// it can keep them from the game.
pub fn key_for(evdev: u32) -> u32 {
    match evdev {
        1 => key::ESCAPE,
        14 => key::BACKSPACE,
        15 => key::TAB,
        16 => key::Q,
        17 => key::W,
        19 => key::R,
        28 => key::ENTER,
        30 => key::A,
        31 => key::S,
        32 => key::D,
        42 => key::LEFT_SHIFT,
        54 => key::RIGHT_SHIFT,
        57 => key::SPACE,
        96 => key::KEYPAD_ENTER,
        103 => key::UP,
        105 => key::LEFT,
        106 => key::RIGHT,
        108 => key::DOWN,
        other => 0x10000 + other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_that_waits() {
        let said = |inbound: &str, game: &str, other: &str| {
            let window = |name: &str, waits: &str| format!("    350: channelName='ae0e003 {name} (server)', windowName='ae0e003 {name} (server)', status=NORMAL\n      OutboundQueue: <empty>\n      WaitQueue: {waits}\n");
            let now = format!("  InboundQueue: {inbound}\n  Connections:\n{}{}", window("a.game/a.game.Main", game), window("a.game.two/a.Main", other));
            format!("Input Dispatcher State:\n{now}\nInput Dispatcher State at time of last ANR:\n{}", window("a.game/a.game.Main", "length=2"))
        };
        let (none, some) = ("<empty>", "length=1\n        KeyEvent, seq=4, age=1539ms");
        assert!(!input_waits(&said(none, none, none), "a.game"));
        assert!(input_waits(&said(none, some, none), "a.game") && input_waits(&said(some, none, none), "a.game"));
        assert!(!input_waits(&said(none, none, some), "a.game") && input_waits(&said(none, none, some), "a.game.two"));
        assert!(!input_waits("", "a.game"));
    }

    #[test]
    fn androids_volume() {
        assert_eq!(volume_of("[V] will control stream=3 (STREAM_MUSIC)\n[V] will get volume\n[V] volume is 5 in range [0..15]\n"), Some(5));
        assert_eq!(volume_of("Error: no such service"), None);
    }
}
