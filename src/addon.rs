//! Add-ons: files laid over Android's system image when it starts (ARM translation).
//!
//! Each lives in addons/<name>/: root/ mirrors the image's root (root/system/lib64/...) and
//! addon.prop holds properties Android reads at boot. `add` builds one from downloaded ZIPs:
//! - supremegamers' translator archives (GitHub's <repo>-<commit>/prebuilts/...): prebuilts/
//!   goes to root/system/, as waydroid_script does, and the add-on's properties are written
//!   here (houdini, ndk);
//! - others: entries under root/ and an addon.prop, as they are.
//!
//! Later files win. Over houdini's own ICU libraries go those Android 13 needs, which come with this program
//! (icu70-arm/, container.rs).

use crate::paths::Paths;
use anyhow::{bail, Context, Result};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

/// Properties every ARM translator needs: ARM ABIs offered to apps, and the bridge library.
fn translator_props(library: &str, extra: &[&str]) -> String {
    let mut s = String::from(
        "ro.product.cpu.abilist=x86_64,x86,arm64-v8a,armeabi-v7a,armeabi\n\
         ro.product.cpu.abilist32=x86,armeabi-v7a,armeabi\n\
         ro.product.cpu.abilist64=x86_64,arm64-v8a\n\
         ro.dalvik.vm.isa.arm=x86\n\
         ro.dalvik.vm.isa.arm64=x86_64\n\
         ro.enable.native.bridge.exec=1\n",
    );
    s.push_str(&format!("ro.dalvik.vm.native.bridge={library}\n"));
    for e in extra {
        s.push_str(e);
        s.push('\n');
    }
    s
}

fn known_props(name: &str) -> Option<String> {
    match name {
        // Intel's, from Google Play Games for PC. For Intel CPUs.
        "houdini" => Some(translator_props("libhoudini.so", &[])),
        // Google's, from ChromeOS. Its licence allows it on AMD CPUs only.
        "ndk" => Some(translator_props(
            "libndk_translation.so",
            &[
                "ro.vendor.enable.native.bridge.exec=1",
                "ro.vendor.enable.native.bridge.exec64=1",
                "ro.ndk_translation.version=0.2.3",
            ],
        )),
        _ => None,
    }
}

/// Which translator suits this CPU: "ndk" on AMD, "houdini" on others, none on ARM, which runs the games as they are.
pub fn translator_for_cpu() -> Option<&'static str> {
    if cfg!(target_arch = "aarch64") {
        return None;
    }
    let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    if info.lines().any(|l| l.starts_with("vendor_id") && l.contains("AuthenticAMD")) {
        Some("ndk")
    } else {
        Some("houdini")
    }
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        bail!("{name:?} is not an add-on name (a-z, 0-9 and -)");
    }
    Ok(())
}

/// Where a ZIP entry goes in the add-on folder, if anywhere. None for entries to leave out.
fn place(entry: &str) -> Option<PathBuf> {
    let rel = if let Some(i) = entry.find("/prebuilts/") {
        // <repo>-<commit>/prebuilts/lib64/libhoudini.so -> root/system/lib64/libhoudini.so
        // (their init .rc files register ARM programs with the host kernel: not wanted)
        let rest = &entry[i + "/prebuilts/".len()..];
        if rest.starts_with("etc/init/") {
            return None;
        }
        Path::new("root/system").join(rest)
    } else if ["root/", "licenses/"].iter().any(|d| entry.starts_with(d)) || entry == "addon.prop" {
        PathBuf::from(entry)
    } else {
        return None;
    };
    // Nothing that would land outside the folder.
    if rel.components().all(|c| matches!(c, Component::Normal(_))) {
        Some(rel)
    } else {
        None
    }
}

fn unpack(zip_path: &Path, dest: &Path) -> Result<usize> {
    let f = std::fs::File::open(zip_path).with_context(|| format!("opening {}", zip_path.display()))?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(f)).with_context(|| format!("reading {}", zip_path.display()))?;
    let mut n = 0;
    for i in 0..zip.len() {
        let mut e = zip.by_index(i)?;
        let Some(rel) = place(&e.name()?) else { continue };
        let out = dest.join(&rel);
        // Nor through a link an earlier entry made.
        if rel.ancestors().skip(1).any(|a| dest.join(a).is_symlink()) {
            bail!("{} is not a proper add-on ({} goes through a link)", zip_path.display(), rel.display());
        }
        let mode = e.unix_mode().unwrap_or(0o644);
        let link = mode & 0o170000 == 0o120000;
        // Links are for inside Android. This file is read out here.
        if link && rel == Path::new("addon.prop") {
            bail!("{} is not a proper add-on (its addon.prop is a link)", zip_path.display());
        }
        if e.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _ = std::fs::remove_file(&out);
        if link {
            let mut target = String::new();
            // (longer than any path can be)
            e.by_ref().take(4097).read_to_string(&mut target)?;
            if target.len() > 4096 {
                bail!("{} is not a proper add-on ({}: a link that is too long)", zip_path.display(), rel.display());
            }
            std::os::unix::fs::symlink(target, &out)?;
        } else {
            let mut w = std::fs::File::create(&out)?;
            std::io::copy(&mut e, &mut w)?;
            let perm = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
            std::fs::set_permissions(&out, std::fs::Permissions::from_mode(perm))?;
        }
        n += 1;
    }
    Ok(n)
}

