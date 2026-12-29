//! Where things live, and which desktop user the runtime is working for.

use anyhow::{Context, Result};
use std::ffi::CStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// The desktop user whose Wayland and sound sockets Android draws and plays through.
/// When run through sudo or pkexec, the user who asked, not root.
#[derive(Debug, Clone)]
pub struct Session {
    pub uid: u32,
    pub gid: u32,
    pub user: String,
    pub home: PathBuf,
    pub runtime_dir: PathBuf,
    pub wayland_display: Option<String>,
}

/// Where the player's desktop shows windows.
#[derive(Clone, Debug, PartialEq)]
pub enum Display {
    Wayland(PathBuf),
    /// As $DISPLAY says.
    X11,
}

impl Display {
    /// For the title bar's process, which is told of it on its command line.
    pub fn to_arg(&self) -> &std::ffi::OsStr {
        match self {
            Display::Wayland(p) => p.as_os_str(),
            Display::X11 => "x11".as_ref(),
        }
    }
    pub fn from_arg(arg: &str) -> Display {
        if arg == "x11" { Display::X11 } else { Display::Wayland(arg.into()) }
    }
}

impl Session {
    pub fn detect() -> Result<Session> {
        let uid = ["PKEXEC_UID", "SUDO_UID"]
            .iter()
            .filter(|_| crate::sys::is_root())
            .find_map(|v| std::env::var(v).ok()?.parse::<u32>().ok())
            .unwrap_or_else(|| unsafe { libc::getuid() });
        let (user, home, gid) = passwd(uid)?;
        let runtime_dir = std::env::var_os("WAYDROID_POGUE_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));
        // On an X11 desktop, a Wayland one found would be another login's. (WAYDROID_POGUE_X11 is for
        // testing X11 from a Wayland desktop.)
        let force_x11 = std::env::var_os("WAYDROID_POGUE_X11").is_some();
        let x11 = force_x11 || std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "x11");
        let wayland_display = std::env::var("WAYLAND_DISPLAY")
            .ok()
            .filter(|d| !d.is_empty() && !force_x11)
            .or_else(|| (!x11 && runtime_dir.join("wayland-0").exists()).then(|| "wayland-0".to_string()));
        Ok(Session { uid, gid, user, home, runtime_dir, wayland_display })
    }

    pub fn wayland_socket(&self) -> Option<PathBuf> {
        let d = self.wayland_display.as_ref()?;
        let p = if d.starts_with('/') { PathBuf::from(d) } else { self.runtime_dir.join(d) };
        p.exists().then_some(p)
    }

    /// The desktop: Wayland where there is a choice.
    pub fn display(&self) -> Option<Display> {
        let x11 = || std::env::var_os("DISPLAY").filter(|d| !d.is_empty()).map(|_| Display::X11);
        self.wayland_socket().map(Display::Wayland).or_else(x11)
    }

    pub fn pulse_socket(&self) -> Option<PathBuf> {
        let p = self.runtime_dir.join("pulse/native");
        p.exists().then_some(p)
    }
}

fn passwd(uid: u32) -> Result<(String, PathBuf, u32)> {
    // /etc/passwd first: the release binary links glibc statically, and its getpwuid_r can
    // only reach other user databases (LDAP, systemd-homed) when the host's glibc matches.
    if let Ok(text) = std::fs::read_to_string("/etc/passwd") {
        for line in text.lines() {
            let f: Vec<&str> = line.split(':').collect();
            if f.len() >= 6 && f[2].parse() == Ok(uid) {
                return Ok((f[0].to_owned(), PathBuf::from(f[5]), f[3].parse().unwrap_or(uid)));
            }
        }
    }
    let mut buf = vec![0u8; 16384];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr() as *mut libc::c_char, buf.len(), &mut out)
    };
    if rc != 0 || out.is_null() {
        anyhow::bail!("no user with uid {uid}");
    }
    let name = unsafe { CStr::from_ptr(pw.pw_name) }.to_string_lossy().into_owned();
    let home = unsafe { CStr::from_ptr(pw.pw_dir) }.to_string_lossy().into_owned();
    Ok((name, PathBuf::from(home), pw.pw_gid))
}

const RUN: &str = "waydroid-pogue";

fn usual(session: &Session) -> PathBuf {
    session.home.join(".local/share/waydroid-pogue")
}

/// Where a path leads, by whatever links. It needn't be there yet.
pub fn real(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.into());
    let there = path.ancestors().find_map(|a| Some(a.canonicalize().ok()?.join(path.strip_prefix(a).ok()?)));
    // (without a slash at the end)
    there.unwrap_or(path).components().collect()
}

/// Files of the runtime.
#[derive(Debug, Clone)]
pub struct Paths {
    /// ~/.local/share/waydroid-pogue
    pub root: PathBuf,
    /// $XDG_RUNTIME_DIR/waydroid-pogue: state, log, generated props. Any other `root` than the usual one has a folder
    /// of its own beside it, so that each can have an Android open.
    pub run: PathBuf,
    /// Another home, whose unpacked Android and add-ons this one uses as they are (shared.rs).
    pub system: Option<PathBuf>,
}

