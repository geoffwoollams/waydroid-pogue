//! Android files opened as programs are: with a double click the game in the file starts, and is installed or updated first where
//! that is needed.

use crate::access::Settings;
use crate::apk::{self, Apk};
use crate::paths::{ensure_dir, Paths, Session};
use crate::show::Asked;
use crate::texts::{text, with};
use crate::{android, container, ending, program, shortcut, window, Wanted};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const APK: &str = "application/vnd.android.package-archive";
const BUNDLE: &str = "application/x-waydroid-pogue-bundle";
const ENTRY: &str = "waydroid-pogue-open.desktop";
const ICON: &str = include_str!("../.github/waydroid-pogue.svg");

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

/// What a file manager asks for the picture of one of these files. (Bundles have types of Pogue's where that is installed.)
fn thumbnailer(program: &str) -> String {
    let (word, plain) = (shortcut::value(&shortcut::argument(program)), shortcut::value(program));
    format!("[Thumbnailer Entry]\nTryExec={plain}\nExec={word} icon %i %o %s\nMimeType={APK};{BUNDLE};application/x-xapk;application/x-apks;application/x-apkm;\n")
}

fn files(session: &Session) -> [PathBuf; 4] {
    let data = shortcut::data(session);
    [data.join("thumbnailers/waydroid-pogue.thumbnailer"), data.join("applications").join(ENTRY), data.join("mime/packages/waydroid-pogue.xml"), data.join("icons/hicolor/scalable/apps/waydroid-pogue.svg")]
}

// ---------------------------------------------------------------------------------------
// Opening one

#[derive(Debug, PartialEq)]
enum Plan {
    Install,
    Update,
    Run,
    /// The one that is installed is newer.
    Keep,
}

/// `whole`: nothing of the installed one is missing.
fn plan(new: &Apk, old: Option<&Apk>, whole: bool) -> Result<Plan> {
    let Some(old) = old else { return Ok(Plan::Install) };
    if !new.signed() {
        bail!(text("This file isn't signed, so Android can't tell whether it belongs to the game that is installed. Nothing was changed."));
    }
    if old.signed() && !new.same_makers(old) {
        bail!(others(&new.package));
    }
    Ok(match new.version.cmp(&old.version) {
        std::cmp::Ordering::Greater => Plan::Update,
        std::cmp::Ordering::Equal if !whole => Plan::Update,
        std::cmp::Ordering::Equal => Plan::Run,
        std::cmp::Ordering::Less => Plan::Keep,
    })
}

fn others(package: &str) -> String {
    let places = [("remove", format!("waydroid-pogue uninstall {package}")), ("backup", format!("waydroid-pogue backup {package}"))];
    let places: Vec<_> = places.iter().map(|(n, v)| (*n, v.as_str())).collect();
    with("This game is installed already, from somebody else: the file has a different signature, so it can't update that one. Nothing was changed.\n\nTo play this file's game, first remove the installed one, and its saves with it, in a terminal:\n{remove}\n\nTo keep a copy of it before that:\n{backup}", &places)
}

/// What Android's reasons mean. Its own words where it is none of these.
fn explain(e: &str) -> String {
    let has = |s: &str| e.contains(s);
    if has("INSTALL_FAILED_NO_MATCHING_ABIS") {
        text("This game isn't made for this kind of processor. If it is for ARM phones, write this in a terminal and open it again: waydroid-pogue download arm")
    } else if has("INSTALL_FAILED_OLDER_SDK") {
        text("This game needs a newer Android than Android 13.")
    } else if has("INSTALL_FAILED_MISSING_SPLIT") {
        text("This file is only a part of the game: use its .xapk, .apks or .apkm file.")
    } else if has("INSTALL_FAILED_INSUFFICIENT_STORAGE") {
        text("There isn't enough room on the disk.")
    } else if has("INSTALL_PARSE_FAILED") {
        text("The file is damaged, or isn't an Android game.")
    } else if has("the game crashed") {
        text("The game crashed.")
    } else {
        e.to_string()
    }
}