/// Builds addons/<name> from the given ZIPs, replacing the one there. It is used from the
/// next start of Android.
pub fn add(paths: &Paths, name: &str, zips: &[PathBuf]) -> Result<()> {
    check_name(name)?;
    if cfg!(target_arch = "aarch64") && known_props(name).is_some() {
        bail!("add-on {name}: ARM computers run ARM games without a translator");
    }
    if zips.is_empty() {
        bail!("add-on {name}: no files given");
    }
    let base = paths.addons();
    std::fs::create_dir_all(&base)?;
    // (an old one that can't be deleted may still be where the last new one was)
    let free = |tmp: &PathBuf| {
        let _ = std::fs::remove_dir_all(tmp);
        !tmp.exists()
    };
    let tmp = std::iter::once(base.join(format!(".{name}.new"))).chain((2..).map(|n| base.join(format!(".{name}.new{n}")))).find(free).unwrap();
    std::fs::create_dir_all(tmp.join("root"))?;
    let r = (|| -> Result<()> {
        let mut files = 0;
        for z in zips {
            files += unpack(z, &tmp)?;
        }
        if files == 0 {
            bail!("add-on {name}: nothing to add in the given files");
        }
        if !tmp.join("addon.prop").exists() {
            if let Some(p) = known_props(name) {
                std::fs::write(tmp.join("addon.prop"), p)?;
            }
        }
        for d in walk_dirs(&tmp) {
            std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    let r = crate::shared::changing(paths, true).and_then(|_changing| {
        Ok(crate::sys::switch(&tmp, &base.join(name))?)
    });
    // (the old one, or the new one if that failed)
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

fn walk_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![dir.to_path_buf()];
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_type().map_or(false, |t| t.is_dir()) {
                out.extend(walk_dirs(&e.path()));
            }
        }
    }
    out
}

pub fn remove(paths: &Paths, name: &str) -> Result<bool> {
    let _changing = crate::shared::changing(paths, true)?;
    take_out(paths, name)
}

/// The same, where nothing uses it.
pub fn take_out(paths: &Paths, name: &str) -> Result<bool> {
    check_name(name)?;
    let dir = paths.addons().join(name);
    if !dir.exists() {
        return Ok(false);
    }
    std::fs::remove_dir_all(&dir)?;
    Ok(true)
}

/// Installed add-ons, by name.
pub fn list(paths: &Paths) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(paths.addons())
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().join("root").is_dir())
                .filter_map(|e| e.file_name().to_str().map(str::to_owned))
                .filter(|n| !n.starts_with('.'))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zip_of(path: &Path, entries: &[(&str, &str, bool)]) {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, text, link) in entries {
            let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            if *link {
                z.add_symlink(*name, *text, options).unwrap();
            } else {
                z.start_file(*name, options).unwrap();
                z.write_all(text.as_bytes()).unwrap();
            }
        }
        z.finish().unwrap();
    }

    #[test]
    fn links_stay_inside() {
        let dir = crate::sys::test_dir("addon");
        let paths = Paths { root: dir.join("home"), run: dir.join("run"), system: None };
        let (outside, zip) = (dir.join("outside"), dir.join("a.zip"));
        std::fs::create_dir(&outside).unwrap();
        let out = outside.to_str().unwrap();
        let add = |entries: &[(&str, &str, bool)]| {
            zip_of(&zip, entries);
            add(&paths, "webview", &[zip.clone()])
        };
        add(&[("root/system/a", "a", false), ("root/system/b", "/system/a", true), ("addon.prop", "x=1", false)]).unwrap();
        let there = paths.addons().join("webview");
        assert!(there.join("root/system/b").is_symlink());
        // Through a link to a folder, and a file that would be written or read through one.
        assert!(add(&[("root/l", out, true), ("root/l/f", "f", false)]).is_err());
        assert!(add(&[("root/system/a", "a", false), ("addon.prop", &format!("{out}/new"), true)]).is_err());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        // A link longer than a path can be.
        assert!(add(&[("root/long", &"x".repeat(5000), true)]).is_err());
        // The one there before is still whole.
        assert_eq!(std::fs::read_to_string(there.join("addon.prop")).unwrap(), "x=1");
        let is = move || std::fs::read_to_string(there.join("addon.prop")).unwrap();
        crate::sys::switching::check(is, "x=1", "x=2", &|| add(&[("root/system/a", "a", false), ("addon.prop", "x=2", false)]));
        assert_eq!(std::fs::read_dir(paths.addons()).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn places_entries() {
        assert_eq!(place("repo-abc/prebuilts/lib64/libhoudini.so"), Some("root/system/lib64/libhoudini.so".into()));
        assert_eq!(place("repo-abc/prebuilts/etc/init/houdini.rc"), None);
        assert_eq!(place("root/system/product/app/webview/webview.apk"), Some("root/system/product/app/webview/webview.apk".into()));
        assert_eq!(place("addon.prop"), Some("addon.prop".into()));
        assert_eq!(place("root/../../etc/passwd"), None);
        assert_eq!(place("repo-abc/README.md"), None);
    }
}
