//! Which GPU Android renders on.

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Gpu {
    /// /dev/dri/renderD128 ...
    pub render_node: PathBuf,
    pub kernel_driver: String,
    /// Android's ro.hardware.vulkan
    pub vulkan: Option<&'static str>,
}

impl Gpu {
    pub fn node_name(&self) -> String {
        self.render_node.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
}

/// NVIDIA's own driver has no Mesa driver Android could use.
const UNSUPPORTED: [&str; 1] = ["nvidia"];
const ARM: bool = cfg!(target_arch = "aarch64");

pub fn detect() -> Option<Gpu> {
    if let Ok(node) = std::env::var("WAYDROID_POGUE_DRM") {
        return describe(PathBuf::from(node));
    }
    let mut nodes: Vec<PathBuf> = std::fs::read_dir("/dev/dri")
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().map_or(false, |n| n.to_string_lossy().starts_with("renderD")))
        .collect();
    nodes.sort();
    nodes.into_iter().find_map(usable)
}

/// The card with this node, if Android has a driver for it.
pub fn usable(node: PathBuf) -> Option<Gpu> {
    describe(node).filter(|g| !UNSUPPORTED.contains(&g.kernel_driver.as_str()))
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
        // ARM computers' own (only the ARM64 image has these drivers, and it has none of Intel's)
        "v3d" if ARM => Some("broadcom"),
        "panfrost" | "panthor" if ARM => Some("panfrost"),
        d if ARM && d.starts_with("msm") => Some("freedreno"),
        _ => None,
    };
    Some(Gpu { render_node: node, kernel_driver: driver, vulkan })
}