impl Paths {
    pub fn new(session: &Session) -> Paths {
        let root = std::env::var_os("WAYDROID_POGUE_HOME").filter(|h| !h.is_empty()).map(PathBuf::from).unwrap_or_else(|| usual(session));
        let system = std::env::var_os("WAYDROID_POGUE_SYSTEM").filter(|h| !h.is_empty()).map(|h| real(Path::new(&h)));
        Paths { system: system.filter(|s| *s != real(&root)), ..Paths::of(root, session) }
    }
    /// Those of a home by itself.
    pub fn of(root: PathBuf, session: &Session) -> Paths {
        let shared = Paths { root, run: session.runtime_dir.join(RUN), system: None };
        let Some(tag) = shared.tag(session) else { return shared };
        let own = Paths { root: shared.root.clone(), run: session.runtime_dir.join(format!("{RUN}-{tag}")), system: None };
        // Versions up to 6 had one folder for all: an Android they started is still to be found, and stopped.
        if crate::container::running(&own).is_none() && crate::container::surely_running(&shared) { shared } else { own }
    }
    /// A short name for `root` that is always the same, or None for the usual one.
    pub fn tag(&self, session: &Session) -> Option<String> {
        let root = real(&self.root);
        // (short, since a socket's path may have 107 bytes: FNV-1a)
        let sum = |b: &[u8]| b.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3));
        (root != real(&usual(session))).then(|| format!("{:016x}", sum(root.as_os_str().as_bytes())))
    }
    /// The home whose unpacked Android this one runs.
    pub fn system_home(&self) -> &Path {
        self.system.as_deref().unwrap_or(&self.root)
    }
    /// system.img and vendor.img
    pub fn images(&self) -> PathBuf {
        std::env::var_os("WAYDROID_POGUE_IMAGES").map(PathBuf::from).unwrap_or_else(|| self.system_home().join("images"))
    }
    /// The images unpacked, for running as the player: system/ and vendor/
    pub fn rootfs(&self) -> PathBuf {
        self.system_home().join("rootfs")
    }
    /// Add-ons laid over the system image, one folder each (houdini/, ndk/ ...),
    /// each holding root/ (laid over Android's root: root/system/lib64/...) and an optional addon.prop.
    pub fn addons(&self) -> PathBuf {
        self.system_home().join("addons")
    }
    /// Android's /data
    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }
    /// The installed games as Pogue lists them, and their icons: kept outside Android so that
    /// they can be read while it isn't running.
    pub fn apps(&self) -> PathBuf {
        self.root.join("apps.json")
    }
    /// What games may use (access.rs)
    pub fn access(&self) -> PathBuf {
        self.root.join("network.json")
    }
    pub fn icons(&self) -> PathBuf {
        self.root.join("icons")
    }
    /// Names a game whose files were being installed. Still there afterwards: not all of them were.
    pub fn unfinished(&self) -> PathBuf {
        self.root.join("unfinished")
    }
    /// Which unpacked Android of another home this one ran from last
    pub fn ran(&self) -> PathBuf {
        self.root.join("system")
    }
    /// There once Android's first start is over (container::settle)
    pub fn settled(&self) -> PathBuf {
        self.root.join("settled")
    }
    pub fn state(&self) -> PathBuf {
        self.run.join("state.json")
    }
    /// The package of the game being played
    pub fn playing(&self) -> PathBuf {
        self.run.join("playing")
    }
    /// How the game being played was asked to be shown (show.rs)
    pub fn shown(&self) -> PathBuf {
        self.run.join("shown")
    }
    /// The controllers the game being played was given, if it was (controllers.rs)
    pub fn controllers(&self) -> PathBuf {
        self.run.join("controllers")
    }
    /// There once the player has closed the game's window
    pub fn closing(&self) -> PathBuf {
        self.run.join("closing")
    }
    pub fn log(&self) -> PathBuf {
        self.run.join("container.log")
    }
}

pub fn ensure_dir(p: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(p).with_context(|| format!("creating {}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(dir: &Path) -> Session {
        let runtime_dir = PathBuf::from("/run/user/4294967294");
        Session { uid: 0, gid: 0, user: "player".into(), home: dir.join("player"), runtime_dir, wayland_display: None }
    }

    #[test]
    fn every_home_has_a_folder_of_its_own() {
        let dir = crate::sys::test_dir("homes");
        let session = session(&dir);
        let run = |root: &Path| Paths::of(root.into(), &session).run;
        let usual = dir.join("player/.local/share/waydroid-pogue");
        let today = PathBuf::from("/run/user/4294967294/waydroid-pogue");
        assert_eq!((run(&usual), run(&usual.join("")), run(&usual.join("."))), (today.clone(), today.clone(), today.clone()));
        let (one, other) = (dir.join("one"), dir.join("other"));
        let before = run(&one);
        assert!(before != today && run(&other) != today && before != run(&other));
        // it is the same once the home is there, and by a link to it
        for d in [&one, &usual] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::os::unix::fs::symlink(&one, dir.join("link")).unwrap();
        std::os::unix::fs::symlink(&usual, dir.join("usual")).unwrap();
        assert_eq!((run(&one), run(&dir.join("link/")), run(&dir.join("usual")), run(&usual)), (before.clone(), before.clone(), today.clone(), today));
        // the same from one version to the next, and short enough for a socket, however long the home's own path is
        assert_eq!(run(Path::new("/nonexistent/games/android")), Path::new("/run/user/4294967294/waydroid-pogue-ee37c0a3ab4d6635"));
        assert!(run(&dir.join("long/".repeat(200))).join("window").as_os_str().len() < 80);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
