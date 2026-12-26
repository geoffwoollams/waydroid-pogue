//! What Android needs, downloaded when the player asks for it, for playing without Pogue.

use crate::container::{log, which};
use crate::paths::{ensure_dir, Paths};
use crate::{addon, container, gpu};
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The files of this version, and what each must hash to.
const LIST: &str = include_str!("../downloads_waydroid.txt");

struct Item<'a> {
    version: &'a str,
    sha256: &'a str,
    sources: Vec<&'a str>,
}

/// name version sha256 min-pogue source...
fn find<'a>(list: &'a str, name: &str) -> Option<Item<'a>> {
    list.lines().filter(|l| !l.starts_with('#')).find_map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        (w.len() > 4 && w[0] == name).then(|| Item { version: w[1], sha256: w[2], sources: w[4..].to_vec() })
    })
}

fn here(name: &str) -> String {
    if cfg!(target_arch = "aarch64") { format!("{name}/arm64") } else { name.into() }
}

/// The version of Android that `run` gets.
pub fn version() -> &'static str {
    find(LIST, &here("system")).map_or("", |i| i.version)
}

/// Downloads Android and the add-ons this computer needs, and those asked for: "arm" is the translator for its processor.
pub fn run(paths: &Paths, asked: &[String]) -> Result<()> {
    if let Some(tool) = ["curl", "xz", "sha256sum"].iter().find(|t| which(t).is_none()) {
        bail!("{tool} is missing: install it first");
    }
    let mut addons: Vec<&str> = vec!["webview"];
    let installed = addon::list(paths);
    if gpu::wanted_addon(paths).is_some() || installed.iter().any(|a| a == gpu::NVIDIA) {
        addons.push(gpu::NVIDIA);
    }
    for a in asked {
        addons.push(match a.as_str() {
            "arm" => addon::translator_for_cpu().context("ARM computers run ARM games without a translator")?,
            "webview" => "webview",
            gpu::NVIDIA => gpu::NVIDIA,
            _ => bail!("download [arm] [nvidia] [webview]"),
        });
    }
    // (a translator that is there is kept up to date too)
    addons.extend(["houdini", "ndk"].iter().filter(|t| installed.iter().any(|a| a == *t)));
    addons.sort();
    addons.dedup();

    let folder = paths.root.join("downloads");
    ensure_dir(&folder)?;
    let noted = paths.root.join("downloaded.json");
    let mut have: BTreeMap<String, String> = std::fs::read(&noted).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
    let mut done = |name: &str, sha256: String| -> Result<()> {
        have.insert(name.into(), sha256);
        Ok(std::fs::write(&noted, serde_json::to_vec_pretty(&have)?)?)
    };
    let before = std::fs::read(&noted).ok().and_then(|t| serde_json::from_slice::<BTreeMap<String, String>>(&t).ok()).unwrap_or_default();
    // Something from elsewhere is left alone.
    let current = |name: &str, there: bool, sha256: &str| there && before.get(name).is_none_or(|s| s == sha256);

    ensure_dir(&paths.images())?;
    for name in ["system", "vendor"] {
        let item = find(LIST, &here(name)).with_context(|| format!("no {name} image for this kind of computer yet"))?;
        let image = paths.images().join(format!("{name}.img"));
        if current(name, image.exists() || container::unpacked(paths, &image), item.sha256) {
            log::info(&format!("{name}: already here"));
            continue;
        }
        let packed = fetch(&folder, name, &item)?;
        log::info(&format!("{name}: unpacking"));
        let new = image.with_extension("new");
        let status = Command::new("xz").args(["-dc", "-T0"]).arg(&packed).stdout(std::fs::File::create(&new)?).status()?;
        if !status.success() {
            bail!("unpacking {} failed", packed.display());
        }
        std::fs::rename(&new, &image)?;
        std::fs::remove_file(&packed)?;
        done(name, item.sha256.into())?;
    }
    for name in addons {
        let parts: &[&str] = if name == "houdini" { &["houdini", "icu70-arm"] } else { &[name] };
        let items: Option<Vec<(&str, Item)>> = parts
            .iter()
            .map(|p| {
                let of_ours = if *p == "webview" { here("addon/webview") } else { format!("addon/{p}") };
                Some((*p, find(LIST, &of_ours)?))
            })
            .collect();
        let Some(items) = items else {
            log::info(&format!("add-on {name}: this version has none to download"));
            continue;
        };
        let sums = items.iter().map(|(_, i)| i.sha256).collect::<Vec<_>>().join(" ");
        if current(name, installed.iter().any(|a| a == name), &sums) {
            log::info(&format!("add-on {name}: already here"));
            continue;
        }
        let zips = items.iter().map(|(part, i)| fetch(&folder, part, i)).collect::<Result<Vec<PathBuf>>>()?;
        addon::add(paths, name, &zips)?;
        for z in zips {
            std::fs::remove_file(z)?;
        }
        done(name, sums)?;
    }
    let _ = std::fs::remove_dir(&folder);
    Ok(())
}

/// The file, checked. What an earlier try got of it is kept.
fn fetch(folder: &Path, name: &str, item: &Item) -> Result<PathBuf> {
    let to = folder.join(format!("{name}-{}", &item.sha256[..12.min(item.sha256.len())]));
    if hash(&to).is_some_and(|h| h == item.sha256) {
        return Ok(to);
    }
    for from in &item.sources {
        log::info(&format!("{name}: downloading from {from}"));
        // (a second time from the start, where the server can't go on from what is there)
        for _ in 0..2 {
            let resumed = to.exists();
            let mut c = Command::new("curl");
            c.args(["-fL", "--proto", "=https", "--proto-redir", "=https", "--retry", "3", "--connect-timeout", "20", "-C", "-"]);
            c.arg(if unsafe { libc::isatty(2) } == 1 { "--progress-bar" } else { "-sS" });
            let got = c.arg("-o").arg(&to).arg("--").arg(from).stdin(Stdio::null()).status()?.success();
            if got && hash(&to).is_some_and(|h| h == item.sha256) {
                return Ok(to);
            }
            if !got && !resumed {
                break; // (kept for the next try)
            }
            if got {
                log::warn(&format!("{name}: not the file it should be"));
            }
            let _ = std::fs::remove_file(&to);
            if !resumed {
                break;
            }
        }
    }
    bail!("{name} could not be downloaded");
}

fn hash(file: &Path) -> Option<String> {
    let out = Command::new("sha256sum").stdin(std::fs::File::open(file).ok()?).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace().next().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list() {
        let i = find("# system x\nsystem 1 abc 0 https://a/ https://b/\nsystem/arm64 2 def 0 https://c/\n", "system").unwrap();
        assert_eq!((i.version, i.sha256, i.sources), ("1", "abc", vec!["https://a/", "https://b/"]));
        assert!(find("addon/nvidia 1 abc 0\n", "addon/nvidia").is_none());
        for name in ["system", "vendor", "addon/webview", "addon/icu70-arm", "addon/houdini", "addon/ndk"] {
            let i = find(LIST, name).unwrap();
            assert!(i.sha256.len() == 64 && i.sources.iter().all(|s| s.starts_with("https://")), "{name}");
        }
    }
}
