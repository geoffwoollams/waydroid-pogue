//! What games may use: the internet, the microphone and the player's clipboard.
//!
//! The internet: a setting for all of them, and one of its own for each game that has it.
//!
//! A game that may not is started in an Android without a network. Where Android has one, for others' sake or because it was
//! running, nothing that the programs of that game send leaves it: a filter for its user id (filter.rs), and rules by which
//! Linux finds no way out for it, before those of Android's netd, so that it is told at once. Android is told too, for what its
//! services do for games: downloads. (Android's own way for the rest is BPF, which only the host's root may load: watcher.rs.)
//!
//! A game that may use only the internet is started in an Android that reaches no more (container.rs). Where Android reaches
//! more, what the game sends gets an address of its own, and pasta, which sees the computer's networks and VPNs, refuses
//! what comes from it and goes there. The same goes for what Android's services open for games.
//!
//! The microphone and the clipboard: only for games that were allowed them. Games get every permission they ask for when they
//! are installed, since nobody can be asked later, so Android is told that this one doesn't count: the game hears silence,
//! and finds nothing in the clipboard. What the player copies doesn't get as far as Android either (bar.rs).

use crate::android::Android;
use crate::container::{self, Network, State};
use crate::paths::Paths;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// In State::asked: all games that aren't kept from the internet by name.
const ALL: &str = "*";

/// The user ids of apps in Android, and of their isolated processes, which don't tell whose they are. No further than
/// userns.rs has ids: Linux refuses a rule whose ends don't exist.
const APPS: (u32, u32) = (10000, 14999);
const ISOLATED: (u32, u32) = (90000, 99999);
/// What downloads for games, as a user of its own.
const DOWNLOADS: &str = "com.android.providers.downloads";
/// An app's part in Android's "SDK sandbox" has the app's id and this.
const SANDBOX: u32 = 10000;
/// Android's own that open connections for apps: the system, whose sockets for IPsec are given to apps, and the media server,
/// which gets RTSP streams. They need no network themselves, so they have none while a game may not.
const SERVICES: [(u32, u32); 2] = [(1000, 1000), (1013, 1013)];
/// In Android's network policies: nothing, whatever the network.
const REJECT_ALL: u32 = 0x40000;

/// What a game may use of the network: nothing, the internet but nothing on this computer or in its networks, or all.
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub enum Level {
    No,
    Remote,
    Yes,
}

impl Level {
    pub fn word(self) -> &'static str {
        match self {
            Level::No => "disabled",
            Level::Remote => "internet-only",
            Level::Yes => "enabled",
        }
    }
}

/// (Without the one in between it was yes or no. An older version refuses a file that has it.)
impl Serialize for Level {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Level::Remote => s.serialize_str("remote"),
            l => s.serialize_bool(*l == Level::Yes),
        }
    }
}

impl<'de> Deserialize<'de> for Level {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Level, D::Error> {
        match serde_json::Value::deserialize(d)? {
            serde_json::Value::Bool(true) => Ok(Level::Yes),
            serde_json::Value::Bool(false) => Ok(Level::No),
            serde_json::Value::String(s) if s == "remote" => Ok(Level::Remote),
            v => Err(serde::de::Error::custom(format!("{v} is no setting for the internet"))),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// For every game without a setting of its own.
    enabled: Level,
    packages: BTreeMap<String, Level>,
    /// The games that may listen
    microphone: BTreeSet<String>,
    /// The games that may see what the player copies, and copy something themselves
    clipboard: BTreeSet<String>,
    /// The games that Android was told to do nothing on the network for, with their user ids: it remembers that
    told: BTreeMap<String, u32>,
}

/// What no game may use unless it was allowed.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Private {
    Microphone,
    Clipboard,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { enabled: Level::Yes, packages: BTreeMap::new(), microphone: BTreeSet::new(), clipboard: BTreeSet::new(), told: BTreeMap::new() }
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
    pub fn set(&mut self, package: Option<&str>, enabled: Option<Level>) {
        match (package, enabled) {
            (Some(p), Some(e)) => drop(self.packages.insert(p.into(), e)),
            (Some(p), None) => drop(self.packages.remove(p)),
            (None, e) => self.enabled = e.unwrap_or(Level::Yes),
        }
    }

    pub fn may(&self, what: Private, package: &str) -> bool {
        match what {
            Private::Microphone => self.microphone.contains(package),
            Private::Clipboard => self.clipboard.contains(package),
        }
    }

    pub fn allow(&mut self, what: Private, package: &str, on: bool) {
        let games = match what {
            Private::Microphone => &mut self.microphone,
            Private::Clipboard => &mut self.clipboard,
        };
        if on {
            games.insert(package.into());
        } else {
            games.remove(package);
        }
    }