/// `about`: what opening a file would do, for programs that use this one. The words are fixed.
pub fn about(paths: &Paths, file: &Path) -> Result<serde_json::Value> {
    if !file.is_file() {
        bail!("{} isn't there", file.display());
    }
    let (package, word) = match apk::read(file, &paths.root) {
        Ok(new) => {
            let word = word(&new, apk::installed(paths, &new.package).as_ref(), whole(paths, &new.package));
            (new.package, word)
        }
        // (Android may make more of it)
        Err(e) => {
            container::log::info(&format!("{}: {e:#}", file.display()));
            (String::new(), "install")
        }
    };
    Ok(serde_json::json!({ "package": package, "plan": word }))
}

fn word(new: &Apk, old: Option<&Apk>, whole: bool) -> &'static str {
    match plan(new, old, whole) {
        Ok(Plan::Install) => "install",
        Ok(Plan::Update) => "update",
        Ok(Plan::Run) => "play",
        Ok(Plan::Keep) => "keep",
        Err(_) if !new.signed() => "unsigned",
        Err(_) => "other-makers",
    }
}

fn whole(paths: &Paths, package: &str) -> bool {
    std::fs::read_to_string(paths.unfinished()).map_or(true, |p| p != package)
}

/// `open` with what follows it. Without a file, as from the menu of programs, the player chooses one.
pub fn run(session: &Session, paths: &Paths, args: &[String]) -> Result<()> {
    let desktop = unsafe { libc::isatty(2) } != 1;
    let file = match crate::controllers::others(args).find(|a| !a.starts_with("--")) {
        Some(f) => PathBuf::from(f),
        None if desktop => match choose(session) {
            Some(f) => f,
            None => return Ok(()),
        },
        None => bail!("open which file?"),
    };
    let was_running = container::running(paths).is_some();
    let r = play(session, paths, &file, args, desktop);
    if !was_running {
        let _ = container::stop_ours(paths);
    }
    // (stopped by the player: nothing went wrong)
    let r = if ending::asked() || window::closed() { Ok(()) } else { r };
    if let Err(e) = &r {
        let why = explain(&format!("{e:#}"));
        if desktop && !((window::open(&name(&file))) && window::message(why.clone())) {
            tell(&file, &why);
        }
    }
    window::done();
    r
}

