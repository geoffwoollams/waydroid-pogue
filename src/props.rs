//! /vendor/waydroid.prop: what Waydroid's Android side reads about the host.

use crate::gpu::Gpu;
use crate::paths::{Paths, Session};
use anyhow::Result;
use std::fmt::Write;

pub const XDG_RUNTIME_DIR: &str = "/run/xdg";
pub const WAYLAND_DISPLAY: &str = "wayland-0";

pub fn generate(session: &Session, paths: &Paths, gpu: Option<&Gpu>, bar: bool) -> Result<String> {
    let mut p = String::new();
    let mut set = |k: &str, v: &str| {
        let _ = writeln!(p, "{k}={v}");
    };
    // Games start at full volume (Android's own start is a third): the desktop has its own.
    set("ro.config.media_vol_default", "15");
    set("sys.use_memfd", "true");
    set("ro.adb.secure", "1");
    set("ro.debuggable", "0");
    set("ro.vndk.lite", "true");
    // "Isn't responding" after 30 seconds, not 5: a busy computer's disk can take that long to save an app's settings, which
    // Android has it wait for. (The property is Android's own, for slow hardware.)
    set("ro.hw_timeout_multiplier", "6");
    set("debug.stagefright.ccodec", "0");
    set("ro.hardware.camera", "v4l2");
    // Drivers are found by the name of the hardware, which is a Pixel's (image/phone.py).
    for driver in ["audio.primary", "gatekeeper", "hwcomposer", "memtrack"] {
        set(&format!("ro.hardware.{driver}"), "waydroid");
    }
    set("ro.opengles.version", "196610");
    match gpu {
        Some(g) => {
            if g.is_nvidia() {
                // OpenGL ES by way of Vulkan
                set("ro.hardware.gralloc", "minigbm_gbm_mesa");
                set("ro.hardware.egl", "angle");
                set("ro.zygote.disable_gl_preload", "true");
            } else {
                set("ro.hardware.gralloc", "gbm");
                set("ro.hardware.egl", "mesa");
            }
            set("gralloc.gbm.device", &format!("/dev/dri/{}", g.node_name()));
            if let Some(v) = g.vulkan {
                set("ro.hardware.vulkan", v);
            }
        }
        None => {
            // Software rendering (slow): no usable GPU
            set("ro.hardware.gralloc", "default");
            set("ro.hardware.egl", "swiftshader");
        }
    }
    set("waydroid.host.uid", &session.uid.to_string());
    set("waydroid.host.gid", &session.gid.to_string());
    set("waydroid.background_start", "true");
    set("waydroid.xdg_runtime_dir", XDG_RUNTIME_DIR);
    set("waydroid.pulse_runtime_path", &format!("{XDG_RUNTIME_DIR}/pulse"));
    set("waydroid.wayland_display", WAYLAND_DISPLAY);
    set("waydroid.stub_sensors_hal", "1");
    if bar {
        // The game's picture is made to fit its window, whatever size that has. (Without the title bar's process, which
        // asks for full screen itself, the window would not get it.)
        set("persist.waydroid.window_decorations", "true");
        // Android's display keeps the screen's shape: another would have some games start again. (2 leaves only that one)
        set("persist.waydroid.display_modes", "2");
    }
    // Never a window for our blank home screen, only for the game.
    set("waydroid.blacklist_apps", "io.pogue.home");

    // Add-ons (an ARM translator ...) bring their own properties.
    if let Ok(dir) = std::fs::read_dir(paths.addons()) {
        let mut addons: Vec<_> = dir.filter_map(|e| e.ok()).collect();
        addons.sort_by_key(|e| e.file_name());
        for a in addons {
            let file = a.path().join("addon.prop");
            if !std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
                continue;
            }
            if let Ok(s) = std::fs::read_to_string(file) {
                for line in s.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
                    let _ = writeln!(p, "{line}");
                }
            }
        }
    }
    Ok(p)
}
