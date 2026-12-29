//! Which games may use the internet: a setting for all of them, and one of its own for each game that has it.
//!
//! A game that may not is started in an Android without a network. Where Android has one, for others' sake or because it was
//! running, Linux finds no way out for the programs of that game: rules for its user id, before those of Android's netd.
//! (Android's own way is BPF, which only the host's root may load: watcher.rs.)

use crate::android::Android;
use crate::container::{self, Network, State};
use crate::paths::Paths;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// In State::asked: all games that aren't kept from the internet by name.
const ALL: &str = "*";

/// The user ids of apps in Android, and of their isolated processes, which don't tell whose they are. No further than
/// userns.rs has ids: Linux refuses a rule whose ends don't exist.
const APPS: (u32, u32) = (10000, 14999);
const ISOLATED: (u32, u32) = (90000, 99999);

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// For every game without a setting of its own.
    enabled: bool,
    packages: BTreeMap<String, bool>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { enabled: true, packages: BTreeMap::new() }
    }
}

impl Settings {
    /// (One that can't be read is an error: it may have kept a game from the internet.)
    pub fn load(paths: &Paths) -> Result<Settings> {
        match std::fs::read(paths.access()) {
            Ok(s) => serde_json::from_slice(&s).with_context(|| format!("reading {}", paths.access().display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", paths.access().display())),
        }
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        crate::paths::ensure_dir(&paths.root)?;
        crate::sys::replace(&paths.access(), &serde_json::to_vec_pretty(self)?)
    }

    /// For one game (None: as all the others), or for all without a setting of their own.
    pub fn set(&mut self, package: Option<&str>, enabled: Option<bool>) {
        match (package, enabled) {
            (Some(p), Some(e)) => drop(self.packages.insert(p.into(), e)),
            (Some(p), None) => drop(self.packages.remove(p)),
            (None, e) => self.enabled = e.unwrap_or(true),
        }
    }

    /// Forgets the games' own settings.
    pub fn forget_games(&mut self) {
        self.packages.clear();
    }

    pub fn allows(&self, package: &str) -> bool {
        self.own(package).unwrap_or(self.enabled)
    }

    pub fn own(&self, package: &str) -> Option<bool> {
        self.packages.get(package).copied()
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// What an Android for this game needs, or one for any game.
    pub fn network(&self, package: Option<&str>) -> Network {
        let some = match package {
            Some(p) => self.allows(p),
            None => self.enabled || self.packages.values().any(|e| *e),
        };
        if some { Network::Internet } else { Network::None }
    }

    /// The user ids to keep from the network, as (first, last). `asked`: State::asked.
    fn blocked(&self, users: &[(String, u32)], asked: &[String]) -> Vec<(u32, u32)> {
        let asked_for = |p: &str| asked.iter().any(|a| a == p);
        let others = self.enabled || asked_for(ALL);
        let allowed = |p: &str| asked_for(p) || self.own(p).unwrap_or(others);
        let in_reach = |uid: &u32| (APPS.0..=APPS.1).contains(uid);
        // (apps can share an id: one that may not decides)
        let ids = |may: bool| {
            let v = users.iter().filter(|(p, _)| allowed(p) == may).map(|(_, uid)| *uid).filter(in_reach);
            v.collect::<std::collections::BTreeSet<u32>>()
        };
        let (yes, no) = (ids(true), ids(false));
        let mut v = Vec::new();
        if others {
            v.extend(no.iter().map(|uid| (*uid, *uid)));
        } else {
            // All of them, those of games still to be installed too, but for the ones that may.
            let mut from = APPS.0;
            for uid in yes.difference(&no) {
                if *uid > from {
                    v.push((from, uid - 1));
                }
                from = uid + 1;
            }
            if from <= APPS.1 {
                v.push((from, APPS.1));
            }
        }
        if !v.is_empty() {
            v.push(ISOLATED);
        }
        v
    }
}

/// The installed packages with their user ids in Android, its own too. Android doesn't have to run.
fn users(paths: &Paths) -> Result<Vec<(String, u32)>> {
    let file = paths.data().join("system/packages.list");
    match std::fs::read_to_string(&file) {
        Ok(text) => Ok(parse_users(&text)),
        // (before the first start)
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
    }
}

fn parse_users(text: &str) -> Vec<(String, u32)> {
    text.lines()
        .filter_map(|l| {
            let mut words = l.split(' ');
            Some((words.next()?.to_string(), words.next()?.parse().ok()?))
        })
        .collect()
}

/// Notes that the network was asked for on the command line, which counts for more than the settings: for one game, or for
/// all but those kept from it by name.
pub fn asked(paths: &Paths, package: Option<&str>, asked: bool) -> Result<()> {
    let Some(mut state) = State::load(paths) else { return Ok(()) };
    let name = package.unwrap_or(ALL);
    if state.asked.iter().any(|a| a == name) == asked {
        return Ok(());
    }
    state.asked.retain(|a| a != name);
    if asked {
        state.asked.push(name.into());
    }
    state.save(paths)
}

/// The same as `apply`, for an Android that may have only just been started: at first it has no shell yet.
pub fn apply_starting(paths: &Paths) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let r = apply(paths);
        let over = Instant::now() > end || crate::ending::asked() || container::running(paths).is_none();
        if r.is_ok() || over {
            return r;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Has the settings count in the running Android. While it starts, this waits until netd has made its own rules, since it
/// takes away all others before that; no app runs until then.
pub fn apply(paths: &Paths) -> Result<()> {
    let Some(state) = container::running(paths).filter(|s| s.reaches() != Network::None) else { return Ok(()) };
    let blocked = Settings::load(paths)?.blocked(&users(paths)?, &state.asked);
    if blocked.is_empty() && !state.blocks {
        return Ok(());
    }
    Android::attach(paths)?.sh(&script(&blocked)).context("keeping games from the network")?;
    if let Some(mut state) = State::load(paths).filter(|s| s.blocks == blocked.is_empty()) {
        state.blocks = !blocked.is_empty();
        state.save(paths)?;
    }
    Ok(())
}

/// The new rules are there before the old ones go, so that nothing gets out in between.
fn script(blocked: &[(u32, u32)]) -> String {
    let add = |pref: u32| -> String { blocked.iter().map(|(a, b)| format!("$ip rule add pref {pref} uidrange {a}-{b} unreachable || exit 1; ")).collect() };
    let clear = |pref: u32| format!("while $ip rule del pref {pref} 2>/dev/null; do :; done; ");
    format!(
        "for ip in 'ip -4' 'ip -6'; do \
         [ \"$ip\" = 'ip -6' ] && [ ! -e /proc/net/if_inet6 ] && continue; \
         n=0; until $ip rule | grep -q '^32000:'; do n=$((n+1)); [ $n -gt 1500 ] && exit 1; sleep 0.02; done; \
         {}{}{}{}{}done",
        clear(6), add(6), clear(5), add(5), clear(6)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn users() -> Vec<(String, u32)> {
        parse_users("android 1000 0 /data/system x\na.a 10020 0 /data/user/0/a.a x\nb.b 10021 0 /data/user/0/b.b x\nc.c 10025 1 /x\n")
    }

    #[test]
    fn who_is_kept_out() {
        let mut s = Settings::default();
        assert!(s.blocked(&users(), &[]).is_empty() && s.network(None) == Network::Internet);
        s.set(Some("b.b"), Some(false));
        assert_eq!(s.blocked(&users(), &[]), [(10021, 10021), ISOLATED]);
        assert_eq!((s.network(Some("a.a")), s.network(Some("b.b")), s.network(None)), (Network::Internet, Network::None, Network::Internet));
        // asked for on the command line
        assert!(s.blocked(&users(), &["b.b".into()]).is_empty());
        assert_eq!(s.blocked(&users(), &[ALL.into()]), [(10021, 10021), ISOLATED]);

        s.set(None, Some(false));
        assert_eq!(s.blocked(&users(), &[]), [APPS, ISOLATED]);
        assert_eq!(s.blocked(&users(), &[ALL.into()]), [(10021, 10021), ISOLATED]);
        assert_eq!(s.network(None), Network::None);
        s.set(Some("b.b"), Some(true));
        assert_eq!(s.blocked(&users(), &[]), [(10000, 10020), (10022, 14999), ISOLATED]);
        assert_eq!((s.network(None), s.network(Some("a.a"))), (Network::Internet, Network::None));
        s.set(Some("a.a"), Some(true));
        assert_eq!(s.blocked(&users(), &[]), [(10000, 10019), (10022, 14999), ISOLATED]);
        s.set(Some("a.a"), None);
        assert_eq!((s.own("a.a"), s.allows("a.a")), (None, false));
        // two with one id
        let shared = [("a.a".to_string(), 10021), ("b.b".to_string(), 10021)];
        assert_eq!(s.blocked(&shared, &[]), [APPS, ISOLATED]);
    }

    #[test]
    fn settings_are_kept() {
        let dir = crate::sys::test_dir("access");
        let paths = Paths { root: dir.join("root"), run: dir.join("run") };
        assert_eq!(Settings::load(&paths).unwrap(), Settings::default());
        let mut s = Settings::default();
        s.set(None, Some(false));
        s.set(Some("a.b"), Some(true));
        s.save(&paths).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), s);
        // (not taken for "everything is allowed")
        std::fs::write(paths.access(), "{").unwrap();
        assert!(Settings::load(&paths).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