fn name(file: &Path) -> String {
    file.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn play(session: &Session, paths: &Paths, file: &Path, args: &[String], desktop: bool) -> Result<()> {
    if !file.is_file() {
        bail!(with("{file} isn't there.", &[("file", &file.to_string_lossy())]));
    }
    if !program::ready(session, paths, desktop)? {
        return Ok(());
    }
    let (package, plan) = match apk::read(file, &paths.root) {
        Ok(new) => {
            let plan = plan(&new, apk::installed(paths, &new.package).as_ref(), whole(paths, &new.package))?;
            (new.package, plan)
        }
        // Android may make more of it. (It doesn't put an older one in place of a newer.)
        Err(e) => {
            container::log::info(&format!("{}: {e:#}", file.display()));
            (String::new(), Plan::Install)
        }
    };
    let label = |package: &str| android::known_apps(paths).unwrap_or_default().into_iter().find(|a| a.package == package).map(|a| a.label);
    let title = label(&package).unwrap_or_else(|| name(file));
    let first = !["system.img", "vendor.img"].iter().all(|i| container::unpacked(paths, &paths.images().join(i)));
    // (the game's own window comes soon enough where nothing has to be done first)
    let working = matches!(plan, Plan::Install | Plan::Update) || first;
    if desktop && !(working && window::open(&title)) {
        tell(file, &if plan == Plan::Keep { with("A newer version of {game} is installed: that one starts.", &[("game", &title)]) } else { String::new() });
    }
    let asked = container::Network::of(args);
    let given = crate::controllers::asked(args)?;
    let network = match asked {
        Some(n) => n,
        None => Settings::load(paths)?.network(Some(package.as_str()).filter(|p| !p.is_empty())),
    };
    // (being asked to end stops Android from here on)
    ending::expect();
    let package = match plan {
        Plan::Install | Plan::Update => {
            window::step(if plan == Plan::Install { text("Installing the game…") } else { text("Updating the game. Its saves stay…") });
            let installed = crate::install_to_play(session, paths, &file.to_string_lossy(), Some(Wanted { network, asked: asked.is_some() }));
            match installed {
                Ok(package) => package,
                Err(e) if format!("{e:#}").contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE") => bail!(others(&package)),
                Err(e) => return Err(e),
            }
        }
        Plan::Run => {
            container::log::info(&format!("{package}: this version is installed"));
            package
        }
        Plan::Keep => {
            container::log::info(&format!("{package}: a newer version is installed, and stays"));
            package
        }
    };
    if ending::asked() {
        let _ = android::Android::listed();
        return Ok(());
    }
    window::step(with("Starting {game}…", &[("game", &label(&package).unwrap_or(title))]));
    let played = crate::launch(session, paths, &package, asked, Asked::of(args), given, None, false);
    // (when the game never got as far as needing it: the list is whole before this program ends)
    let _ = android::Android::listed();
    played
}

pub fn how() -> String {
    text("Double-click an Android game (.apk, .xapk, .apks or .apkm) where your files are, and it starts.")
}

/// Asks for a file with the desktop's own window for that.
fn choose(session: &Session) -> Option<PathBuf> {
    let kinds = "*.apk *.xapk *.apks *.apkm";
    let title = text("Choose an Android game");
    let mut zenity = Command::new("zenity");
    zenity.args(["--file-selection", "--title", &title, "--file-filter", &format!("APK | {kinds}")]);
    let mut kdialog = Command::new("kdialog");
    kdialog.args(["--title", &title, "--getopenfilename", &session.home.to_string_lossy(), &format!("APK ({kinds})")]);
    let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.contains("KDE"));
    for c in if kde { [&mut kdialog, &mut zenity] } else { [&mut zenity, &mut kdialog] } {
        if let Ok(out) = c.current_dir(&session.home).stdin(Stdio::null()).stderr(Stdio::null()).output() {
            let said = String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string();
            return Some(PathBuf::from(said)).filter(|p| p.is_absolute());
        }
    }
    let how = how();
    if !(window::open("waydroid-pogue") && window::message(how.clone())) {
        tell(Path::new("waydroid-pogue"), &how);
    }
    window::done();
    None
}

// ---------------------------------------------------------------------------------------
// The double click

/// Has file managers open them with this program. Once it is installed, its entry is in the menu of programs too.
/// `again`: after an update, when the player may have another program open them by now, which stays so.
pub fn register(session: &Session, again: bool) -> Result<()> {
    let [pictures, entry, types, icon] = files(session);
    let mut command = shortcut::this_program()?;
    command.push("open".into());
    let exec: Vec<String> = command.iter().map(|a| shortcut::argument(a)).collect();
    let shown = program::is_installed(session);
    let about = if shown { "Icon=waydroid-pogue\nComment=Android games\nCategories=Game;\n" } else { "Icon=package-x-generic\nNoDisplay=true\n" };
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=waydroid-pogue\nExec={} %f\n{about}Terminal=false\nMimeType={APK};{BUNDLE};\n",
        shortcut::value(&exec.join(" "))
    );
    draw_pictures(session, &pictures)?;
    for (file, text) in [(&entry, text.as_str()), (&types, TYPES), (&icon, ICON)].iter().take(if shown { 3 } else { 2 }) {
        ensure_dir(file.parent().unwrap())?;
        std::fs::write(file, text)?;
    }
    update(session);
    let list = std::fs::read_to_string(shortcut::config(session).join("mimeapps.list")).unwrap_or_default();
    let kinds: Vec<&str> = [APK, BUNDLE].into_iter().filter(|k| !again || opened_by(&list, k).is_none_or(|by| by == ENTRY)).collect();
    if !kinds.is_empty() {
        quiet(Command::new("xdg-mime").args(["default", ENTRY]).args(kinds));
    }
    Ok(())
}

/// What opens a type of file in the player's list.
fn opened_by<'a>(list: &'a str, kind: &str) -> Option<&'a str> {
    let defaults = list.lines().skip_while(|l| l.trim() != "[Default Applications]").skip(1).take_while(|l| !l.starts_with('['));
    let by = defaults.filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == kind)?.1;
    by.split(';').map(str::trim).find(|b| !b.is_empty())
}

