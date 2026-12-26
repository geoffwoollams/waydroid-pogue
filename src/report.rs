//! What someone who helps needs to know about this computer, in one file.

use crate::paths::{Paths, Session};
use crate::{container, download, gpu};
use anyhow::Result;
use std::process::Command;

const LINES: usize = 400;

pub fn text(session: &Session, paths: &Paths, check: &serde_json::Value) -> Result<String> {
    let read = |f: &str| std::fs::read_to_string(f).unwrap_or_default();
    let system = read("/etc/os-release").lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).unwrap_or_default().trim_matches('"').to_owned();
    let mut t = format!("waydroid-pogue {}, Android {}\n{system}, Linux {}\n", env!("CARGO_PKG_VERSION"), download::version(), read("/proc/sys/kernel/osrelease").trim());
    for v in ["XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP", "WAYDROID_POGUE_DRM", "WAYDROID_POGUE_BAR", "WAYDROID_POGUE_X11", "__NV_PRIME_RENDER_OFFLOAD"] {
        if let Ok(value) = std::env::var(v) {
            t += &format!("{v}={value}\n");
        }
    }
    for node in gpu::nodes() {
        let device = format!("/sys/class/drm/{}/device", node.file_name().unwrap_or_default().to_string_lossy());
        let about = |f: &str| read(&format!("{device}/{f}")).trim().trim_start_matches("0x").to_owned();
        let driver = std::fs::read_link(format!("{device}/driver")).ok().and_then(|d| Some(d.file_name()?.to_string_lossy().into_owned())).unwrap_or_default();
        t += &format!("{}: {driver} {}:{}\n", node.display(), about("vendor"), about("device"));
    }
    if let Some(v) = gpu::driver_version() {
        t += &format!("NVIDIA's driver: {v}\n");
    }
    t += &format!("\n== check\n{}\n\n== the last start\n{}", serde_json::to_string_pretty(check)?, end(&read(&paths.log().to_string_lossy())));
    if container::running(paths).is_some() {
        let out = Command::new(std::env::current_exe()?).args(["logcat", "-d", "-t", &LINES.to_string()]).output()?;
        t += &format!("\n== Android's log\n{}", String::from_utf8_lossy(&out.stdout));
    }
    let computer = read("/proc/sys/kernel/hostname");
    Ok(hide(&t, &[(&session.home.to_string_lossy(), "~"), (&session.user, "player"), (computer.trim(), "computer")]))
}

fn end(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(LINES)..].join("\n") + "\n"
}

/// Without whose computer it is: each of these where it stands as a word of its own.
fn hide(text: &str, names: &[(&str, &str)]) -> String {
    let mut text = text.to_owned();
    for (name, instead) in names.iter().filter(|(n, _)| !n.is_empty()) {
        let part = |c: char| c.is_alphanumeric();
        let mut new = String::new();
        let mut rest = text.as_str();
        while let Some(at) = rest.find(name) {
            let (before, after) = (&rest[..at], &rest[at + name.len()..]);
            let whole = !before.ends_with(part) && !after.starts_with(part);
            new += before;
            new += if whole { instead } else { name };
            rest = after;
        }
        text = new + rest;
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_is_named() {
        let names = [("/home/sam", "~"), ("sam", "player"), ("box", "computer")];
        assert_eq!(hide("/home/sam/x sam@box samsung /home/samuel boxes\n", &names), "~/x player@computer samsung /home/samuel boxes\n");
    }
}
