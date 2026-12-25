//! Talking to the running Android: commands are run inside its namespaces with Android's own
//! tools (`cmd package`, `cmd activity`), so nothing has to run inside Android for us.

use crate::container::{self, State};
use crate::paths::Paths;
use crate::sandbox;
use anyhow::{bail, Context, Result};
use std::fs::File;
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
}

/// The games as they were after the last install or uninstall. Doesn't need Android running.
pub fn known_apps(paths: &Paths) -> Result<Vec<App>> {
    match std::fs::read(paths.apps()) {
        Ok(s) => serde_json::from_slice(&s).context("reading apps.json"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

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
        let out = self.command(argv).stdin(Stdio::null()).output()?;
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
            let ready = self.sh("echo $(getprop sys.boot_completed)$(getprop sys.user.0.ce_available)");
            if ready.map_or(false, |v| v.trim() == "1true") {
                return Ok(t0.elapsed());
            }
            if crate::x11::unshared(&self.paths).exists() {
                bail!("Android can't share the graphics card with X11");
            }
            if container::running(&self.paths).is_none() {
                bail!("Android stopped while starting; see {}", self.paths.log().display());
            }
            std::thread::sleep(Duration::from_millis(100));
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
    pub fn install(&self, file: &Path) -> Result<()> {
        let ext = file.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "apk" => {
                let size = std::fs::metadata(file)?.len();
                let name = file.file_name().unwrap().to_string_lossy().into_owned();
                self.install_session(vec![(name, size)], |_, to| Ok(std::io::copy(&mut File::open(file)?, to)?))
            }
            "xapk" | "apks" | "apkm" => self.install_bundle(file),
            _ => bail!("{} is not an APK or an APK bundle", file.display()),
        }
    }

    fn install_bundle(&self, file: &Path) -> Result<()> {
        let mut zip = zip::ZipArchive::new(File::open(file)?).context("reading the bundle")?;
        if zip.by_name("info.json").is_err() && file.extension().map_or(false, |e| e == "apkm") {
            // Older APKMirror bundles are encrypted.
            log_check_encrypted(&mut zip)?;
        }
        let mut parts = Vec::new();
        let mut obbs = Vec::new();
        for i in 0..zip.len() {
            let e = zip.by_index(i)?;
            let name = e.name().to_string();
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
        self.install_parts(&mut zip, parts)?;
        // OBB files go through Android's shared storage, so they get its owners and permissions.
        for (i, name) in obbs {
            let dest = format!("/storage/emulated/0/{name}");
            let dir = dest.rsplit_once('/').map(|d| d.0).unwrap_or("/storage/emulated/0");
            let mut child = self
                .command(&["/system/bin/sh", "-c", "mkdir -p \"$1\" && cat > \"$2\"", "sh", dir, &dest])
                .stdin(Stdio::piped())
                .spawn()?;
            std::io::copy(&mut zip.by_index(i)?, child.stdin.as_mut().unwrap())?;
            drop(child.stdin.take());
            if !child.wait()?.success() {
                bail!("copying {name} failed");
            }
        }
        Ok(())
    }

    /// Installs APKs of a ZIP, given as (number in it, name, size).
    fn install_parts(&self, zip: &mut zip::ZipArchive<File>, parts: Vec<(usize, String, u64)>) -> Result<()> {
        let numbers: Vec<usize> = parts.iter().map(|p| p.0).collect();
        self.install_session(parts.into_iter().map(|(_, name, size)| (name, size)).collect(), |n, to| {
            Ok(std::io::copy(&mut zip.by_index(numbers[n])?, to)?)
        })
    }

    /// Installs the APKs of a backup (backup.rs).
    pub fn install_backup(&self, file: &Path) -> Result<()> {
        let mut zip = zip::ZipArchive::new(File::open(file)?)?;
        let mut parts = Vec::new();
        for i in 0..zip.len() {
            let e = zip.by_index(i)?;
            if let Some(name) = e.name().strip_prefix("apk/") {
                parts.push((i, name.to_string(), e.size()));
            }
        }
        self.install_parts(&mut zip, parts)
    }

    /// Installs APKs, given as (name, size). `copy` writes one, by its number.
    fn install_session(&self, parts: Vec<(String, u64)>, mut copy: impl FnMut(usize, &mut dyn std::io::Write) -> Result<u64>) -> Result<()> {
        let total: u64 = parts.iter().map(|p| p.1).sum();
        // -r replace, -d allow downgrade, -t test packages, -g grant all permissions
        // (there is no one to ask: no permission dialogs).
        let out = self.sh(&format!("cmd package install-create -r -d -t -g -S {total}"))?;
        let session = out
            .split(['[', ']'])
            .nth(1)
            .and_then(|s| s.parse::<u64>().ok())
            .with_context(|| format!("unexpected answer: {out}"))?;
        let result = (|| -> Result<()> {
            for (n, (part, size)) in parts.iter().enumerate() {
                let name = format!("{n}_{}", part.replace(['/', ' ', '\''], "_"));
                let mut child = self
                    .command(&["cmd", "package", "install-write", "-S", &size.to_string(), &session.to_string(), &name, "-"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()?;
                let copied = copy(n, child.stdin.as_mut().unwrap());
                drop(child.stdin.take());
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

    pub fn uninstall(&self, package: &str) -> Result<()> {
        check_package_name(package)?;
        let out = self.sh(&format!("cmd package uninstall {package}"))?;
        if !out.contains("Success") {
            bail!("{}", out.trim());
        }
        Ok(())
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

    /// Asks Android for the installed games with their names and icons, and keeps the answer
    /// for `apps`.
    pub fn refresh_apps(&self) -> Result<Vec<App>> {
        // PogueHome's APK holds the program (agent/src/io/pogue/home/Apps.java). Android's Java
        // stops without a word when init's variables (BOOTCLASSPATH...) are missing: zygote has them.
        const APPS: &str = "mkdir -p /data/pogue/icons && rm -f /data/pogue/icons/* && umask 022 && \
            for v in $(tr '\\0' '\\n' < /proc/$(pidof zygote64)/environ | grep -E '^(ANDROID_[A-Z0-9]+_ROOT|ANDROID_ROOT|ANDROID_DATA|[A-Z0-9]*CLASSPATH)='); do export $v; done; \
            CLASSPATH=/system/app/PogueHome/PogueHome.apk app_process / io.pogue.home.Apps /data/pogue/icons";
        let out = self.sh(APPS).context("reading the games' names")?;
        let line = out.lines().find(|l| l.starts_with('[')).with_context(|| format!("unexpected answer: {out}"))?;
        let mut apps: Vec<App> = serde_json::from_str(line)?;
        let (drawn, kept) = (self.paths.data().join("pogue/icons"), self.paths.icons());
        std::fs::create_dir_all(&kept)?;
        for a in &mut apps {
            check_package_name(&a.package)?;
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
        let new = self.paths.apps().with_extension("new");
        std::fs::write(&new, serde_json::to_vec_pretty(&apps)?)?;
        std::fs::rename(&new, self.paths.apps())?;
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

    /// Starts the app and makes sure it is in front. Returns when it was last asked to start
    /// (uptime_ms), for wait_game_end.
    pub fn launch(&self, package: &str) -> Result<u64> {
        let component = self.launch_activity(package)?;
        // Home already behind something (the game, left running): nothing to wait for.
        let home_behind = matches!(self.home_events().last(), Some(('P', _)));
        let mut since = Self::uptime_ms();
        for attempt in 0..4 {
            since = Self::uptime_ms();
            // The display driver opens a window only for the apps named here (Waydroid's
            // "single window" mode: the app fills one window; nothing else is ever shown).
            self.run(&["setprop", "waydroid.active_apps", package])?;
            let out = self.run(&["cmd", "activity", "start-activity", "-n", &component])?;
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

    /// Closes the game's window (when Android keeps running).
    pub fn hide(&self) -> Result<()> {
        self.sh("setprop waydroid.active_apps none").map(|_| ())
    }

    /// Leaves the game as a phone's home button does, which lets it save.
    pub fn go_home(&self) -> Result<()> {
        self.hide()?;
        self.sh("cmd activity start -a android.intent.action.MAIN -c android.intent.category.HOME").map(|_| ())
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
        std::fs::read_to_string(self.paths.data().join("pogue/home"))
            .unwrap_or_default()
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
        loop {
            std::thread::sleep(Duration::from_millis(200));
            if crate::x11::unshared(&self.paths).exists() {
                bail!("the game can't share the graphics card with X11");
            }
            if container::running(&self.paths).is_none() {
                container::log::info("Android stopped");
                return Ok(());
            }
            let alive = !self.game_pids(package).is_empty();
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
                    if ev.iter().any(|(k, t)| *k == 'R' && *t > paused + 500) {
                        container::log::info(&format!("{package} closed (home screen in front)"));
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
            if crashed(&self.sh("logcat -d -b crash").unwrap_or_default(), package) {
                // Many games' ads need WebView, and not all of them check that it is there.
                let no_webview = !self.sh("logcat -d | grep -m1 MissingWebViewPackageException").unwrap_or_default().is_empty();
                return Some(if no_webview { "the game crashed: it needs WebView" } else { "the game crashed" }.into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }

    /// Host PIDs of the package's processes inside this Android.
    pub fn game_pids(&self, package: &str) -> Vec<i32> {
        let Ok(ns) = std::fs::read_link(format!("/proc/{}/ns/pid", self.state.pid)) else { return vec![] };
        let mut pids = Vec::new();
        let Ok(dir) = std::fs::read_dir("/proc") else { return pids };
        for e in dir.filter_map(|e| e.ok()) {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else { continue };
            let Ok(cmd) = std::fs::read(format!("/proc/{pid}/cmdline")) else { continue };
            let name = cmd.split(|&b| b == 0).next().unwrap_or(&[]);
            let name = String::from_utf8_lossy(name);
            if (name == package || name.starts_with(&format!("{package}:")))
                && std::fs::read_link(format!("/proc/{pid}/ns/pid")).ok().as_ref() == Some(&ns)
            {
                pids.push(pid);
            }
        }
        pids
    }
}

fn log_check_encrypted(zip: &mut zip::ZipArchive<File>) -> Result<()> {
    if zip.file_names().any(|n| n.ends_with(".apk")) {
        return Ok(());
    }
    bail!("this .apkm bundle is encrypted; export it as an .apks or .xapk instead")
}

/// Whether Android's crash log has a crash of the game itself (not of a helper process of its).
fn crashed(log: &str, package: &str) -> bool {
    log.lines().any(|l| {
        l.split_once(" Process: ").is_some_and(|(_, p)| p.split(',').next() == Some(package))
            || l.split_once("Cmdline: ").is_some_and(|(_, c)| c.trim() == package)
    })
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
    use super::crashed;

    #[test]
    fn only_the_games_own_crash_counts() {
        let java = "12-22 08:54:42.935   756  1960 E AndroidRuntime: Process: org.a.game, PID: 756\n";
        let native = "12-22 08:54:53.314   719   890 F DEBUG   : Cmdline: org.a.game\n";
        assert!(crashed(java, "org.a.game") && crashed(native, "org.a.game"));
        assert!(!crashed(java, "org.a") && !crashed(native, "org.a.game2") && !crashed("", "org.a.game"));
        assert!(!crashed(&java.replace("game,", "game:ads,"), "org.a.game"));
    }
}