/// `icons`: the pictures alone, for programs that open the files themselves.
pub fn icons(session: &Session, args: &[String]) -> Result<()> {
    let [entry, ..] = files(session);
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => {
            let drawn_by = std::fs::read_to_string(&entry).ok().and_then(|t| drawn_by(&t));
            let shown = drawn_by.is_some_and(|p| p.is_file() && crate::setup::copy().is_none_or(|c| c == p));
            println!("{}", serde_json::json!({ "shown": shown, "setup": crate::setup::copy_wanted() }));
        }
        ["--register"] => draw_pictures(session, &entry)?,
        ["--unregister"] => no_pictures(session, &entry),
        _ => bail!("icons [--register | --unregister]"),
    }
    Ok(())
}

/// The program a thumbnailer's entry names.
fn drawn_by(entry: &str) -> Option<PathBuf> {
    entry.lines().find_map(|l| l.strip_prefix("TryExec=")).map(PathBuf::from)
}

/// This program draws them no longer. Pogue's or the installed one does where that is there.
fn no_pictures(session: &Session, entry: &Path) {
    let _ = std::fs::remove_file(entry);
    let own = std::env::current_exe().ok();
    // (Pogue's stays when Pogue itself is removed)
    let pogues = program::pogues_own(session).filter(|_| shortcut::data(session).join("applications/pogue-android.desktop").exists());
    let installed = Some(program::installed_at(session)).filter(|_| files(session)[1].exists());
    for other in [installed, pogues].into_iter().flatten().filter(|p| p.is_file() && own.as_ref() != Some(p)) {
        quiet(Command::new(other).args(["icons", "--register"]));
        if entry.exists() {
            return;
        }
    }
}

/// Tells file managers what draws the pictures: this program, or the copy that `setup` made where GNOME's can reach it.
fn draw_pictures(session: &Session, entry: &Path) -> Result<()> {
    let own = std::env::current_exe()?;
    let copy = crate::setup::copy();
    let program = copy.as_ref().unwrap_or(&own);
    let text = thumbnailer(program.to_str().context("the program's path is not text")?);
    if std::fs::read_to_string(entry).is_ok_and(|t| t == text) {
        return Ok(());
    }
    ensure_dir(entry.parent().unwrap())?;
    std::fs::write(entry, text)?;
    forget_failed(session);
    Ok(())
}

/// After `setup`: only where games are opened with this program, or have pictures, already.
pub fn after_setup(session: &Session) -> Result<()> {
    let [pictures, entry, ..] = files(session);
    if entry.exists() || pictures.exists() { draw_pictures(session, &pictures) } else { Ok(()) }
}

/// File managers don't try a file again that had no picture once. This removes their notes about games.
fn forget_failed(session: &Session) {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or(session.home.join(".cache"));
    let folders = std::fs::read_dir(cache.join("thumbnails/fail")).into_iter().flatten().flatten();
    for note in folders.filter_map(|f| std::fs::read_dir(f.path()).ok()).flatten().flatten() {
        let small = note.metadata().is_ok_and(|m| m.is_file() && m.len() < 64 << 10);
        if small && std::fs::read(note.path()).is_ok_and(|b| of_a_game(&b)) {
            let _ = std::fs::remove_file(note.path());
        }
    }
}

/// Whether a file manager's note, a PNG with the file's address in it, is about a game.
fn of_a_game(note: &[u8]) -> bool {
    const ADDRESS: &[u8] = b"tEXtThumb::URI\0";
    let Some(at) = note.windows(ADDRESS.len()).position(|w| w == ADDRESS) else { return false };
    let long = at.checked_sub(4).and_then(|l| Some(u32::from_be_bytes(note.get(l..at)?.try_into().ok()?) as usize));
    let address = long.and_then(|l| note.get(at + ADDRESS.len()..at.checked_add(4)?.checked_add(l)?)).unwrap_or_default().to_ascii_lowercase();
    [".apk", ".xapk", ".apks", ".apkm"].iter().any(|e| address.ends_with(e.as_bytes()))
}

