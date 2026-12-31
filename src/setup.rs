//! What Android needs from the computer that only root can give. Most computers have it all
//! already; where something is missing, `waydroid-pogue setup` adds it, once.

use crate::paths::Session;
use crate::{binder, gpu, onefile, sys, userns};
use anyhow::{bail, Context, Result};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

/// Android's group that every app is in ("everybody").
pub const EVERYBODY: u32 = 9997;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Need {
    /// The binder module isn't loaded (it is not loaded on demand)
    Binder,
    /// The player has no spare user ids for Android's users
    UserIds,
    /// Ubuntu's AppArmor keeps this program from using user namespaces
    UserNamespaces,
    /// Android's apps, whose user ids are spare ones, can't open the GPU
    Gpu,
}

/// What is missing for this player. Run as the player.
pub fn missing(session: &Session) -> Vec<Need> {
    let mut v = Vec::new();
    if !binder::available() {
        v.push(Need::Binder);
    }
    if !userns::has_spare_ids(session) {
        v.push(Need::UserIds);
    } else {
        if userns::restricted() && userns::run(session, &["probe".as_ref()]).is_err() {
            v.push(Need::UserNamespaces);
        }
        let gid = userns::Map::new(session).ok().and_then(|m| m.gid(EVERYBODY));
        if gid.is_some_and(|gid| gpu::detect().is_some_and(|g| !group_can_use(&g.render_node, gid))) {
            v.push(Need::Gpu);
        }
    }
    v
}

/// Whether Android's apps may use a card's node.
pub fn apps_can_use(session: &Session, node: &Path) -> bool {
    let gid = userns::Map::new(session).ok().and_then(|m| m.gid(EVERYBODY));
    gid.map_or(true, |gid| group_can_use(node, gid))
}

/// What about this computer rules Android out, whatever is set up: a code for `check`, and the reason. Only ARM
/// computers differ in these: all x86_64 ones have 4 KiB pages and run 32-bit programs.
pub fn unsupported() -> Option<(&'static str, &'static str)> {
    if unsafe { libc::sysconf(libc::_SC_PAGESIZE) } != 4096 {
        return Some(("page-size", "Android 13 needs a Linux kernel with 4 KiB memory pages, and this one has larger ones"));
    }
    if cfg!(target_arch = "aarch64") && !runs_32_bit() {
        return Some(("no-32-bit", "part of Android 13 is 32-bit, and this processor or its kernel only runs 64-bit programs"));
    }
    None
}

/// Linux on ARM refuses the 32-bit personality where it can't run 32-bit programs.
fn runs_32_bit() -> bool {
    const ASK: libc::c_ulong = 0xffff_ffff;
    const PER_LINUX32: libc::c_ulong = 8;
    unsafe {
        let now = libc::personality(ASK);
        let can = libc::personality(PER_LINUX32) != -1;
        libc::personality(now as libc::c_ulong);
        can
    }
}

/// Whether a group with no other claim to a device may read and write it.
fn group_can_use(node: &Path, gid: u32) -> bool {
    let Ok(m) = std::fs::metadata(node) else { return false };
    m.mode() & 0o006 == 0o006 || (m.gid() == gid && m.mode() & 0o060 == 0o060) || acl(node).is_some_and(|a| acl_allows(&a, gid))
}

fn acl(node: &Path) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 4096];
    let n = unsafe {
        libc::getxattr(sys::cstr(node).as_ptr(), c"system.posix_acl_access".as_ptr(), buf.as_mut_ptr() as *mut libc::c_void, buf.len())
    };
    buf.truncate(usize::try_from(n).ok()?);
    Some(buf)
}

/// Linux's form of an ACL: a version, then (tag u16, permissions u16, id u32) for each entry.
fn acl_allows(acl: &[u8], gid: u32) -> bool {
    const GROUP: u16 = 0x08;
    const MASK: u16 = 0x10;
    let entries = || acl.get(4..).unwrap_or(&[]).chunks_exact(8).map(|e| {
        (u16::from_le_bytes([e[0], e[1]]), u16::from_le_bytes([e[2], e[3]]), u32::from_le_bytes([e[4], e[5], e[6], e[7]]))
    });
    let mask = entries().find(|e| e.0 == MASK).map_or(7, |e| e.1);
    entries().any(|(tag, perm, id)| tag == GROUP && id == gid && perm & mask & 6 == 6)
}

