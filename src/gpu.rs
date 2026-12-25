//! Which GPU Android renders on.

use crate::paths::Paths;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Gpu {
    /// /dev/dri/renderD128 ...
    pub render_node: PathBuf,
    pub kernel_driver: String,
    /// Android's ro.hardware.vulkan
    pub vulkan: Option<&'static str>,
    /// NVIDIA's own driver works through these as well.
    pub devices: Vec<PathBuf>,
}

impl Gpu {
    pub fn node_name(&self) -> String {
        self.render_node.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
    pub fn is_nvidia(&self) -> bool {
        self.kernel_driver == NVIDIA
    }
}

/// NVIDIA's own driver, and the add-on with Android's side of it.
pub const NVIDIA: &str = "nvidia";
const ARM: bool = cfg!(target_arch = "aarch64");

/// The card Android renders on. Where there is a choice: NVIDIA's, unless the player's desktop was told not to
/// (__NV_PRIME_RENDER_OFFLOAD=0).
pub fn detect(paths: &Paths) -> Option<Gpu> {
    all(paths).into_iter().next()
}

/// Every card Android has a driver for, the best first, or the one asked for.
pub fn all(paths: &Paths) -> Vec<Gpu> {
    if let Ok(node) = std::env::var("WAYDROID_POGUE_DRM") {
        return usable(paths, PathBuf::from(node)).into_iter().collect();
    }
    let mut cards: Vec<Gpu> = nodes().into_iter().filter_map(|n| usable(paths, n)).collect();
    let last = std::env::var("__NV_PRIME_RENDER_OFFLOAD").is_ok_and(|v| v == "0");
    cards.sort_by_key(|g| g.is_nvidia() == last);
    cards
}

/// Every graphics card's, whether Android can use it or not.
pub fn nodes() -> Vec<PathBuf> {
    let mut nodes: Vec<PathBuf> = std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().map_or(false, |n| n.to_string_lossy().starts_with("renderD")))
        .collect();
    nodes.sort();
    nodes
}

/// The card with this node, if Android has a driver for it.
pub fn usable(paths: &Paths, node: PathBuf) -> Option<Gpu> {
    let mut g = describe(node)?;
    if g.is_nvidia() {
        if ARM || !paths.addons().join(NVIDIA).exists() || unknown_driver(paths).is_some() {
            return None;
        }
        g.devices = vec!["/dev/nvidiactl".into(), nvidia_device(&g.render_node)?];
    }
    Some(g)
}

/// The add-on that would let Android use a card of this computer.
pub fn wanted_addon(paths: &Paths) -> Option<&'static str> {
    let nvidia = || nodes().into_iter().filter_map(describe).any(|g| g.is_nvidia());
    (!ARM && !paths.addons().join(NVIDIA).exists() && nvidia()).then_some(NVIDIA)
}

/// The version of NVIDIA's driver here, if the add-on is there but doesn't know it.
pub fn unknown_driver(paths: &Paths) -> Option<String> {
    let addon = paths.addons().join(NVIDIA);
    let known = std::fs::read_to_string(addon.join("drivers")).unwrap_or_default();
    driver_version().filter(|v| addon.exists() && !drives(&known, v))
}

/// The version of NVIDIA's driver in use: 580.65.06
pub fn driver_version() -> Option<String> {
    std::fs::read_to_string("/sys/module/nvidia/version").ok().map(|v| v.trim().to_owned())
}

/// Whether the add-on's list (the first part of each version, one on a line) has this version.
fn drives(known: &str, version: &str) -> bool {
    let branch = version.split('.').next().unwrap_or_default();
    known.lines().map(str::trim).any(|l| !l.is_empty() && l == branch)
}

/// The card's own device file, which NVIDIA's driver numbers in its own way.
fn nvidia_device(node: &Path) -> Option<PathBuf> {
    let card = std::fs::canonicalize(Path::new("/sys/class/drm").join(node.file_name()?).join("device")).ok()?;
    let about = std::fs::read_to_string(Path::new("/proc/driver/nvidia/gpus").join(card.file_name()?).join("information")).ok()?;
    let device = PathBuf::from(format!("/dev/nvidia{}", device_minor(&about)?));
    device.exists().then_some(device)
}

fn device_minor(about: &str) -> Option<u32> {
    about.lines().find_map(|l| l.strip_prefix("Device Minor:")).and_then(|n| n.trim().parse().ok())
}

fn describe(node: PathBuf) -> Option<Gpu> {
    let name = node.file_name()?.to_string_lossy().into_owned();
    let driver = std::fs::read_link(format!("/sys/class/drm/{name}/device/driver"))
        .ok()?
        .file_name()?
        .to_string_lossy()
        .into_owned();
    let vulkan = match driver.as_str() {
        "i915" | "xe" if !ARM => Some("intel"),
        "amdgpu" => Some("radeon"),
        NVIDIA => Some("nvidia"),
        // ARM computers' own (only the ARM64 image has these drivers, and it has none of Intel's)
        "v3d" if ARM => Some("broadcom"),
        "panfrost" | "panthor" if ARM => Some("panfrost"),
        d if ARM && d.starts_with("msm") => Some("freedreno"),
        _ => None,
    };
    Some(Gpu { render_node: node, kernel_driver: driver, vulkan, devices: vec![] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_versions() {
        let known = "550\n580\n620\n";
        assert!(drives(known, "580.65.06"));
        assert!(drives(known, "620.1"));
        assert!(!drives(known, "58.1"));
        assert!(!drives(known, "630.10"));
        assert!(!drives("\n", ""));
    }

    #[test]
    fn nvidia_numbers() {
        assert_eq!(device_minor("Model: \t\t NVIDIA\nIRQ:   \t\t 1\nDevice Minor: \t 3\nGPU Excluded:\t No\n"), Some(3));
        assert_eq!(device_minor("Model: NVIDIA\n"), None);
    }
}