pub fn unregister(session: &Session) {
    let [pictures, others @ ..] = files(session);
    for f in others {
        let _ = std::fs::remove_file(f);
    }
    no_pictures(session, &pictures);
    let list = shortcut::config(session).join("mimeapps.list");
    if let Some(without) = std::fs::read_to_string(&list).ok().and_then(|t| without_us(&t)) {
        let _ = crate::sys::replace(&list, without.as_bytes());
    }
    update(session);
}

/// The player's list of what opens what, without this program. None: it isn't in there.
fn without_us(list: &str) -> Option<String> {
    let mut out = String::new();
    for line in list.lines() {
        match line.split_once('=').filter(|(_, v)| v.split(';').any(|p| p == ENTRY)) {
            Some((kind, programs)) => {
                let others: Vec<&str> = programs.split(';').filter(|p| !p.is_empty() && *p != ENTRY).collect();
                if !others.is_empty() {
                    out += &format!("{kind}={};\n", others.join(";"));
                }
            }
            None => out += &format!("{line}\n"),
        }
    }
    list.contains(ENTRY).then_some(out)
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
    let icon = if name.ends_with("waydroid-pogue") { "waydroid-pogue" } else { "package-x-generic" };
    quiet(Command::new("notify-send").args(["-a", "waydroid-pogue", "-i", icon, "--"]).arg(&*name).arg(text));
}