/// Adds what is missing, for the player who asked through sudo or pkexec.
pub fn run(session: &Session) -> Result<()> {
    if !sys::is_root() {
        bail!("setup needs root: {}", crate::program::setup_command());
    }
    if session.uid == 0 {
        bail!("run setup from the player's account, with sudo or pkexec");
    }
    userns::check_tools()?;
    if !binder::available() {
        binder::load()?;
        // (kernels with binder built in don't get here)
        write("/etc/modules-load.d/waydroid-pogue.conf", "# Android's binder, for waydroid-pogue\nbinder_linux\n")?;
    }
    if !userns::has_spare_ids(session) {
        let first = next_spare_id();
        let range = format!("{first}-{}", first + 65535);
        command("usermod", &["--add-subuids", &range, "--add-subgids", &range, &session.user])?;
        println!("{}: spare user ids {range} (/etc/subuid, /etc/subgid)", session.user);
    }
    if userns::restricted() {
        allow_user_namespaces(session)?;
    }
    let gid = userns::Map::new(session)?.gid(EVERYBODY).context("group of Android's apps")?;
    // (all of them: an add-on added later may need one Android can't use yet)
    if gpu::nodes().iter().any(|n| !group_can_use(n, gid)) {
        // Only for Android's apps, not everyone. The rule makes it last over restarts.
        let acl = format!("group:{gid}:rw");
        let tool = crate::container::which("setfacl").context("setfacl not found (package acl)")?;
        let rule = format!(
            "# Lets {}'s Android games (waydroid-pogue) use the GPU\n\
             ACTION!=\"remove\", SUBSYSTEM==\"drm\", KERNEL==\"renderD*\", RUN+=\"{} -m {acl} $devnode\"\n",
            session.user,
            tool.display()
        );
        write(&format!("/etc/udev/rules.d/72-waydroid-pogue-{}.rules", session.uid), &rule)?;
        for node in gpu::nodes() {
            command("setfacl", &["-m", &acl, &node.to_string_lossy()])?;
        }
    }
    // (games play without it)
    if let Err(e) = copy_for_pictures(session) {
        println!("GNOME's file manager won't show the games' pictures: {e:#}");
    }
    println!("waydroid-pogue is set up for {}", session.user);
    Ok(())
}

/// GNOME's file manager runs what draws pictures of files where nothing but /usr is seen.
const COPIES: &str = "/usr/local/lib/waydroid-pogue";

/// The copy for that, if it draws as this program does. (An update can't change it.)
pub fn copy() -> Option<std::path::PathBuf> {
    let made = std::fs::read_to_string(format!("{COPIES}/pictures")).ok()?;
    let copy = std::path::Path::new(COPIES).join(crate::program::NAME);
    (made.trim() == crate::icon::VERSION.to_string() && copy.is_file()).then_some(copy)
}

/// Whether the player's file manager is GNOME's, and has to have a copy, or a newer one, that it can have.
pub fn copy_wanted() -> bool {
    let gnome = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|d| d.eq_ignore_ascii_case("GNOME")));
    gnome && copy().is_none() && std::path::Path::new("/usr/local").canonicalize().is_ok_and(|p| p.starts_with("/usr"))
}

/// The folder it is in, whatever it draws like.
pub fn copies() -> Option<&'static std::path::Path> {
    Some(std::path::Path::new(COPIES)).filter(|c| c.exists())
}

fn copy_for_pictures(session: &Session) -> Result<()> {
    use std::io::Read;
    use std::os::unix::{fs::{OpenOptionsExt, PermissionsExt}, process::CommandExt};
    let folder = std::path::Path::new(COPIES);
    std::fs::create_dir_all(folder)?;
    if !folder.canonicalize()?.starts_with("/usr") {
        let _ = std::fs::remove_dir(folder);
        bail!("/usr/local is elsewhere on this system");
    }
    // What runs now, without what a release's one file has behind the program
    let length = match onefile::kind(&std::env::current_exe()?)? {
        onefile::Kind::One { program } => program,
        _ => u64::MAX,
    };
    let (new, copy) = (folder.join("new"), folder.join(crate::program::NAME));
    let _ = std::fs::remove_file(&new);
    let mut to = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
    std::io::copy(&mut std::fs::File::open("/proc/self/exe")?.take(length), &mut to)?;
    to.set_permissions(std::fs::Permissions::from_mode(0o755))?;
    to.sync_all()?;
    drop(to);
    std::fs::rename(&new, &copy)?;
    write(&format!("{COPIES}/pictures"), &format!("{}\n", crate::icon::VERSION))?;
    println!("wrote {}", copy.display());
    // The player's own files are changed as the player.
    let mut then = Command::new(&copy);
    then.arg("__after-setup").env_clear().env("HOME", &session.home).env("PATH", "/usr/bin:/bin").current_dir("/");
    let status = then.uid(session.uid).gid(session.gid).status()?;
    if !status.success() {
        bail!("telling the file manager failed ({status})");
    }
    Ok(())
}