    /// Forgets a game's own settings. False: it had none.
    pub fn forget(&mut self, package: &str) -> bool {
        let net = self.packages.remove(package).is_some();
        net | self.microphone.remove(package) | self.clipboard.remove(package) | self.told.remove(package).is_some()
    }

    /// Forgets the games' own settings.
    pub fn forget_games(&mut self) {
        *self = Settings { enabled: self.enabled, ..Settings::default() };
    }

    /// The game may do what it may do in another home, whose settings these are.
    pub fn as_in(&mut self, others: &Settings, package: &str) {
        self.set(Some(package), Some(others.level(package)));
        for what in [Private::Microphone, Private::Clipboard] {
            self.allow(what, package, others.may(what, package));
        }
    }

    pub fn level(&self, package: &str) -> Level {
        self.own(package).unwrap_or(self.enabled)
    }

    pub fn own(&self, package: &str) -> Option<Level> {
        self.packages.get(package).copied()
    }

    pub fn enabled(&self) -> Level {
        self.enabled
    }

    /// What an Android for this game needs, or one for any game.
    pub fn network(&self, package: Option<&str>) -> Network {
        let most = match package {
            Some(p) => self.level(p),
            None => self.packages.values().fold(self.enabled, |a, b| if *b > a { *b } else { a }),
        };
        match most {
            Level::No => Network::None,
            Level::Remote => Network::Remote,
            Level::Yes => Network::Internet,
        }
    }