fn quiet(c: &mut Command) {
    let _ = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> Apk {
        let dir = crate::sys::test_dir(&format!("open-{name}"));
        let apk = apk::read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/open/files").join(name), &dir).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(apk.package, "io.pogue.opentest");
        apk
    }

    #[test]
    fn a_file_is_compared_with_what_is_installed() {
        let [v1, v2, v3] = ["v1.apk", "v2.apk", "v3.apk"].map(file);
        assert_eq!((v1.version, v2.version, v3.version), (1, 2, 3));
        let plan = |new: &Apk, old: &Apk| plan(new, Some(old), true);
        assert_eq!(super::plan(&v2, None, true).unwrap(), Plan::Install);
        assert_eq!(plan(&v3, &v2).unwrap(), Plan::Update);
        assert_eq!(plan(&v2, &v2).unwrap(), Plan::Run);
        assert_eq!(plan(&v1, &v2).unwrap(), Plan::Keep);
        // not all of it was there the last time
        assert_eq!(super::plan(&v2, Some(&v2), false).unwrap(), Plan::Update);
        assert_eq!(super::plan(&v1, Some(&v2), false).unwrap(), Plan::Keep);
    }

    #[test]
    fn signatures_of_every_kind() {
        let (v1, v2, other) = (file("v1.apk"), file("v2.apk"), file("v2-other.apk"));
        for same in ["v2-jar.apk", "v2-scheme2.apk", "v2.apks"].map(file) {
            assert_eq!(same.version, 2);
            assert_eq!(plan(&same, Some(&v2), true).unwrap(), Plan::Run);
            assert_eq!(plan(&v2, Some(&same), true).unwrap(), Plan::Run);
            assert!(plan(&same, Some(&other), true).is_err());
        }
        // from somebody else, whatever its version
        for (new, old) in [(&other, &v1), (&other, &v2), (&v1, &other), (&v2, &other)] {
            let why = plan(new, Some(old), true).unwrap_err().to_string();
            assert!(why.contains("different signature") && why.contains("waydroid-pogue uninstall io.pogue.opentest"));
        }
        // its makers have a new key, and say so with the old one
        assert_eq!(plan(&file("v3-rotated.apk"), Some(&v2), true).unwrap(), Plan::Update);
        let unsigned = file("v2-unsigned.apk");
        assert!(!unsigned.signed() && plan(&unsigned, Some(&v1), true).is_err());
        assert_eq!(plan(&unsigned, None, true).unwrap(), Plan::Install);
    }

    #[test]
    fn the_installed_game_is_found() {
        let dir = crate::sys::test_dir("open-installed");
        let paths = Paths { root: dir.clone(), run: dir.join("run"), system: None };
        assert!(apk::installed(&paths, "io.pogue.opentest").is_none());
        for (folder, name) in [("~~a==/io.pogue.opentest-b==", "v2.apk"), ("~~c==/io.pogue.opentest2-d==", "v3.apk")] {
            let to = paths.data().join("app").join(folder);
            std::fs::create_dir_all(&to).unwrap();
            std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/open/files").join(name), to.join("base.apk")).unwrap();
        }
        assert_eq!(apk::installed(&paths, "io.pogue.opentest").unwrap().version, 2);
        // (a file that says it is another's)
        assert!(apk::installed(&paths, "io.pogue.opentest2").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn damaged_files_are_no_games() {
        let dir = crate::sys::test_dir("open-damaged");
        let whole = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/open/files/v2.apk")).unwrap();
        let bad = dir.join("bad.apk");
        for len in (0..whole.len()).step_by(97) {
            std::fs::write(&bad, &whole[..len]).unwrap();
            assert!(apk::read(&bad, &dir).is_err());
        }
        for at in (0..whole.len()).step_by(5) {
            let mut other = whole.clone();
            other[at] ^= 0xff;
            std::fs::write(&bad, other).unwrap();
            let _ = apk::read(&bad, &dir); // (it only has to end)
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn file_managers_are_told_who_draws() {
        let t = thumbnailer("/home/a player/$x 100%/waydroid-pogue");
        assert!(t.contains("\nTryExec=/home/a player/$x 100%/waydroid-pogue\n"));
        assert!(t.contains("\nExec=\"/home/a player/\\\\$x 100%%/waydroid-pogue\" icon %i %o %s\n"));
    }

    #[test]
    fn notes_about_games() {
        let note = |address: &str| {
            let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
            b.extend((address.len() as u32 + 11).to_be_bytes());
            b.extend(format!("tEXtThumb::URI\0{address}").bytes());
            b.extend([0; 4]);
            b
        };
        assert!(of_a_game(&note("file:///home/player/A%20game.APK")));
        assert!(!of_a_game(&note("file:///home/player/film.mkv")));
        assert!(!of_a_game(&note("file:///home/player/a.apk")[..30]));
        assert!(!of_a_game(b"tEXtThumb::URI\0"));
    }

    #[test]
    fn words_for_other_programs() {
        let [v1, v2, v3, other, unsigned] = ["v1.apk", "v2.apk", "v3.apk", "v2-other.apk", "v2-unsigned.apk"].map(file);
        assert_eq!(word(&v2, None, true), "install");
        for (new, says) in [(&v1, "keep"), (&v2, "play"), (&v3, "update"), (&other, "other-makers"), (&unsigned, "unsigned")] {
            assert_eq!(word(new, Some(&v2), true), says);
        }
        assert_eq!(word(&v2, Some(&v2), false), "update");
    }

    #[test]
    fn who_draws_and_who_opens() {
        assert_eq!(drawn_by(&thumbnailer("/home/a player/waydroid-pogue")), Some("/home/a player/waydroid-pogue".into()));
        assert_eq!(drawn_by("[Thumbnailer Entry]\n"), None);
        let list = |by: &str| format!("[Added Associations]\n{APK}=pogue-android.desktop;\n[Default Applications]\n{APK}={by};\n");
        assert_eq!(opened_by(&list(" ;other.desktop;b.desktop"), APK), Some("other.desktop"));
        assert_eq!((opened_by(&list(ENTRY), APK), opened_by(&list(ENTRY), BUNDLE), opened_by("", APK)), (Some(ENTRY), None, None));
    }

    #[test]
    fn the_list_of_what_opens_what() {
        let list = format!("[Default Applications]\ntext/plain=a.desktop\n{APK}={ENTRY}\n{BUNDLE}=b.desktop;{ENTRY};\n");
        assert_eq!(without_us(&list).unwrap(), format!("[Default Applications]\ntext/plain=a.desktop\n{BUNDLE}=b.desktop;\n"));
        assert_eq!(without_us("[Default Applications]\n"), None);
    }
}
