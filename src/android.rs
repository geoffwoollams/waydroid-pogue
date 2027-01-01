//! Talking to the running Android: commands are run inside its namespaces with Android's own
//! tools (`cmd package`, `cmd activity`), so nothing has to run inside Android for us.

use crate::container::{self, log, State};
use crate::ending::{self, Patience};
use crate::notify;
use crate::paths::{Paths, Session};
use crate::sandbox;
use crate::userns;
use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::{Read, Seek};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// An installed game.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct App {
    pub package: String,
    pub label: String,
    pub version: String,
    /// When it was installed or updated (ms since 1970).
    pub updated: u64,
    pub icon: Option<PathBuf>,
    /// The new sizes it takes while it runs: any, wide, tall or no. (Not there: never asked.)
    #[serde(default)]
    pub resize: Option<String>,
}

/// The games as they were after the last install or uninstall. Doesn't need Android running.
pub fn known_apps(paths: &Paths) -> Result<Vec<App>> {
    match std::fs::read(paths.apps()) {
        Ok(s) => serde_json::from_slice(&s).context("reading apps.json"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

/// The list of games that is being made while something else goes on (refresh_apps_meanwhile).
static LISTING: std::sync::Mutex<Option<std::thread::JoinHandle<Result<Vec<App>>>>> = std::sync::Mutex::new(None);

pub struct Android {
    pub state: State,
    exe: PathBuf,
    paths: Paths,
}

impl Android {
    pub fn attach(paths: &Paths) -> Result<Android> {
        let state = container::running(paths).context("Android is not running")?;
        Ok(Android { state, exe: std::env::current_exe()?, paths: paths.clone() })
    }

    /// The one that is known to run there.
    pub fn of(paths: &Paths, state: &State) -> Android {
        Android { state: state.clone(), exe: std::env::current_exe().unwrap_or_default(), paths: paths.clone() }
    }

    /// A command run inside Android, as Android's root.
    pub fn command<S: AsRef<std::ffi::OsStr>>(&self, argv: &[S]) -> Command {
        let mut c = Command::new(&self.exe);
        c.arg("__nsexec").arg(self.state.pid.to_string()).args(argv);
        c
    }

    pub fn sh(&self, script: &str) -> Result<String> {
        self.run(&["/system/bin/sh", "-c", script])
    }

    /// Runs a command without a shell: for anything a game or its files name.
    fn run(&self, argv: &[&str]) -> Result<String> {
        let asked = ending::times();
        self.run_unless(argv, &mut || ending::times() > asked)
    }

    /// The same, until `over` says that it isn't to be waited for any more.
    fn run_unless(&self, argv: &[&str], over: &mut dyn FnMut() -> bool) -> Result<String> {
        let out = output_unless(self.command(argv), over).with_context(|| argv.join(" "))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        if !out.status.success() {
            bail!("`{}` failed: {}{}", argv.join(" "), stdout.trim(), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(stdout)
    }

    pub fn getprop(&self, name: &str) -> Result<String> {
        Ok(self.sh(&format!("getprop {name}"))?.trim().to_string())
    }

    pub fn wait_boot(&self, timeout: Duration) -> Result<Duration> {
        let t0 = Instant::now();
        while t0.elapsed() < timeout {
            // Booted, and user 0's storage unlocked: only then can ordinary apps start.
            // (looked at from in there: entering Android each time takes longer than looking)
            let ready = self.sh(
                "for i in $(seq 25); do \
                 [ \"$(getprop sys.boot_completed)$(getprop sys.user.0.ce_available)\" = 1true ] && echo ready && exit; \
                 sleep 0.02; done",
            );
            if ready.map_or(false, |v| v.trim() == "ready") {
                return Ok(t0.elapsed());
            }
            if ending::asked() {
                bail!("asked to end");
            }
            if crate::x11::unshared(&self.paths).exists() {
                bail!("Android can't share the graphics card with X11");
            }
            if container::running(&self.paths).is_none() {
                bail!("Android stopped while starting; see {}", self.paths.log().display());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        bail!("Android did not finish starting within {} s", timeout.as_secs())
    }

    /// The first start: Android isn't to ask Google whether it is online each time it starts. Its
    /// network waits until that is in its settings, and saved.
    pub fn settle(&self) -> Result<()> {
        self.sh("cmd settings put global captive_portal_mode 0; \
                 for i in $(seq 100); do grep -q captive_portal_mode /data/system/users/0/settings_global.xml && exit 0; sleep 0.1; done; exit 1")
            .context("setting Android up")?;
        container::settle(&self.paths)
    }

    // -----------------------------------------------------------------------------------
    // Packages

    /// Installs an .apk, or the split APKs and OBB files of an .xapk / .apks / .apkm bundle.
    /// `older`: also in place of a newer version.
    pub fn install(&self, file: &Path, older: bool) -> Result<()> {
        let ext = file.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "apk" => {
                let size = std::fs::metadata(file)?.len();
                let name = file.file_name().unwrap().to_string_lossy().into_owned();
                self.install_session(vec![(name, size)], older, |_, to| pour(&mut File::open(file)?, to))
            }
            "xapk" | "apks" | "apkm" => self.install_bundle(file, older),
            _ => bail!("{} is not an APK or an APK bundle", file.display()),
        }
    }

    fn install_bundle(&self, file: &Path, older: bool) -> Result<()> {
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(File::open(file)?)).context("reading the bundle")?;
        if zip.by_name("info.json").is_err() && file.extension().map_or(false, |e| e == "apkm") {
            // Older APKMirror bundles are encrypted.
            log_check_encrypted(&mut zip)?;
        }
        let mut parts = Vec::new();
        let mut obbs = Vec::new();
        for i in 0..zip.len() {
            let e = zip.by_index(i)?;
            let name = e.name()?.into_owned();
            if name.ends_with(".apk") && !name.contains('/') {
                parts.push((i, name, e.size()));
            } else if name.starts_with("Android/obb/") && !e.is_dir() {
                if name.split('/').any(|part| part == "..") {
                    bail!("{} is not a proper bundle ({name})", file.display());
                }
                obbs.push((i, name));
            }
        }
        if parts.is_empty() {
            bail!("no APKs in {}", file.display());
        }
        // (until its other files are there too: `open` installs it again then, though it is no newer)
        let noted = self.paths.unfinished();
        if !obbs.is_empty() {
            let _ = std::fs::write(&noted, crate::apk::read(file, &self.paths.root).map(|a| a.package).unwrap_or_default());
        }
        self.install_parts(&mut zip, parts, older)?;
        // OBB files go through Android's shared storage, so they get its owners and permissions.
        for (i, name) in obbs {
            let dest = format!("/storage/emulated/0/{name}");
            let dir = dest.rsplit_once('/').map(|d| d.0).unwrap_or("/storage/emulated/0");
            let mut child = self
                .command(&["/system/bin/sh", "-c", "mkdir -p \"$1\" && cat > \"$2\"", "sh", dir, &dest])
                .stdin(Stdio::piped())
                .spawn()?;
            let to = child.stdin.take().unwrap();
            widen(&to);
            pour(&mut zip.by_index(i)?, &mut &to)?;
            drop(to);
            if !child.wait()?.success() {
                bail!("copying {name} failed");
            }
        }
        let _ = std::fs::remove_file(noted);
        Ok(())
    }

    /// Installs APKs of a ZIP, given as (number in it, name, size).
    fn install_parts(&self, zip: &mut zip::ZipArchive<impl Read + Seek>, parts: Vec<(usize, String, u64)>, older: bool) -> Result<()> {
        let numbers: Vec<usize> = parts.iter().map(|p| p.0).collect();
        self.install_session(parts.into_iter().map(|(_, name, size)| (name, size)).collect(), older, |n, to| {
            pour(&mut zip.by_index(numbers[n])?, to)
        })
    }

    /// Installs the APKs of a backup (backup.rs).
    pub fn install_backup(&self, file: &Path) -> Result<()> {
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(File::open(file)?))?;
        let mut parts = Vec::new();
        for i in 0..zip.len() {
            let e = zip.by_index(i)?;
            if let Some(name) = e.name()?.strip_prefix("apk/") {
                parts.push((i, name.to_string(), e.size()));
            }
        }
        self.install_parts(&mut zip, parts, true)
    }

    /// Installs a game's APKs, not in place of a newer version.
    pub fn install_files(&self, files: &[PathBuf]) -> Result<()> {
        let mut parts = Vec::new();
        for f in files {
            parts.push((f.file_name().context("an APK without a name")?.to_string_lossy().into_owned(), std::fs::metadata(f)?.len()));
        }
        self.install_session(parts, false, |n, to| pour(&mut File::open(&files[n])?, to))
    }

    /// Installs APKs, given as (name, size). `copy` writes one, by its number.
    fn install_session(&self, parts: Vec<(String, u64)>, older: bool, mut copy: impl FnMut(usize, &mut dyn std::io::Write) -> Result<u64>) -> Result<()> {
        let total: u64 = parts.iter().map(|p| p.1).sum();
        // -r replace, -d allow downgrade, -t test packages, -g grant all permissions
        // (there is no one to ask: no permission dialogs).
        let older = if older { "-d" } else { "" };
        let out = self.sh(&format!("cmd package install-create -r {older} -t -g -S {total}"))?;
        let session = out
            .split(['[', ']'])
            .nth(1)
            .and_then(|s| s.parse::<u64>().ok())
            .with_context(|| format!("unexpected answer: {out}"))?;
        let mut done = 0;
        let result = (|| -> Result<()> {
            for (n, (part, size)) in parts.iter().enumerate() {
                let name = format!("{n}_{}", part.replace(['/', ' ', '\''], "_"));
                let mut child = self
                    .command(&["cmd", "package", "install-write", "-S", &size.to_string(), &session.to_string(), &name, "-"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()?;
                let to = child.stdin.take().unwrap();
                widen(&to);
                let copied = copy(n, &mut Told { to: &to, done: &mut done, of: total });
                drop(to);
                // Android's own words say more than the broken pipe they come with.
                let out = child.wait_with_output()?;
                if !out.status.success() {
                    let said = [out.stdout, out.stderr].concat();
                    bail!("writing {part}: {}", String::from_utf8_lossy(&said).trim());
                }
                copied?;
            }
            let out = self.sh(&format!("cmd package install-commit {session}"))?;
            if !out.contains("Success") {
                bail!("install failed: {}", out.trim());
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = self.sh(&format!("cmd package install-abandon {session}"));
        }
        result
    }

    /// An error when it is still there as it was. What it left on the shared storage goes too, if it can.
    pub fn uninstall(&self, session: &Session, package: &str) -> Result<()> {
        check_package_name(package)?;
        let out = self.sh(&format!("cmd package uninstall {package}"))?;
        if !out.contains("Success") {
            bail!("{}", out.trim());
        }
        // (of a program of Android's own, only the updates go)
        let tidied = self.is_installed(package).and_then(|there| match there {
            true => Ok(log::info(&format!("{package} is still installed: its files stay"))),
            false => userns::run(session, &["clear-shared".as_ref(), self.paths.data().as_os_str(), package.as_ref()]),
        });
        if let Err(e) = tidied {
            log::warn(&format!("{package} was uninstalled, but files of it may be left on Android's shared storage: {e:#}"));
        }
        Ok(())
    }

    fn is_installed(&self, package: &str) -> Result<bool> {
        // (also when only its files were kept; Android itself is always there, so an answer without it is none)
        let out = self.sh("cmd package list packages -u")?;
        if !out.lines().any(|l| l.trim() == "package:android") {
            bail!("Android doesn't say what is installed: {}", out.trim());
        }
        Ok(out.lines().any(|l| l.trim().strip_prefix("package:") == Some(package)))
    }

    /// Third-party packages with their versions and launchable activity.
    pub fn list(&self) -> Result<Vec<serde_json::Value>> {
        let out = self.sh("cmd package list packages -3 --show-versioncode")?;
        let mut v = Vec::new();
        for line in out.lines() {
            let Some(rest) = line.strip_prefix("package:") else { continue };
            let (pkg, ver) = rest.split_once(" versionCode:").unwrap_or((rest, ""));
            v.push(serde_json::json!({ "package": pkg.trim(), "versionCode": ver.trim() }));
        }
        Ok(v)
    }

    /// The same as refresh_apps, begun now and not waited for: it starts a Java program in Android, which takes a quarter
    /// of a second, and a game that was just installed can be got ready for its start in that time. `listed` waits for it.
    pub fn refresh_apps_meanwhile(&self) {
        let _ = Self::listed();
        let a = Android::of(&self.paths, &self.state);
        *LISTING.lock().unwrap() = Some(std::thread::spawn(move || a.refresh_apps()));
    }

    /// Waits for the list that is being made meanwhile, if one is: what apps.json has afterwards is of now.
    pub fn listed() -> Option<Result<Vec<App>>> {
        let job = LISTING.lock().unwrap().take()?;
        Some(job.join().unwrap_or_else(|_| Err(anyhow::anyhow!("the list of games was not made"))))
    }

    /// Asks Android for the installed games with their names and icons, and keeps the answer
    /// for `apps`.
    pub fn refresh_apps(&self) -> Result<Vec<App>> {
        // PogueHome's APK holds the program (agent/src/io/pogue/home/Apps.java). Android's Java
        // stops without a word when init's variables (BOOTCLASSPATH...) are missing: zygote has them.
        // (There are two of that name for a moment whenever it starts a program.)
        const APPS: &str = "mkdir -p /data/pogue/icons && rm -f /data/pogue/icons/* && umask 022 && \
            for v in $(for p in $(pidof zygote64); do tr '\\0' '\\n' < /proc/$p/environ; done | grep -E '^(ANDROID_[A-Z0-9]+_ROOT|ANDROID_ROOT|ANDROID_DATA|[A-Z0-9]*CLASSPATH)='); do export $v; done; \
            CLASSPATH=/system/app/PogueHome/PogueHome.apk app_process / io.pogue.home.Apps /data/pogue/icons";
        let out = self.sh(APPS).context("reading the games' names")?;
        let line = out.lines().find(|l| l.starts_with('[')).with_context(|| format!("unexpected answer: {out}"))?;
        let mut apps: Vec<App> = serde_json::from_str(line)?;
        let (drawn, kept) = (self.paths.data().join("pogue/icons"), self.paths.icons());
        std::fs::create_dir_all(&kept)?;
        for a in &mut apps {
            check_package_name(&a.package)?;
            // (an answer in any case, so it isn't asked again at each start)
            a.resize.get_or_insert_with(|| "no".into());
            // Named after the package here too, whatever Android said.
            let name = format!("{}.png", a.package);
            let to = kept.join(&name);
            // For the title bar (bar_draw.rs).
            let art = format!("{}.bar", a.package);
            let _ = std::fs::copy(drawn.join(&art), kept.join(&art));
            a.icon = a.icon.take().filter(|_| std::fs::copy(drawn.join(&name), &to).is_ok()).map(|_| to);
        }
        for e in std::fs::read_dir(&kept)?.flatten() {
            let of = e.path().file_stem().map(|s| s.to_string_lossy().into_owned());
            if !apps.iter().any(|a| Some(&a.package) == of.as_ref()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        crate::sys::replace(&self.paths.apps(), &serde_json::to_vec_pretty(&apps)?)?;
        Ok(apps)
    }

    // -----------------------------------------------------------------------------------
    // Running a game

    pub fn launch_activity(&self, package: &str) -> Result<String> {
        check_package_name(package)?;
        let out = self.sh(&format!("cmd package resolve-activity --brief -c android.intent.category.LAUNCHER {package}"))?;
        let component = out.lines().map(str::trim).filter(|l| l.contains('/')).last().map(String::from);
        component.with_context(|| format!("{package} has nothing to launch (is it installed?)"))
    }

    /// What a game's start needs that can be done beside other things: which of its activities starts it (the answer),
    /// and the display's size.
    pub fn prepare(&self, package: &str) -> Result<String> {
        let component = self.launch_activity(package)?;
        self.offer_sizes(package)?;
        Ok(component)
    }

    /// Starts the app and makes sure it is in front. Returns when it was last asked to start
    /// (uptime_ms), for wait_game_end. After `prepare`, which says what to start.
    pub fn launch(&self, package: &str, component: &str) -> Result<u64> {
        // Home already behind something (the game, left running): nothing to wait for.
        let home_behind = matches!(self.home_events().last(), Some(('P', _)));
        let mut since = Self::uptime_ms();
        self.plays(package);
        for attempt in 0..4 {
            since = Self::uptime_ms();
            // The display driver opens a window only for the apps named here (Waydroid's
            // "single window" mode: the app fills one window; nothing else is ever shown).
            self.run(&["setprop", "waydroid.active_apps", package])?;
            let out = self.run(&["cmd", "activity", "start-activity", "-n", component])?;
            if out.contains("Error") {
                bail!("{}", out.trim());
            }
            if home_behind {
                return Ok(since);
            }
            // Just after Android starts, it can bring home back to the front a moment
            // later, leaving the game behind it; ask again until the game stays in front:
            // home paused after our request and has not come back within 300 ms.
            let deadline = Instant::now() + Duration::from_millis(2000);
            let mut paused_at: Option<Instant> = None;
            while Instant::now() < deadline {
                if ending::asked() {
                    return Ok(since); // wait_game_end sees to it
                }
                std::thread::sleep(Duration::from_millis(40));
                match self.home_events().iter().rev().find(|(_, t)| *t >= since) {
                    Some(('P', _)) => {
                        let at = *paused_at.get_or_insert_with(Instant::now);
                        if at.elapsed() >= Duration::from_millis(300) {
                            return Ok(since);
                        }
                    }
                    Some(_) => break, // home came back: ask again
                    None => {}
                }
            }
            if attempt < 3 {
                container::log::info("the game is not in front yet; asking again");
            }
        }
        Ok(since)
    }

    /// Tells the display driver whether Android's display may take the window's size with this game, and takes back
    /// the one the last game had, which Android keeps.
    fn offer_sizes(&self, package: &str) -> Result<()> {
        let of = |apps: &[App]| apps.iter().find(|a| a.package == package).and_then(|a| a.resize.clone());
        // (one that did not work is made again below)
        let _ = Self::listed();
        let mut can = known_apps(&self.paths).ok().and_then(|a| of(&a));
        let written = |p: PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        if can.is_none() || written(self.paths.apps()) < written(self.paths.rootfs().join("system.stamp")) {
            // Never asked, or of an earlier Android, which may not have known.
            can = self.refresh_apps().ok().and_then(|a| of(&a));
        }
        let can = can.filter(|c| matches!(c.as_str(), "any" | "wide" | "tall")).unwrap_or("no".into());
        self.sh(&format!(
            "cmd window size | grep -q Override && cmd window size reset; \
             setprop waydroid.app_resize '{can} {}'",
            Self::uptime_ms()
        ))?;
        Ok(())
    }

    /// Closes the game's window (when Android keeps running).
    pub fn hide(&self) -> Result<()> {
        self.sh("setprop waydroid.active_apps none").map(|_| ())
    }

    /// Leaves the game as a phone's home button does, which lets it save. Not waited for after `end`, nor when
    /// Android is stuck.
    pub fn go_home_until(&self, end: Instant) -> Result<()> {
        let mut patience = Patience::new(self.pids("system_server"), end);
        let script = "setprop waydroid.active_apps none; cmd activity start -a android.intent.action.MAIN -c android.intent.category.HOME";
        self.run_unless(&["/system/bin/sh", "-c", script], &mut || patience.over()).map(|_| ())
    }

    /// Whether one of these processes (by Android's numbers) has written down since then that an activity of its is stopped.
    pub fn stopped_since(&self, since: u64, pids: &[i32], patience: &mut Patience) -> bool {
        let log = self.run_unless(&["logcat", "-d", "-b", "events", "-v", "monotonic", "-s", "wm_on_stop_called"], &mut || patience.over());
        stopped(&log.unwrap_or_default(), since, pids)
    }

    /// Notes which game is being played, for `stop`.
    pub fn plays(&self, package: &str) {
        let _ = std::fs::write(self.paths.playing(), package);
    }

    /// The game being played, if there is one.
    pub fn playing(&self) -> Option<String> {
        let package = std::fs::read_to_string(self.paths.playing()).ok()?;
        (check_package_name(&package).is_ok() && !self.game_pids(&package).is_empty()).then_some(package)
    }

    pub fn force_stop(&self, package: &str) -> Result<()> {
        check_package_name(package)?;
        self.sh(&format!("cmd activity force-stop {package}")).map(|_| ())
    }

    /// Now, on Android's uptime clock (the host's CLOCK_MONOTONIC), in ms.
    pub fn uptime_ms() -> u64 {
        let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000
    }

    /// PogueHome's notes: ('P', t) when it went behind something, ('R', t) when it came back.
    fn home_events(&self) -> Vec<(char, u64)> {
        // (any app can write to it, so there is a limit)
        let mut text = Vec::new();
        let _ = File::open(home_file(&self.paths)).and_then(|f| f.take(1 << 20).read_to_end(&mut text));
        String::from_utf8_lossy(&text)
            .lines()
            .filter_map(|l| {
                let (k, t) = l.split_once(' ')?;
                Some((k.chars().next()?, t.trim().parse().ok()?))
            })
            .collect()
    }

    /// Waits until the game is over: its processes are gone, or the (blank) home screen came
    /// back to the front after the game had taken it, which is what Android does when the
    /// game's last activity ends. `since` is when the launch was asked for (uptime_ms).
    pub fn wait_game_end(&self, package: &str, since: u64) -> Result<()> {
        let mut seen = false;
        let t0 = Instant::now();
        // What tells of all that is looked at below: without it, or before the game is there, that is
        // looked at every 200 ms.
        let _ = std::fs::remove_file(self.paths.closing());
        let files = notify::Files::new()
            .filter(|f| f.watch(&home_file(&self.paths), libc::IN_MODIFY) && f.watch(&self.paths.run, libc::IN_CREATE | libc::IN_MOVED_TO));
        let android = notify::process(self.state.pid);
        let mut game = Vec::new();
        loop {
            match (&files, &android) {
                (Some(files), Some(android)) if !game.is_empty() => {
                    let on: Vec<_> = [files.as_raw_fd(), android.as_raw_fd()].into_iter().chain(ending::news()).chain(game.iter().map(|(_, end): &(i32, OwnedFd)| end.as_raw_fd())).collect();
                    notify::wait(&on, Duration::from_secs(5));
                    // (not more often than this, whatever is written)
                    std::thread::sleep(Duration::from_millis(20));
                    files.changed();
                }
                _ => std::thread::sleep(Duration::from_millis(200)),
            }
            if crate::x11::unshared(&self.paths).exists() {
                bail!("the game can't share the graphics card with X11");
            }
            if container::running(&self.paths).is_none() {
                container::log::info("Android stopped");
                return Ok(());
            }
            if ending::asked() {
                container::log::info(&format!("closing {package}"));
                if let Err(e) = ending::goodbye(self, package) {
                    container::log::warn(&format!("{e:#}"));
                }
                return Ok(());
            }
            // The title bar's process has sent the game away, and that may have come to nothing.
            if let Ok(at) = std::fs::read_to_string(self.paths.closing()) {
                container::log::info(&format!("closing {package}"));
                ending::has_left(self, package, at.parse().unwrap_or(since));
                return Ok(());
            }
            // One that is still there is enough: all the computer's processes are only gone through
            // when there is none.
            let known = !game.is_empty();
            game.retain(|(pid, _)| self.is_game(*pid, package));
            let mut alive = !game.is_empty();
            if !alive {
                if known {
                    // It may be starting itself anew.
                    std::thread::sleep(Duration::from_millis(200));
                }
                let pids = self.game_pids(package);
                alive = !pids.is_empty();
                game = pids.into_iter().filter_map(|pid| Some((pid, notify::process(pid)?))).collect();
            }
            seen |= alive;
            if seen && !alive {
                container::log::info(&format!("{package} is no longer running"));
                return match self.crash(package) {
                    Some(why) => Err(anyhow::anyhow!(why)),
                    None => Ok(()),
                };
            }
            if !seen && t0.elapsed() > Duration::from_secs(30) {
                bail!("{package} did not start");
            }
            if seen {
                let ev = self.home_events();
                // Home went behind the game after the launch, then came back at least
                // half a second later (Android settles home twice as it finishes starting).
                if let Some(&(_, paused)) = ev.iter().find(|(k, t)| *k == 'P' && *t >= since) {
                    if let Some(&(_, back)) = ev.iter().rev().find(|(k, t)| *k == 'R' && *t > paused + 500) {
                        container::log::info(&format!("{package} closed (home screen in front)"));
                        ending::has_left(self, package, back);
                        return Ok(());
                    }
                }
            }
        }
    }

    /// What to tell the player if the game ended by crashing.
    fn crash(&self, package: &str) -> Option<String> {
        // (a native crash is written down a moment after the process is gone)
        for _ in 0..5 {
            let log = self.sh("logcat -d -b crash").unwrap_or_default();
            if crashed(&log, package) {
                self.tell_crash(&log, package);
                // Many games' ads need WebView, and not all of them check that it is there.
                let no_webview = !self.sh("logcat -d | grep -m1 MissingWebViewPackageException").unwrap_or_default().is_empty();
                return Some(if no_webview { "the game crashed: it needs WebView" } else { "the game crashed" }.into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }

    /// For whoever looks into a crash: what Android wrote down about it, and the last of its log, on stderr (where
    /// Pogue keeps the run's log). Android has to be still running. One that doesn't answer is not waited for long.
    fn tell_crash(&self, crashes: &str, package: &str) {
        let end = Instant::now() + Duration::from_secs(5);
        let fetch = |argv: &[&str]| self.run_unless(argv, &mut || Instant::now() > end).unwrap_or_default();
        let (entry, pid) = crash_entry(crashes, package);
        let mut out = from_logcat(&format!("--- the crash of {package} ---"));
        entry.iter().take(CRASH_LINES).for_each(|l| out += &from_logcat(l));
        let mut log = pid.map(|pid| fetch(&["logcat", "-d", &format!("--pid={pid}")])).unwrap_or_default();
        let mut whose = "the game's process";
        if !log.lines().any(|l| !l.starts_with("---------")) {
            log = fetch(&["logcat", "-d", "-t", &LOG_LINES.to_string()]);
            whose = "all of Android";
        }
        out += &from_logcat(&format!("--- the end of the log, of {whose} ---"));
        let lines: Vec<_> = log.lines().collect();
        lines[lines.len().saturating_sub(LOG_LINES)..].iter().for_each(|l| out += &from_logcat(l));
        let _ = std::io::Write::write_all(&mut std::io::stderr(), out.as_bytes());
    }

    /// Host PIDs of the package's processes inside this Android.
    pub fn game_pids(&self, package: &str) -> Vec<i32> {
        let Ok(dir) = std::fs::read_dir("/proc") else { return vec![] };
        dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok()).filter(|pid| self.is_game(*pid, package)).collect()
    }

    /// The same for any process, by its name.
    fn pids(&self, name: &str) -> Vec<i32> {
        self.game_pids(name)
    }

    /// Whether a process is one of the package's in this Android.
    fn is_game(&self, pid: i32, package: &str) -> bool {
        let Ok(cmd) = std::fs::read(format!("/proc/{pid}/cmdline")) else { return false };
        let name = cmd.split(|&b| b == 0).next().unwrap_or(&[]);
        let ns = |pid: i32| std::fs::read_link(format!("/proc/{pid}/ns/pid")).ok();
        name.strip_prefix(package.as_bytes()).is_some_and(|rest| rest.is_empty() || rest[0] == b':')
            && ns(pid).is_some_and(|n| Some(n) == ns(self.state.pid))
    }
}

/// A command's output. It is ended, and an error, when `over` says so before it is done.
fn output_unless(mut c: Command, over: &mut dyn FnMut() -> bool) -> Result<std::process::Output> {
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let ends = [out.as_raw_fd(), err.as_raw_fd()];
    for fd in ends {
        unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
    }
    let mut said = [Vec::new(), Vec::new()];
    let mut open = [true, true];
    let mut status = None;
    while open.contains(&true) || status.is_none() {
        if over() {
            let _ = child.kill();
            let _ = child.wait();
            bail!("no answer");
        }
        let on: Vec<_> = (0..2).filter(|i| open[*i]).map(|i| ends[i]).collect();
        if on.is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        } else {
            notify::wait(&on, Duration::from_millis(50));
        }
        let from: [&mut dyn Read; 2] = [&mut out, &mut err];
        for (i, from) in from.into_iter().enumerate().filter(|(i, _)| open[*i]).collect::<Vec<_>>() {
            // (what is there is kept, also when there is no more yet)
            open[i] = from.read_to_end(&mut said[i]).is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock);
        }
        status = child.try_wait()?;
    }
    let [stdout, stderr] = said;
    Ok(std::process::Output { status: status.unwrap(), stdout, stderr })
}

/// Whether the log has an activity's end in one of these processes, not before `since` (uptime_ms).
fn stopped(log: &str, since: u64, pids: &[i32]) -> bool {
    log.lines().filter(|l| l.contains("wm_on_stop_called")).any(|l| {
        let mut words = l.split_whitespace();
        let time = words.next().and_then(|t| t.parse::<f64>().ok());
        let pid = words.next().and_then(|p| p.parse::<i32>().ok());
        time.is_some_and(|t| t * 1000.0 + 1.0 >= since as f64) && pid.is_some_and(|p| pids.contains(&p))
    })
}

/// Where PogueHome's notes are.
fn home_file(paths: &Paths) -> PathBuf {
    paths.data().join("pogue/home")
}

/// How much of a game is copied into Android at a time: games are large, and each piece wakes both sides.
const PIECE: usize = 1 << 20;

/// Has a pipe hold a whole piece, where Linux allows that much.
fn widen(pipe: &impl AsRawFd) {
    unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETPIPE_SZ, PIECE as libc::c_int) };
}

/// Has the window tell how much has gone through.
struct Told<'a, W> {
    to: W,
    done: &'a mut u64,
    of: u64,
}

impl<W: std::io::Write> std::io::Write for Told<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let n = self.to.write(bytes)?;
        *self.done += n as u64;
        crate::window::part(*self.done, self.of);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.to.flush()
    }
}

/// Copies everything, in whole pieces.
fn pour(from: &mut dyn Read, to: &mut dyn std::io::Write) -> Result<u64> {
    let mut piece = Vec::with_capacity(PIECE);
    let mut total = 0;
    loop {
        piece.clear();
        if from.take(PIECE as u64).read_to_end(&mut piece)? == 0 {
            return Ok(total);
        }
        to.write_all(&piece)?;
        total += piece.len() as u64;
    }
}

fn log_check_encrypted<R: Read + Seek>(zip: &mut zip::ZipArchive<R>) -> Result<()> {
    if zip.file_names().flatten().any(|n| n.ends_with(".apk")) {
        return Ok(());
    }
    bail!("this .apkm bundle is encrypted; export it as an .apks or .xapk instead")
}

/// Whether Android's crash log has a crash of the game itself (not of a helper process of its).
fn crashed(log: &str, package: &str) -> bool {
    log.lines().any(|l| names_crash(l, package))
}

fn names_crash(line: &str, package: &str) -> bool {
    line.split_once(" Process: ").is_some_and(|(_, p)| p.split(',').next() == Some(package))
        || line.split_once("Cmdline: ").is_some_and(|(_, c)| c.trim() == package)
}

/// How much of a crash, and of the log before it, goes into the run's log.
const CRASH_LINES: usize = 400;
const LOG_LINES: usize = 300;

/// The lines of the game's last crash in Android's crash log, and the number its process had there.
fn crash_entry<'a>(log: &'a str, package: &str) -> (Vec<&'a str>, Option<u32>) {
    // (date, time, process, thread, ...)
    let by = |l: &str| l.split_whitespace().nth(2)?.parse::<u32>().ok();
    let number = |l: &str, after: &str| l.split_once(after)?.1.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u32>().ok();
    let lines: Vec<&str> = log.lines().collect();
    let Some(at) = lines.iter().rposition(|l| names_crash(l, package)) else { return (vec![], None) };
    let writer = by(lines[at]);
    // A Java crash is written by the game itself, and says its number; a native one is written by another
    // process, which says the game's right after it names the game.
    let game = number(lines[at], ", PID: ")
        .or_else(|| lines[at..].iter().filter(|l| by(l) == writer).find_map(|l| number(l, " pid: ")))
        .or(writer);
    let entry = lines.into_iter().filter(|l| by(l).is_some_and(|p| Some(p) == writer || Some(p) == game)).collect();
    (entry, game)
}

/// A line of Android's, marked so that it can't be taken for one of ours.
fn from_logcat(line: &str) -> String {
    let line: String = line.chars().take(1000).map(|c| if c.is_control() && c != '\t' { ' ' } else { c }).collect();
    format!("logcat: {line}\n")
}

pub fn check_package_name(p: &str) -> Result<()> {
    if p.is_empty() || !p.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') {
        bail!("not a package name: {p}");
    }
    Ok(())
}

/// `waydroid-pogue __nsexec PID ARGV...`: enter Android's namespaces and cgroup,
/// then run ARGV there with Android's environment and limits.
pub fn nsexec_main(pid: i32, argv: &[String]) -> Result<i32> {
    use std::os::fd::AsRawFd;
    if argv.is_empty() {
        bail!("nothing to run");
    }
    let env: Vec<(String, String)> = std::fs::read(format!("/proc/{pid}/environ"))
        .unwrap_or_default()
        .split(|&b| b == 0)
        .filter_map(|kv| {
            let s = String::from_utf8_lossy(kv);
            let (k, v) = s.split_once('=')?;
            Some((k.to_string(), v.to_string()))
        })
        .collect();
    if let Some(cgroup) = container::cgroup_of(pid) {
        let _ = std::fs::write(cgroup.join("cgroup.procs"), std::process::id().to_string());
    }
    let mut fds = Vec::new();
    // The user namespace first: it is what allows entering the others.
    for ns in ["user", "cgroup", "ipc", "uts", "net", "pid", "mnt"] {
        fds.push((ns, File::open(format!("/proc/{pid}/ns/{ns}")).with_context(|| format!("opening {ns} namespace"))?));
    }
    for (ns, f) in &fds {
        crate::sys::check(unsafe { libc::setns(f.as_raw_fd(), 0) }, &format!("entering {ns} namespace"))?;
    }
    crate::userns::become_root()?;
    // The group that may use the graphics card, as Android's apps have it: for pictures of a game (menu.rs).
    crate::sys::check(unsafe { libc::setgroups(1, &crate::setup::EVERYBODY) }, "joining Android's group for everybody")?;
    sandbox::apply(false)?;
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).env_clear().envs(env);
    if !cmd.get_envs().any(|(k, _)| k == "PATH") {
        cmd.env("PATH", "/product/bin:/apex/com.android.runtime/bin:/apex/com.android.art/bin:/system_ext/bin:/system/bin:/system/xbin:/odm/bin:/vendor/bin:/vendor/xbin");
    }
    let status = cmd.status().with_context(|| format!("running {}", argv[0]))?;
    Ok(status.code().unwrap_or(128 + std::os::unix::process::ExitStatusExt::signal(&status).unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This test program, with some of its children as games.
    fn pretend(dir: &Path) -> Android {
        let me = std::process::id() as i32;
        let state = State { pid: me, start_time: crate::sys::start_time(me).unwrap(), network: false, local: false, remote: false, marks: false, asked: vec![], blocks: false, cgroup: "/nonexistent".into(), home: PathBuf::new(), program: PathBuf::new() };
        let paths = Paths { root: dir.to_path_buf(), run: dir.join("run"), system: None };
        std::fs::create_dir_all(&paths.run).unwrap();
        std::fs::create_dir_all(paths.data().join("pogue")).unwrap();
        std::fs::write(home_file(&paths), "").unwrap();
        std::fs::write(paths.state(), serde_json::to_vec(&state).unwrap()).unwrap();
        // (Android's commands do nothing here)
        Android { state, exe: "/bin/true".into(), paths }
    }

    fn game(name: &str) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        Command::new("sleep").arg0(name).arg("60").spawn().unwrap()
    }

    #[test]
    fn a_games_processes_are_its_own() {
        let dir = crate::sys::test_dir("pids");
        let a = pretend(&dir);
        // (its own: other tests have games too)
        let name = format!("org.b.p{}.game", std::process::id());
        let mut all = ["", ":ads", "2"].map(|end| game(&format!("{name}{end}")));
        // (a child has its name a moment after it is made)
        std::thread::sleep(Duration::from_millis(100));
        let mut pids = a.game_pids(&name);
        pids.sort();
        let mut own = [all[0].id() as i32, all[1].id() as i32];
        own.sort();
        assert_eq!(pids, own);
        assert!(!a.is_game(all[2].id() as i32, &name) && !a.is_game(all[0].id() as i32, name.trim_end_matches('e')));
        for c in &mut all {
            c.kill().unwrap();
            c.wait().unwrap();
        }
        assert!(a.game_pids(&name).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_game_ends_with_its_last_process_or_when_home_comes_back() {
        let dir = crate::sys::test_dir("end");
        let a = pretend(&dir);
        // (its own: other tests have games too)
        let name = format!("org.c.p{}.game", std::process::id());
        std::thread::scope(|s| {
            let mut both = [game(&name), game(&format!("{name}:service"))];
            let waiting = s.spawn(|| a.wait_game_end(&name, 1000));
            std::thread::sleep(Duration::from_millis(500));
            both[0].kill().unwrap();
            both[0].wait().unwrap();
            std::thread::sleep(Duration::from_millis(500));
            assert!(!waiting.is_finished());
            both[1].kill().unwrap();
            both[1].wait().unwrap();
            waiting.join().unwrap().unwrap();
        });
        // One that starts itself anew has not ended.
        std::thread::scope(|s| {
            let mut one = game(&name);
            let waiting = s.spawn(|| a.wait_game_end(&name, 1000));
            std::thread::sleep(Duration::from_millis(500));
            one.kill().unwrap();
            one.wait().unwrap();
            let mut again = game(&name);
            std::thread::sleep(Duration::from_millis(500));
            assert!(!waiting.is_finished());
            again.kill().unwrap();
            again.wait().unwrap();
            waiting.join().unwrap().unwrap();
        });
        std::thread::scope(|s| {
            let mut one = game(&name);
            let waiting = s.spawn(|| a.wait_game_end(&name, 1000));
            let note = |text: &str| {
                use std::io::Write;
                File::options().append(true).open(home_file(&a.paths)).unwrap().write_all(text.as_bytes()).unwrap();
                std::thread::sleep(Duration::from_millis(400));
            };
            note("R 900\nP 1100\nR 1200\n");
            assert!(!waiting.is_finished());
            note("R 9000\n");
            // (it is still there: given time to save, but not waited for)
            waiting.join().unwrap().unwrap();
            assert!(one.try_wait().unwrap().is_none());
            one.kill().unwrap();
            one.wait().unwrap();
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn commands_are_not_waited_for_for_ever() {
        let sh = |script: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", script]);
            c
        };
        let out = output_unless(sh("echo one; echo two >&2; sleep 0.2; echo three; exit 3"), &mut || false).unwrap();
        assert_eq!((&out.stdout[..], &out.stderr[..], out.status.code()), (&b"one\nthree\n"[..], &b"two\n"[..], Some(3)));
        // (more than a pipe holds)
        assert_eq!(output_unless(sh("head -c 300000 /dev/zero"), &mut || false).unwrap().stdout.len(), 300000);
        // (its output closed, but not done)
        assert_eq!(output_unless(sh("exec >&- 2>&-; sleep 0.2; exit 4"), &mut || false).unwrap().status.code(), Some(4));
        let t = Instant::now();
        assert!(output_unless(sh("sleep 60"), &mut || t.elapsed() > Duration::from_millis(300)).is_err());
        assert!(t.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_stopped_activity_is_the_games_own() {
        let log = "  1000.500   700   700 I wm_on_stop_called: [1,org.a.Main,STOP_ACTIVITY_ITEM]\n";
        assert!(stopped(log, 1_000_500, &[700]) && stopped(log, 900_000, &[5, 700]));
        assert!(!stopped(log, 1_001_000, &[700]) && !stopped(log, 1_000_000, &[70]) && !stopped("", 0, &[700]));
    }

    #[test]
    fn a_copy_is_whole() {
        let from: Vec<u8> = (0..PIECE * 2 + 5).map(|i| (i * 7 % 251) as u8).collect();
        let mut to = Vec::new();
        assert_eq!(pour(&mut &from[..], &mut to).unwrap(), from.len() as u64);
        assert!(from == to);
    }

    #[test]
    fn only_the_games_own_crash_counts() {
        let java = "12-22 08:54:42.935   756  1960 E AndroidRuntime: Process: org.a.game, PID: 756\n";
        let native = "12-22 08:54:53.314   719   890 F DEBUG   : Cmdline: org.a.game\n";
        assert!(crashed(java, "org.a.game") && crashed(native, "org.a.game"));
        assert!(!crashed(java, "org.a") && !crashed(native, "org.a.game2") && !crashed("", "org.a.game"));
        assert!(!crashed(&java.replace("game,", "game:ads,"), "org.a.game"));
    }

    #[test]
    fn a_crash_is_told_with_its_own_lines() {
        let java = "--------- beginning of crash\n\
            12-22 08:00:00.000   500   501 E AndroidRuntime: Process: org.a.other, PID: 500\n\
            12-22 08:54:42.935   756  1960 E AndroidRuntime: FATAL EXCEPTION: main\n\
            12-22 08:54:42.935   756  1960 E AndroidRuntime: Process: org.a.game, PID: 756\n\
            12-22 08:54:42.936   756  1960 E AndroidRuntime: \tat org.a.Main.run(Main.java:1)\n";
        let (lines, pid) = crash_entry(java, "org.a.game");
        assert_eq!((lines.len(), pid), (3, Some(756)));
        let native = "12-22 08:54:53.300   640   700 F libc    : Fatal signal 11 (SIGSEGV) in tid 700\n\
            12-22 08:54:53.314   719   890 F DEBUG   : Cmdline: org.a.game\n\
            12-22 08:54:53.314   719   890 F DEBUG   : pid: 640, tid: 700, name: main  >>> org.a.game <<<\n\
            12-22 08:54:53.315   719   890 F DEBUG   :       #00 pc 0001 libgame.so\n\
            12-22 08:54:54.000   800   800 F libc    : another's\n";
        let (lines, pid) = crash_entry(native, "org.a.game");
        assert_eq!((lines.len(), pid), (4, Some(640)));
        assert_eq!(crash_entry(native, "org.a"), (vec![], None));
    }

    #[test]
    fn a_line_of_androids_is_marked_and_cut() {
        assert_eq!(from_logcat("waydroid-pogue: the game crashed\r"), "logcat: waydroid-pogue: the game crashed \n");
        assert_eq!(from_logcat("a\tb\u{1b}[0m"), "logcat: a\tb [0m\n");
        assert_eq!(from_logcat(&"x".repeat(5000)).len(), "logcat: \n".len() + 1000);
    }
}