    /// The user ids of the games that may use less than this, as (first, last). `asked`: State::asked.
    fn below(&self, level: Level, users: &[(String, u32)], asked: &[String]) -> Vec<(u32, u32)> {
        let asked_for = |p: &str| asked.iter().any(|a| a == p);
        let others = self.enabled >= level || asked_for(ALL);
        let allowed = |p: &str| asked_for(p) || self.own(p).map_or(others, |l| l >= level);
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
    let Some((state, kept)) = wanted(paths)? else { return Ok(()) };
    filter(&state, &kept)?;
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let r = lead(paths, &kept);
        let over = Instant::now() > end || crate::ending::asked() || container::running(paths).is_none();
        if r.is_ok() || over {
            return r;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether a game may use a network of the player's own in this Android, which runs.
pub fn may_reach_local(paths: &Paths, state: &State, package: &str) -> Result<bool> {
    let users = users(paths)?;
    let uid = users.iter().find(|(p, _)| p == package).map(|(_, uid)| *uid).with_context(|| format!("{package} is not installed"))?;
    let kept = Settings::load(paths)?.below(Level::Yes, &users, &state.asked);
    Ok(matches!(state.reaches(), Network::Internet | Network::Local) && !kept.iter().any(|(a, b)| (*a..=*b).contains(&uid)))
}

/// Users of Android's, as (first, last).
struct Kept {
    /// Those who may use no network
    blocked: Vec<(u32, u32)>,
    /// Those who may use only the internet
    limited: Vec<(u32, u32)>,
}

impl Kept {
    fn nobody(&self) -> bool {
        self.blocked.is_empty() && self.limited.is_empty()
    }
}

/// The running Android that has a network, and whom to keep from it. None: there is nothing to do.
fn wanted(paths: &Paths) -> Result<Option<(State, Kept)>> {
    let Some(state) = container::running(paths).filter(|s| s.reaches() != Network::None) else { return Ok(None) };
    let settings = Settings::load(paths)?;
    let users = users(paths)?;
    let mut kept = Kept { blocked: settings.below(Level::Remote, &users, &state.asked), limited: Vec::new() };
    // (an Android that reaches no more itself takes care of it for all)
    if state.reaches() != Network::Remote {
        kept.limited = settings.below(Level::Yes, &users, &state.asked);
        if kept.limited == kept.blocked {
            kept.limited.clear();
        } else if !state.marks {
            kept.blocked = std::mem::take(&mut kept.limited);
        } else {
            let downloads = users.iter().find(|(p, _)| p == DOWNLOADS).with_context(|| format!("{DOWNLOADS} isn't there"))?.1;
            kept.limited.push((downloads, downloads));
        }
    }
    Ok((!kept.nobody() || state.blocks || !settings.told.is_empty()).then_some((state, kept)))
}

/// Has the settings count in the running Android, which has started.
pub fn apply(paths: &Paths) -> Result<()> {
    let Some((state, kept)) = wanted(paths)? else { return Ok(()) };
    filter(&state, &kept)?;
    lead(paths, &kept)?;
    tell(paths, &kept.blocked)
}

fn filter(state: &State, kept: &Kept) -> Result<()> {
    let all = |v: &[(u32, u32)]| if v.is_empty() { Vec::new() } else { [&with_sandboxes(v)[..], &SERVICES].concat() };
    crate::filter::set(state.pid, &all(&kept.blocked), &all(&kept.limited)).context("keeping games from the network")
}

/// These users, and theirs in the SDK sandbox.
fn with_sandboxes(blocked: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let apps = blocked.iter().filter(|b| **b != ISOLATED);
    blocked.iter().copied().chain(apps.map(|(a, b)| (a + SANDBOX, b + SANDBOX))).collect()
}

/// Has Android's services do nothing on the network for the games that may not use it, and for the others again.
fn tell(paths: &Paths, blocked: &[(u32, u32)]) -> Result<()> {
    let mut settings = Settings::load(paths)?;
    let games = crate::packages::installed(paths)?;
    let kept = |uid: u32| blocked.iter().any(|(a, b)| (*a..=*b).contains(&uid));
    let now: BTreeMap<String, u32> = users(paths)?.into_iter().filter(|(p, uid)| kept(*uid) && games.contains(p)).collect();
    if now == settings.told {
        return Ok(());
    }
    let (new, old): (BTreeSet<u32>, BTreeSet<u32>) = (now.values().copied().collect(), settings.told.values().copied().collect());
    let policies = new.iter().map(|uid| (*uid, REJECT_ALL)).chain(old.difference(&new).map(|uid| (*uid, 0)));
    // (INetworkPolicyManager: 1 sets a user's policy, 4 says what it is)
    let script: String = policies.map(|(uid, policy)| {
        format!("service call netpolicy 1 i32 {uid} i32 {policy} >/dev/null; service call netpolicy 4 i32 {uid} | grep -q '00000000 {policy:08x} ' || exit 1; ")
    }).collect();
    Android::attach(paths)?.sh(&script).context("telling Android which games may not use the network")?;
    settings.told = now;
    settings.save(paths)
}

/// Makes the rules. While Android starts, this waits until netd has made its own, since it takes away all others before that;
/// no app runs until then.
fn lead(paths: &Paths, kept: &Kept) -> Result<()> {
    Android::attach(paths)?.sh(&script(&with_sandboxes(&kept.blocked))).context("keeping games from the network")?;
    if let Some(mut state) = State::load(paths).filter(|s| s.blocks == kept.nobody()) {
        state.blocks = !kept.nobody();
        state.save(paths)?;
    }
    Ok(())
}

/// Has Android keep the microphone and the clipboard from these games, or let them have it. (Android remembers it.)
pub fn guard<S: AsRef<str>>(android: &Android, paths: &Paths, packages: &[S]) -> Result<()> {
    if packages.is_empty() {
        return Ok(());
    }
    let settings = Settings::load(paths)?;
    let mut script = String::from(GUARD);
    for p in packages.iter().map(AsRef::as_ref) {
        crate::android::check_package_name(p)?;
        let word = |what, yes, no| if settings.may(what, p) { yes } else { no };
        script += &format!("mic {p} {}; clip {p} {}; ", word(Private::Microphone, "clear", "set"), word(Private::Clipboard, "allow", "ignore"));
    }
    android.sh(&format!("{script}cmd appops write-settings >/dev/null")).context("keeping the microphone and the clipboard from games").map(drop)
}

/// The same for all games that Android hasn't been told of: those installed by an older version.
pub fn guard_others(android: &Android, paths: &Paths) -> Result<()> {
    let done = android.sh("cmd appops query-op READ_CLIPBOARD ignore")?;
    let mut games = crate::packages::installed(paths)?;
    games.retain(|p| !done.lines().any(|l| l.trim() == p));
    guard(android, paths, &games)
}

/// The flag has Android take the permission for refused where it counts, while the game goes on believing that it has it: so
/// it doesn't ask. An app operation of the game's own ("appops set") does nothing for the microphone. It takes Android a
/// moment to act on the flag. (Games that never ask for the microphone have nothing to wait for.)
const GUARD: &str = "\
    mic() { \
      cmd package $2-permission-flags $1 android.permission.RECORD_AUDIO revoked-compat || exit 1; \
      [ $2 = set ] && dumpsys package $1 | grep -q 'android.permission.RECORD_AUDIO: granted=true' || return 0; \
      n=0; until cmd appops get $1 RECORD_AUDIO | grep -q '^Uid mode: RECORD_AUDIO: ignore'; do \
        n=$((n+1)); [ $n -gt 100 ] && echo \"$1 can still listen\" >&2 && exit 1; sleep 0.02; done; \
    }; \
    clip() { cmd appops set $1 READ_CLIPBOARD $2 && cmd appops set $1 WRITE_CLIPBOARD $2 || exit 1; }; ";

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
        assert!(s.below(Level::Remote, &users(), &[]).is_empty() && s.network(None) == Network::Internet);
        s.set(Some("b.b"), Some(Level::No));
        assert_eq!(s.below(Level::Remote, &users(), &[]), [(10021, 10021), ISOLATED]);
        assert_eq!((s.network(Some("a.a")), s.network(Some("b.b")), s.network(None)), (Network::Internet, Network::None, Network::Internet));
        // asked for on the command line
        assert!(s.below(Level::Remote, &users(), &["b.b".into()]).is_empty());
        assert_eq!(s.below(Level::Remote, &users(), &[ALL.into()]), [(10021, 10021), ISOLATED]);

        s.set(None, Some(Level::No));
        assert_eq!(s.below(Level::Remote, &users(), &[]), [APPS, ISOLATED]);
        assert_eq!(s.below(Level::Remote, &users(), &[ALL.into()]), [(10021, 10021), ISOLATED]);
        assert_eq!(s.network(None), Network::None);
        s.set(Some("b.b"), Some(Level::Yes));
        assert_eq!(s.below(Level::Remote, &users(), &[]), [(10000, 10020), (10022, 14999), ISOLATED]);
        assert_eq!((s.network(None), s.network(Some("a.a"))), (Network::Internet, Network::None));
        s.set(Some("a.a"), Some(Level::Yes));
        assert_eq!(s.below(Level::Remote, &users(), &[]), [(10000, 10019), (10022, 14999), ISOLATED]);
        s.set(Some("a.a"), None);
        assert_eq!((s.own("a.a"), s.level("a.a")), (None, Level::No));
        // two with one id
        let shared = [("a.a".to_string(), 10021), ("b.b".to_string(), 10021)];
        assert_eq!(s.below(Level::Remote, &shared, &[]), [APPS, ISOLATED]);
    }

    #[test]
    fn who_is_kept_to_the_internet() {
        let mut s = Settings::default();
        s.set(Some("b.b"), Some(Level::Remote));
        assert!(s.below(Level::Remote, &users(), &[]).is_empty());
        assert_eq!(s.below(Level::Yes, &users(), &[]), [(10021, 10021), ISOLATED]);
        assert!(s.below(Level::Yes, &users(), &["b.b".into()]).is_empty());
        assert_eq!((s.network(Some("b.b")), s.network(None)), (Network::Remote, Network::Internet));
        s.set(None, Some(Level::No));
        assert_eq!(s.network(None), Network::Remote);
        assert_eq!(s.below(Level::Yes, &users(), &[]), [APPS, ISOLATED]);
        assert_eq!(s.below(Level::Remote, &users(), &[]), [(10000, 10020), (10022, 14999), ISOLATED]);
        assert_eq!(serde_json::to_string(&s.packages).unwrap(), r#"{"b.b":"remote"}"#);
        assert!(serde_json::from_str::<Settings>(r#"{"enabled":"local"}"#).is_err());
    }

    #[test]
    fn private_things_are_asked_for() {
        let mut s = Settings::default();
        assert!(!s.may(Private::Microphone, "a.a") && !s.may(Private::Clipboard, "a.a"));
        s.allow(Private::Microphone, "a.a", true);
        assert!(s.may(Private::Microphone, "a.a") && !s.may(Private::Clipboard, "a.a") && !s.may(Private::Microphone, "b.b"));
        s.allow(Private::Clipboard, "a.a", true);
        s.allow(Private::Microphone, "a.a", false);
        assert!(!s.may(Private::Microphone, "a.a") && s.may(Private::Clipboard, "a.a"));
        assert!(s.forget("a.a") && !s.forget("a.a") && s == Settings::default());
        // (a file from before there was such a thing)
        let old: Settings = serde_json::from_str(r#"{"enabled":false,"packages":{"a.a":true}}"#).unwrap();
        assert!(!old.may(Private::Microphone, "a.a") && old.enabled() == Level::No && old.level("a.a") == Level::Yes);
    }

    #[test]
    fn sandboxes_are_the_games_too() {
        assert_eq!(with_sandboxes(&[(10021, 10021), ISOLATED]), [(10021, 10021), ISOLATED, (20021, 20021)]);
        assert_eq!(with_sandboxes(&[APPS, ISOLATED]), [APPS, ISOLATED, (20000, 24999)]);
    }

    #[test]
    fn settings_are_kept() {
        let dir = crate::sys::test_dir("access");
        let paths = Paths { root: dir.join("root"), run: dir.join("run"), system: None };
        assert_eq!(Settings::load(&paths).unwrap(), Settings::default());
        let mut s = Settings::default();
        s.set(None, Some(Level::No));
        s.set(Some("a.b"), Some(Level::Yes));
        s.set(Some("a.c"), Some(Level::Remote));
        s.allow(Private::Clipboard, "a.b", true);
        s.save(&paths).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), s);
        // (not taken for "everything is allowed")
        std::fs::write(paths.access(), "{").unwrap();
        assert!(Settings::load(&paths).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
