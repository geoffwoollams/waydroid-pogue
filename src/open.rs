//! Android files opened with a double click.

use crate::paths::{ensure_dir, Session};
use crate::shortcut;
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const APK: &str = "application/vnd.android.package-archive";
const BUNDLE: &str = "application/x-waydroid-pogue-bundle";
const ENTRY: &str = "waydroid-pogue-open.desktop";

/// Bundles of APKs have no type of their own in Linux's list.
const TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/x-waydroid-pogue-bundle">
    <comment>XAPK</comment>
    <sub-class-of type="application/zip"/>
    <glob pattern="*.xapk"/>
    <glob pattern="*.apks"/>
    <glob pattern="*.apkm"/>
  </mime-type>
</mime-info>
"#;

fn files(session: &Session) -> [PathBuf; 2] {
    let data = shortcut::data(session);
    [data.join("applications").join(ENTRY), data.join("mime/packages/waydroid-pogue.xml")]
}

/// Has file managers open them with this program.
pub fn register(session: &Session) -> Result<()> {
    let [entry, types] = files(session);
    let mut command = shortcut::this_program()?;
    command.push("open".into());
    let exec: Vec<String> = command.iter().map(|a| shortcut::argument(a)).collect();
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=waydroid-pogue\nExec={} %f\nIcon=package-x-generic\nTerminal=false\nNoDisplay=true\nMimeType={APK};{BUNDLE};\n",
        shortcut::value(&exec.join(" "))
    );
    for (file, text) in [(&entry, text.as_str()), (&types, TYPES)] {
        ensure_dir(file.parent().unwrap())?;
        std::fs::write(file, text)?;
    }
    update(session);
    quiet(Command::new("xdg-mime").args(["default", ENTRY, APK, BUNDLE]));
    Ok(())
}

pub fn unregister(session: &Session) {
    for f in files(session) {
        let _ = std::fs::remove_file(f);
    }
    update(session);
}

/// The desktop's own lists of types and programs.
fn update(session: &Session) {
    let data = shortcut::data(session);
    quiet(Command::new("update-mime-database").arg(data.join("mime")));
    quiet(Command::new("update-desktop-database").arg(data.join("applications")));
}

/// A message on the desktop, for when there is no terminal to read.
pub fn tell(file: &Path, text: &str) {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    // (its text may hold HTML)
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    quiet(Command::new("notify-send").args(["-a", "waydroid-pogue", "-i", "package-x-generic", "--"]).arg(&*name).arg(text));
}

fn quiet(c: &mut Command) {
    let _ = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}