/// The first id after every range already given out.
fn next_spare_id() -> u32 {
    ["/etc/subuid", "/etc/subgid"]
        .iter()
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .flat_map(|s| s.lines().filter_map(range_end).collect::<Vec<_>>())
        .fold(100_000, u32::max)
}

fn range_end(line: &str) -> Option<u32> {
    let mut f = line.trim().split(':').skip(1);
    f.next()?.parse::<u32>().ok()?.checked_add(f.next()?.parse().ok()?)
}

/// An AppArmor profile that restricts nothing and allows user namespaces: what Ubuntu itself
/// ships for browsers and other programs that need them.
fn allow_user_namespaces(session: &Session) -> Result<()> {
    let (own, installed) = (std::env::current_exe()?, crate::program::installed_at(session));
    let mut programs = vec![];
    // (the file it is installed from doesn't start Android itself)
    let one = matches!(onefile::kind(&own)?, onefile::Kind::One { .. });
    if !one {
        programs.push((crate::program::NAME, own.clone()));
    }
    // (Pogue's and the player's own can both be here)
    if one || (installed != own && installed.exists()) {
        programs.push(("waydroid-pogue-installed", installed));
    }
    let file = "/etc/apparmor.d/waydroid-pogue";
    write(file, &profiles(&programs)?)?;
    command("apparmor_parser", &["-r", file])
}

fn profiles(programs: &[(&str, std::path::PathBuf)]) -> Result<String> {
    let mut text = String::from("abi <abi/4.0>,\ninclude <tunables/global>\n");
    for (name, exe) in programs {
        text += &profile(name, exe.to_str().context("the program's path is not text")?)?;
    }
    Ok(text)
}

fn profile(name: &str, exe: &str) -> Result<String> {
    if exe.contains(|c: char| c.is_control() || "\"\\*?[]{}^@".contains(c)) {
        bail!("AppArmor can't name {exe}: install waydroid-pogue in a folder with a plainer name");
    }
    Ok(format!("\nprofile {name} \"{exe}\" flags=(unconfined) {{\n  userns,\n  include if exists <local/waydroid-pogue>\n}}\n"))
}

fn write(path: &str, text: &str) -> Result<()> {
    std::fs::write(path, text).with_context(|| format!("writing {path}"))?;
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
    println!("wrote {path}");
    Ok(())
}

fn command(name: &str, args: &[&str]) -> Result<()> {
    let status = Command::new(name).args(args).status().with_context(|| format!("running {name}"))?;
    if !status.success() {
        bail!("{name} failed ({status})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acls() {
        let entry = |tag: u16, perm: u16, id: u32| [&tag.to_le_bytes()[..], &perm.to_le_bytes(), &id.to_le_bytes()].concat();
        let acl = |mask| [2u32.to_le_bytes().to_vec(), entry(1, 6, !0), entry(8, 6, 109997), entry(16, mask, !0), entry(32, 0, !0)].concat();
        assert!(acl_allows(&acl(6), 109997));
        assert!(!acl_allows(&acl(6), 109998));
        assert!(!acl_allows(&acl(4), 109997));
        assert!(!acl_allows(&[], 109997));
    }

    #[test]
    fn both_programs_may_use_user_namespaces() {
        let both = [("waydroid-pogue", "/home/player/My files/waydroid-pogue".into()), ("waydroid-pogue-installed", "/home/player/.local/lib/waydroid-pogue/waydroid-pogue".into())];
        let text = profiles(&both).unwrap();
        assert_eq!((text.matches("abi <abi/4.0>").count(), text.matches("userns,").count()), (1, 2));
        assert!(text.contains("profile waydroid-pogue \"/home/player/My files/waydroid-pogue\" flags"));
        assert!(text.contains("profile waydroid-pogue-installed \"/home/player/.local/lib/waydroid-pogue/waydroid-pogue\" flags"));
        assert!(profiles(&[("a", "/home/*/x".into())]).is_err());
    }

    #[test]
    fn ranges() {
        assert_eq!(range_end("geoff:100000:65536"), Some(165536));
        assert_eq!(range_end("# nothing"), None);
    }
}
