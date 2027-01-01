//! waydroid-pogue: runs Android apps for Pogue, on a trimmed Waydroid image that boots in seconds.

mod access;
mod addon;
mod android;
mod apk;
mod backup;
mod bar;
mod bar_draw;
mod binder;
mod cable;
mod container;
mod controllers;
// (the same file as Pogue's, which uses all of it)
#[allow(dead_code)]
mod delta;
mod download;
mod ending;
mod erofs;
mod filter;
mod gpu;
mod icon;
mod icon_draw;
mod menu;
mod midi;
mod newer;
mod notify;
mod onefile;
mod open;
mod pads;
mod packages;
mod paths;
mod program;
mod props;
mod rc;
mod report;
mod sandbox;
mod setup;
mod shared;
mod shell;
mod shortcut;
mod show;
mod sys;
mod texts;
mod update;
mod userns;
mod watcher;
mod window;
mod wire;
mod x11;
mod x11_clipboard;
mod x11_input;

use access::{Level, Private, Settings};
use anyhow::{bail, Context, Result};
use container::Network;
use paths::{Paths, Session};
use show::Asked;
use std::time::{Duration, Instant};

/// What a program that uses this one may ask for in `version --json`: a second Android beside the first (WAYDROID_POGUE_SYSTEM),
/// `launch --with` and `install --from`; `about`, `window`, `icons` and `stop --unused`.
const CAN: [&str; 8] = ["second-home", "with", "install-from", "internet-only", "about", "window", "icons", "stop-unused"];

const USAGE: &str = "usage: waydroid-pogue <command>

  check                     what this machine supports
  download [arm]            download Android and what this computer needs for it (about 460 MB), or newer
                            versions; with arm also what runs ARM-only games
  setup                     (as root, once) add what `check` lists under setup
  start [--no-network | --local-network | --internet-only] [--fullscreen] [--menu]
                            start Android and wait until it is ready. --local-network: nothing on the internet
                            can be reached, only your own network and VPNs
                            --internet-only: only the internet, and nothing else on this computer, in your
                            network or in a VPN that links computers
  stop [--now | --unused]   stop Android. A game that is running is closed first, so that it can save, unless --now
                            --unused: only if no other waydroid-pogue plays or installs with it. Otherwise it stays,
                            and the exit status is 3
  status                    whether Android is running (JSON)
  install                   install waydroid-pogue itself, for you alone and without root: the command, an entry
                            in the menu of programs, a double click on Android files, and all it needs to download
                            In place of a newer one only with --force
  update [--check]          get the newest version, for this file and the installed one, and of Android what has changed.
                            Games and saves stay. --check only says whether there is a newer one
  version [--json]          the version of this one. --json: and what it can do, for programs that use it
  uninstall [--all]         undo that. Games and saves stay, unless --all: then they are deleted, and Android too
  install <file>...         install .apk / .xapk / .apks / .apkm files; prints the new games (JSON).
                            Leaves Android running, as every command but launch and open does: see stop
  install --from <folder> <package>
                            install or update a game with the files another Android of yours has, whose folder
                            that is (see below). Its saves here stay
  uninstall <package>       remove an app and its data
  apps [--refresh]          the installed games with names and icons (JSON). Android isn't
                            started, unless asked to look again (--refresh)
  packages [--json]         a table of what is installed: names, packages, internet access, whether it may use
                            the microphone and the clipboard, sizes, and how much of that is cache. Android isn't started
  list                      installed packages, asked of Android (JSON)
  disablenet [package]      no internet for games, or for one game: it then has no network at all. Kept until changed
  limitnet [package]        only the internet for games, or for one game: see --internet-only
  enablenet [package]       the internet for games again, or for one game. A game's own setting counts for more than
                            the one for all, and the options of start for more than both
  defaultnet <package>      take a game's own setting away again
  enablemic <package>       let a game listen to the microphone. Without this it hears only silence
  disablemic <package>      no longer
  enableclipboard <package> let a game see what you copy elsewhere, and copy something itself. Without this it can do neither
  disableclipboard <package>
                            no longer
  clearcache [package]      delete what a game, or every game, only keeps to be faster. Saves stay
  cleardata <package> [--yes]
                            delete a game's saves and settings, as if it had just been installed. Asks first, unless --yes
  launch <package> [--no-network | --local-network | --internet-only] [--fullscreen] [--menu] [--keep-running]
         [--controller <id>]... [--with <folder>]
                            start Android if needed, run the app, wait until it ends,
                            then stop Android (unless it was already running or --keep-running)
                            The game is in a window; its maximise button makes it full screen.
                            --fullscreen: so from the start. --menu: a menu over the game (pause, volume,
                            screenshot, quit) with View+B, Shift+Esc or the title bar's button, or with the
                            Xbox or PS button while Steam isn't running.
                            --controller: this start has the controller for itself, also while another window is
                            in front, and no other; once for each controller. Without it, the game used last has
                            the controllers. All of an Android has the same: the last launch counts
                            --with: a network cable to another Android of yours, whose folder that is, so that
                            a game there and this one find each other
  controllers               the controllers that are plugged in, with their ids and names (JSON)
  shortcut <package> [--no-network | --local-network | --internet-only] [--fullscreen] [--menu] [--controller <id>]...
                            put the game, with its icon, on the desktop and in its menu
  shortcut --remove <package>
                            take it away again (uninstall does too)
  open <file> [--no-network | --local-network | --internet-only] [--fullscreen] [--menu] [--controller <id>]...
                            start the game in an .apk / .xapk / .apks / .apkm file. It is installed first if it
                            isn't yet, or updated if the file is newer (saves stay); a newer one is kept
  open --register           have a double click on such files do that (--unregister: no longer),
                            and show their own pictures in file managers. (GNOME's needs `setup` for that)
  icon <file> <picture.png> [size]
                            the picture of the game in such a file, without starting Android
  icons [--register | --unregister]
                            only the pictures in file managers. Without an option, how that is (JSON): shown, and
                            setup if GNOME's still needs `setup`
  about <file>              what `open` would do with a file, without doing it (JSON): its package, and the plan:
                            install, update, play, keep (a newer one is installed), or unsigned or other-makers,
                            which can't update the installed one
  window [--class <name>] [--icon <png>]
                            a small window for a program that uses this one. It shows the lines of JSON it is given
                            (title, text, part, buttons), and prints what is pressed, or that it was closed
  backup <package> [file]   the game and its saves in one ZIP file
  restore <file>            install the game from such a file, with the saves in it in place of those here
  licenses                  the licences of waydroid-pogue and everything that comes with it
  report [file]             a text file about this computer and the last start, for asking for help
  shell [command...]        a shell inside Android
  logcat [args...]          Android's log
  purge                     delete all games, their saves and the unpacked images
  addon add <name> <zip>... add (or replace) an add-on from downloaded ZIPs:
                            houdini or ndk (ARM translation)
  addon remove <name>       remove an add-on
  addon list                installed add-ons (JSON)

A second Android beside the first, with games and saves of its own, for two players at one computer: put
WAYDROID_POGUE_HOME=<a new folder> WAYDROID_POGUE_SYSTEM=<the first one's folder> before each command for it.
The first one's is ~/.local/share/waydroid-pogue. Android itself isn't downloaded or unpacked again. To remove the
second: stop, purge, and delete its folder.
";

fn main() {
    // Android's init ignores files that others could write to.
    unsafe { libc::umask(0o022) };
    // Files our caller left open are not for Android: zygote even stops when it finds one.
    const CLOSE_RANGE_CLOEXEC: libc::c_uint = 4;
    unsafe { libc::syscall(libc::SYS_close_range, 3 as libc::c_uint, libc::c_uint::MAX, CLOSE_RANGE_CLOEXEC) };
    // (a file's name can be anything: one that isn't text isn't found, and that is said)
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    match run(&args) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("waydroid-pogue: {e:#}");
            std::process::exit(1);
        }
    }
}

fn here() -> Result<(Session, Paths)> {
    let session = Session::detect()?;
    let paths = Paths::new(&session);
    Ok((session, paths))
}

fn run(args: &[String]) -> Result<i32> {
    let cmd = args.first().map(String::as_str).unwrap_or("help");
    if cmd == "__nsexec" {
        let pid = args.get(1).context("pid")?.parse()?;
        return android::nsexec_main(pid, &args[2..]);
    }
    if cmd == "__bar" {
        return bar::main(&args[1..]);
    }
    if cmd == "__filter" {
        return filter::main(&args[1..]);
    }
    if cmd == "__cable-end" {
        return cable::end_main(&args[1..]);
    }
    if cmd == "__userns" {
        return userns::child_main(&args[1..]);
    }
    if cmd == "__userns-in" {
        return userns::in_main(&args[1..]);
    }
    // (for file managers, some of which run it shut off from all else)
    if cmd == "icon" {
        return icon::main(&args[1..]);
    }
    if cmd == "window" {
        return window::main(&args[1..]);
    }
    // (for `update`, and scripts/release.sh)
    if let ("__one", [_, folder, file]) = (cmd, args) {
        return onefile::pack(folder.as_ref(), file.as_ref()).map(|()| 0);
    }
    if let Some(code) = onefile::before(args)? {
        return Ok(code);
    }
    if sys::is_root() && !matches!(cmd, "setup" | "help" | "--help" | "licenses" | "version" | "--version") {
        bail!("run this as the player, not as root: only setup needs it");
    }
    let (session, paths) = here()?;
    if let Some(home) = &paths.system {
        // (the program's own `install` and `uninstall` come without a file or package)
        let programs = args[1..].iter().all(|a| a.starts_with("--"));
        let changes = matches!(args.get(1).map(String::as_str), Some("add" | "remove"));
        if matches!(cmd, "download" | "update") || cmd == "addon" && changes || matches!(cmd, "install" | "uninstall") && programs {
            bail!("this Android uses the one in {}: do that there, without WAYDROID_POGUE_SYSTEM", home.display());
        }
    }
    match cmd {
        "__cable" => cable::main(&session, &paths, &args[1..]),
        "check" => {
            println!("{}", serde_json::to_string_pretty(&check(&session, &paths))?);
            Ok(0)
        }
        "setup" => {
            setup::run(&session)?;
            Ok(0)
        }
        "__after-setup" => {
            open::after_setup(&session)?;
            Ok(0)
        }
        "addon" => match (args.get(1).map(String::as_str), args.get(2)) {
            (Some("add"), Some(name)) => {
                let files: Vec<std::path::PathBuf> = args[3..].iter().map(Into::into).collect();
                addon::add(&paths, name, &files)?;
                container::log::info(&format!("add-on {name} added; it is used from the next start of Android"));
                Ok(0)
            }
            (Some("remove"), Some(name)) => {
                if !addon::remove(&paths, name)? {
                    container::log::info(&format!("add-on {name} was not there"));
                }
                Ok(0)
            }
            (Some("list"), None) => {
                println!("{}", serde_json::to_string(&addon::list(&paths))?);
                Ok(0)
            }
            _ => bail!("addon add <name> <zip>... | addon remove <name> | addon list"),
        },
        "start" => {
            let t0 = Instant::now();
            let asked = Network::of(args);
            let network = asked.map_or_else(|| Ok(Settings::load(&paths)?.network(None)), Ok::<_, anyhow::Error>)?;
            start(&session, &paths, Some(Wanted { network, asked: asked.is_some() }), Asked::of(args), None)?;
            if asked.is_some() {
                access::asked(&paths, None, true)?;
                access::apply(&paths)?;
            }
            container::log::info(&format!("Android ready in {} ms", t0.elapsed().as_millis()));
            Ok(0)
        }
        "stop" => {
            let unused = if args.iter().any(|a| a == "--unused") {
                let Some(ours) = container::unused(&paths)? else {
                    container::log::info("Android is in use: it stays");
                    return Ok(3);
                };
                Some(ours)
            } else {
                None
            };
            if unused.is_none() && !args.iter().any(|a| a == "--now") {
                if let Some((a, game)) = android::Android::attach(&paths).ok().and_then(|a| a.playing().map(|g| (a, g))) {
                    if let Err(e) = ending::goodbye(&a, &game) {
                        container::log::warn(&format!("{e:#}"));
                    }
                }
            }
            if !container::stop(&paths)? {
                container::log::info("Android was not running");
            }
            Ok(0)
        }
        "purge" => {
            let apps = android::known_apps(&paths).unwrap_or_default();
            container::purge(&session, &paths)?;
            for a in apps {
                shortcut::remove(&session, &paths, &a.package);
            }
            Ok(0)
        }
        "status" => {
            let s = container::running(&paths);
            let booted = s.is_some() && android::Android::attach(&paths).and_then(|a| a.getprop("sys.boot_completed")).map_or(false, |v| v == "1");
            println!("{}", serde_json::json!({ "running": s.is_some(), "ready": booted, "pid": s.map(|s| s.pid) }));
            Ok(0)
        }
        "install" if args[1..].iter().all(|a| a == "--window" || a == "--force") => {
            let has = |o: &str| args.iter().any(|a| a == o);
            program::install(&session, &paths, has("--window"), has("--force"))
        }
        "update" => update::run(&session, &paths, &args[1..]),
        "__updated" => program::updated(&session, &paths),
        "version" if args[1..] == ["--json"] => {
            println!("{}", serde_json::json!({ "version": download::version(), "can": CAN }));
            Ok(0)
        }
        "version" | "--version" => {
            println!("{}", download::version());
            Ok(0)
        }
        "licenses" => {
            onefile::licenses()?;
            Ok(0)
        }
        "install" if args.get(1).is_some_and(|a| a == "--from") => {
            let [_, _, home, package] = args else { bail!("install --from <folder> <package>") };
            let from = Paths::of(home.into(), &session);
            println!("{}", serde_json::to_string_pretty(&install_from(&session, &paths, &from, package)?)?);
            Ok(0)
        }
        "install" => {
            println!("{}", serde_json::to_string_pretty(&install(&session, &paths, &args[1..], true, None)?)?);
            Ok(0)
        }
        "download" => {
            download::run(&paths, &args[1..])?;
            let missing = setup::missing(&session);
            if !missing.is_empty() {
                container::log::info(&format!("one thing left, once: {}", program::setup_command()));
            }
            Ok(0)
        }
        "open" => match args.get(1).map(String::as_str) {
            Some("--register") => {
                open::register(&session, false)?;
                Ok(0)
            }
            Some("--unregister") => {
                open::unregister(&session);
                Ok(0)
            }
            _ => {
                open::run(&session, &paths, &args[1..])?;
                Ok(0)
            }
        },
        "icons" => {
            open::icons(&session, &args[1..])?;
            Ok(0)
        }
        "about" => {
            println!("{}", open::about(&paths, args.get(1).context("about which file?")?.as_ref())?);
            Ok(0)
        }
        "backup" => {
            let package = args.get(1).context("back up which package? `apps` lists them")?;
            let apps = android::known_apps(&paths)?;
            let app = apps.iter().find(|a| a.package == *package).with_context(|| format!("{package} is not installed: `apps` lists what is"))?;
            if android::Android::attach(&paths).is_ok_and(|a| !a.game_pids(package).is_empty()) {
                bail!("{} is running: quit it first", app.label);
            }
            let file = args.get(2).cloned().unwrap_or_else(|| format!("{package} {}.zip", sys::local_time()));
            backup::create(&session, &paths, app, file.as_ref())?;
            println!("{file}");
            Ok(0)
        }
        "restore" => {
            let file = std::path::Path::new(args.get(1).context("restore which file?")?);
            let package = backup::package(file)?;
            let a = start(&session, &paths, None, Asked::default(), None)?;
            a.install_backup(file)?;
            access::guard(&a, &paths, &[&package])?;
            a.force_stop(&package)?;
            backup::put_back(&session, &paths, &package, file)?;
            let mut apps = a.refresh_apps()?;
            apps.retain(|a| a.package == package);
            println!("{}", serde_json::to_string_pretty(&apps)?);
            Ok(0)
        }
        "report" => {
            let file = args.get(1).cloned().unwrap_or_else(|| "waydroid-pogue-report.txt".into());
            std::fs::write(&file, report::text(&session, &paths, &check(&session, &paths))?).with_context(|| format!("writing {file}"))?;
            println!("{file}");
            container::log::info("it names games you have started: look through it before you give it to others");
            Ok(0)
        }
        "apps" => {
            let apps = if args.iter().any(|a| a == "--refresh") {
                start(&session, &paths, None, Asked::default(), None)?.refresh_apps()?
            } else {
                android::known_apps(&paths)?
            };
            println!("{}", serde_json::to_string_pretty(&apps)?);
            Ok(0)
        }
        "uninstall" if args[1..].iter().all(|a| a == "--all") => {
            program::uninstall(&session, &paths, args.len() > 1)?;
            Ok(0)
        }
        "uninstall" => {
            let a = start(&session, &paths, None, Asked::default(), None)?;
            a.uninstall(&session, args.get(1).context("uninstall which package?")?)?;
            // (its user id can be another app's next)
            let mut access = Settings::load(&paths)?;
            if access.forget(&args[1]) {
                access.save(&paths)?;
            }
            access::asked(&paths, Some(&args[1]), false)?;
            access::apply(&paths)?;
            a.refresh_apps()?;
            shortcut::remove(&session, &paths, &args[1]);
            Ok(0)
        }
        "list" => {
            let a = start(&session, &paths, None, Asked::default(), None)?;
            println!("{}", serde_json::to_string_pretty(&a.list()?)?);
            Ok(0)
        }
        "packages" => {
            if let Some(o) = args[1..].iter().find(|o| *o != "--json") {
                bail!("{o} is not an option of packages");
            }
            let all = packages::all(&session, &paths)?;
            if args.len() > 1 {
                println!("{}", serde_json::to_string_pretty(&all)?);
            } else if all.is_empty() {
                container::log::info("nothing is installed");
            } else {
                print!("{}", packages::table(&all, Settings::load(&paths)?.enabled()));
            }
            Ok(0)
        }
        "clearcache" => match &args[1..] {
            [] => packages::clear_cache(&session, &paths, None).map(|_| 0),
            [p] if !p.starts_with("--") => packages::clear_cache(&session, &paths, Some(p)).map(|_| 0),
            _ => bail!("clearcache [package]"),
        },
        "cleardata" => {
            let (options, names): (Vec<&str>, Vec<&str>) = args[1..].iter().map(String::as_str).partition(|a| a.starts_with("--"));
            let ([package], true) = (&names[..], options.iter().all(|o| *o == "--yes")) else { bail!("cleardata <package> [--yes]") };
            packages::clear_data(&session, &paths, package, !options.is_empty())?;
            Ok(0)
        }
        "disablenet" | "limitnet" | "enablenet" | "defaultnet" => {
            internet(&paths, cmd, &args[1..])?;
            Ok(0)
        }
        "enablemic" | "disablemic" => {
            private(&paths, cmd, Private::Microphone, "microphone", &args[1..])?;
            Ok(0)
        }
        "enableclipboard" | "disableclipboard" => {
            private(&paths, cmd, Private::Clipboard, "clipboard", &args[1..])?;
            Ok(0)
        }
        "shortcut" => {
            let given = controllers::asked(args)?;
            let (options, names): (Vec<&str>, Vec<&str>) = controllers::others(&args[1..]).partition(|a| a.starts_with("--"));
            let [package] = names[..] else { bail!("a shortcut for which package? `apps` lists them") };
            android::check_package_name(package)?;
            let files = match options[..] {
                ["--remove"] => shortcut::remove(&session, &paths, package),
                _ => {
                    if let Some(o) = options.iter().find(|o| !Network::OPTIONS.contains(o) && !show::OPTIONS.contains(o)) {
                        bail!("{o} is not an option of shortcut");
                    }
                    let apps = android::known_apps(&paths)?;
                    let app = apps.iter().find(|a| a.package == package);
                    let given = given.iter().flatten().flat_map(|id| ["--controller", id]);
                    let options: Vec<&str> = options.into_iter().chain(given).collect();
                    shortcut::create(&session, &paths, app.with_context(|| format!("{package} is not installed: `apps` lists what is"))?, &options)?
                }
            };
            for f in files {
                println!("{}", f.display());
            }
            Ok(0)
        }
        "controllers" => {
            println!("{}", controllers::list());
            Ok(0)
        }
        "launch" => {
            let pkg = args.get(1).context("launch which package?")?;
            let keep = args.iter().any(|a| a == "--keep-running");
            launch(&session, &paths, pkg, Network::of(args), Asked::of(args), controllers::asked(args)?, cable::asked(args)?, keep)?;
            Ok(0)
        }
        "shell" => {
            let s = container::running(&paths).context("Android is not running")?;
            let mut argv = vec!["/system/bin/sh".to_string()];
            if args.len() > 1 {
                argv.push("-c".into());
                argv.push(args[1..].join(" "));
            }
            android::nsexec_main(s.pid, &argv)
        }
        "logcat" => {
            let s = container::running(&paths).context("Android is not running")?;
            let mut argv = vec!["/system/bin/logcat".to_string()];
            argv.extend(args[1..].iter().cloned());
            android::nsexec_main(s.pid, &argv)
        }
        _ => {
            eprint!("{USAGE}");
            Ok(if cmd == "help" || cmd == "--help" { 0 } else { 2 })
        }
    }
}

/// `disablenet`, `enablenet` and `defaultnet`.
fn internet(paths: &Paths, cmd: &str, args: &[String]) -> Result<()> {
    let package = match args {
        [] if cmd != "defaultnet" => None,
        [p] => Some(p.as_str()),
        [] => bail!("defaultnet for which package? `packages` lists them"),
        _ => bail!("{cmd} takes one package"),
    };
    if let Some(p) = package {
        android::check_package_name(p)?;
        if !packages::installed(paths)?.iter().any(|i| i == p) {
            bail!("{p} is not installed: `packages` lists what is");
        }
    }
    let mut access = Settings::load(paths)?;
    access.set(package, match cmd {
        "enablenet" => Some(Level::Yes),
        "disablenet" => Some(Level::No),
        "limitnet" => Some(Level::Remote),
        _ => None,
    });
    access.save(paths)?;
    container::log::info(&match package {
        Some(p) if access.own(p).is_none() => format!("{p}: internet access as for all games ({})", access.enabled().word()),
        Some(p) => format!("{p}: internet access {}", access.level(p).word()),
        None => format!("internet access {} for all games without a setting of their own", access.enabled().word()),
    });
    access::apply(paths)?;
    if access.network(package) != Network::None && container::running(paths).is_some_and(|s| s.reaches() == Network::None) {
        container::log::info("Android is running without a network: stop it for this to count");
    }
    if access.network(package) == Network::Internet && container::running(paths).is_some_and(|s| s.reaches() == Network::Remote) {
        container::log::info("Android is running with the internet only: stop it for this to count");
    }
    Ok(())
}

/// `enablemic`, `disablemic`, `enableclipboard` and `disableclipboard`.
fn private(paths: &Paths, cmd: &str, what: Private, name: &str, args: &[String]) -> Result<()> {
    let [package] = args else { bail!("{cmd} which package? `packages` lists them") };
    android::check_package_name(package)?;
    if !packages::installed(paths)?.iter().any(|i| i == package) {
        bail!("{package} is not installed: `packages` lists what is");
    }
    let on = cmd.starts_with("enable");
    let mut access = Settings::load(paths)?;
    access.allow(what, package, on);
    access.save(paths)?;
    // (otherwise when it is started)
    if container::running(paths).is_some() {
        access::guard(&android::Android::attach(paths)?, paths, &[package])?;
    }
    container::log::info(&format!("{package}: {name} {}", if on { "enabled" } else { "disabled" }));
    Ok(())
}

/// Installs the files and returns the games that were in them.
fn install(session: &Session, paths: &Paths, files: &[String], older: bool, network: Option<Wanted>) -> Result<Vec<android::App>> {
    let a = start(session, paths, network, Asked::default(), None)?;
    // The clock is the computer's, so this tells which games are the new ones.
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as u64;
    for f in files {
        let t0 = Instant::now();
        a.install(std::path::Path::new(f), older).with_context(|| format!("installing {f}"))?;
        container::log::info(&format!("installed {f} in {} ms", t0.elapsed().as_millis()));
    }
    let mut apps = a.refresh_apps()?;
    apps.retain(|a| a.updated >= since);
    // (the updated ones too: an update can ask for more than the game did before)
    access::guard_others(&a, paths)?;
    access::guard(&a, paths, &apps.iter().map(|a| &a.package).collect::<Vec<_>>())?;
    if apps.is_empty() {
        bail!("installed, but there is nothing in it to play");
    }
    Ok(apps)
}

/// Installs a game's file to play it at once, and says which game it is. The list of games with their names and icons is
/// made meanwhile: nothing here needs it, and what keeps a game from the microphone, the clipboard and the network goes
/// by what is installed. Android::listed waits for the list.
fn install_to_play(session: &Session, paths: &Paths, file: &str, network: Option<Wanted>) -> Result<String> {
    // (a file that can't be read here goes the long way, and Android says what is wrong with it)
    let Ok(apk) = apk::read(std::path::Path::new(file), &paths.root) else {
        return Ok(install(session, paths, &[file.to_owned()], false, network)?[0].package.clone());
    };
    let a = start(session, paths, network, Asked::default(), None)?;
    let t0 = Instant::now();
    a.install(std::path::Path::new(file), false).with_context(|| format!("installing {file}"))?;
    container::log::info(&format!("installed {file} in {} ms", t0.elapsed().as_millis()));
    a.refresh_apps_meanwhile();
    access::guard_others(&a, paths)?;
    access::guard(&a, paths, &[&apk.package])?;
    Ok(apk.package)
}

/// Installs a game as another home has it, or updates it: the same files, and it may do here what it may do there. Its saves
/// stay. Android isn't started if they are all here already.
fn install_from(session: &Session, paths: &Paths, from: &Paths, package: &str) -> Result<Vec<android::App>> {
    android::check_package_name(package)?;
    if paths::real(&from.root) == paths::real(&paths.root) {
        bail!("--from takes another Android's folder, not this one's");
    }
    let files = packages::apks(from, package)?;
    if files.is_empty() {
        bail!("{package} is not installed in {}", from.root.display());
    }
    let mut access = Settings::load(paths)?;
    access.as_in(&Settings::load(from)?, package);
    access.save(paths)?;
    let ours = |apps: Vec<android::App>| apps.into_iter().filter(|a| a.package == package).collect::<Vec<_>>();
    let known = ours(android::known_apps(paths)?);
    let unfinished = std::fs::read_to_string(paths.unfinished()).is_ok_and(|p| p == package);
    if !known.is_empty() && !unfinished && packages::same(&files, &packages::apks(paths, package)?)? {
        container::log::info(&format!("{package}: this version is installed"));
        if container::running(paths).is_some() {
            access::apply(paths)?;
            access::guard(&android::Android::attach(paths)?, paths, &[package])?;
        }
        return Ok(known);
    }
    let a = start(session, paths, None, Asked::default(), None)?;
    std::fs::write(paths.unfinished(), package)?;
    a.install_files(&files).with_context(|| format!("installing {package}"))?;
    let [there, here] = [from.data(), paths.data()];
    userns::run(session, &["copy-obb".as_ref(), there.as_os_str(), here.as_os_str(), package.as_ref()])?;
    let apps = ours(a.refresh_apps()?);
    access::apply(paths)?;
    access::guard(&a, paths, &[package])?;
    std::fs::remove_file(paths.unfinished())?;
    if apps.is_empty() {
        bail!("installed, but there is nothing in it to play");
    }
    Ok(apps)
}

/// Runs a game until it ends. Android stops then, unless it was running before or is to be kept.
fn launch(session: &Session, paths: &Paths, pkg: &str, asked: Option<Network>, show: Asked, given: Option<Vec<String>>, with: Option<std::path::PathBuf>, keep: bool) -> Result<()> {
    if let Some(other) = &with {
        if *other == paths::real(&paths.root) {
            bail!("--with takes the other Android's folder, not this one's");
        }
        if asked == Some(Network::None) {
            bail!("--with and --no-network don't go together: a game without a network has no other Android either");
        }
        if asked == Some(Network::Remote) {
            bail!("--with and --internet-only don't go together: the cable to the other Android is a local network");
        }
        if !other.is_dir() {
            bail!("there is no Android in {}", other.display());
        }
    }
    let was_running = container::running(paths).is_some();
    let t0 = Instant::now();
    ending::expect();
    let play = || -> Result<()> {
        let network = asked.map_or_else(|| Ok(Settings::load(paths)?.network(Some(pkg))), Ok::<_, anyhow::Error>)?;
        let a = start(session, paths, Some(Wanted { network, asked: asked.is_some() }), show, given.as_deref())?;
        access::asked(paths, Some(pkg), asked.is_some())?;
        access::apply(paths)?;
        // (beside the guard, which takes as long: both are done before the game is started)
        let beside = android::Android::of(paths, &a.state);
        let package = pkg.to_owned();
        let prepared = std::thread::spawn(move || beside.prepare(&package));
        let guarded = access::guard(&a, paths, &[pkg]);
        let component = prepared.join().unwrap_or_else(|_| Err(anyhow::anyhow!("the game's start was not prepared")));
        guarded?;
        let component = component?;
        show.note(paths);
        controllers::note(paths, given.as_deref())?;
        cable::take_away(paths);
        cable::before(paths, &a.state, pkg)?;
        if let Some(other) = &with {
            if access::may_reach_local(paths, &a.state, pkg)? {
                // (the game can be played without it)
                cable::lay(paths, other).unwrap_or_else(|e| container::log::warn(&format!("{e:#}")));
            } else {
                container::log::warn(&format!("{pkg} may not use local networks: it gets no cable to the other Android"));
            }
        }
        ending::listen();
        let since = a.launch(pkg, &component)?;
        window::done();
        container::log::info(&format!("{pkg} launched {} ms after the request", t0.elapsed().as_millis()));
        let r = a.wait_game_end(pkg, since);
        container::log::info(&format!("{pkg} ended after {} s", t0.elapsed().as_secs()));
        controllers::free(paths);
        if was_running || keep {
            let _ = a.hide();
            let _ = a.force_stop(pkg);
        }
        r
    };
    let mut r = play();
    while x11::unshared(paths).exists() {
        container::log::info("starting again, drawing another way");
        container::stop(paths)?;
        r = play();
    }
    if !was_running && !keep {
        container::stop_ours(paths)?;
    }
    // (asked to end while it was starting: that isn't an error)
    if ending::asked() { Ok(()) } else { r }
}

/// The network Android is to have. `asked`: on the command line, rather than by the settings.
struct Wanted {
    network: Network,
    asked: bool,
}

/// Starts Android if it is not running, and waits until it is ready. `wanted`: the network it must
/// have, or None when that doesn't matter. `given`: the controllers it has from the start.
fn start(session: &Session, paths: &Paths, wanted: Option<Wanted>, show: Asked, given: Option<&[String]>) -> Result<android::Android> {
    container::in_use(paths)?;
    let was = container::running(paths);
    if let (Some(s), Some(w)) = (&was, &wanted) {
        // (one that has more than the settings allow keeps it from the games that may not: access.rs)
        let kept = match w.network {
            Network::None => true,
            Network::Remote => s.reaches() == Network::Internet && s.marks,
            _ => false,
        };
        if s.reaches() != w.network && (w.asked || !kept) {
            let is = match s.reaches() {
                Network::Internet => "with internet access",
                Network::Remote => "with the internet only",
                Network::Local => "with the local network only",
                Network::None => "without internet access",
            };
            bail!("Android is already running {is}: stop it first");
        }
    }
    let was = was.is_some();
    let network = match wanted {
        Some(w) => w.network,
        None => Settings::load(paths)?.network(None),
    };
    if !was {
        controllers::note(paths, given)?;
    }
    let boot = || {
        container::start(session, paths, network, show.complete())?;
        if let Err(e) = access::apply_starting(paths) {
            if !was {
                container::stop(paths)?;
            }
            return Err(e);
        }
        let a = android::Android::attach(paths)?;
        // (at once when it is ready; another command may have only just started it)
        let t = a.wait_boot(Duration::from_secs(90))?;
        if !paths.settled().exists() {
            a.settle()?;
        }
        if !was {
            access::guard_others(&a, paths)?;
            access::apply(paths)?;
        }
        Ok::<_, anyhow::Error>((a, t))
    };
    let mut booted = boot();
    while booted.is_err() && x11::unshared(paths).exists() {
        container::log::info("starting again, drawing another way");
        container::stop(paths)?;
        booted = boot();
    }
    let (a, t) = booted?;
    if !was {
        container::log::info(&format!("Android booted in {} ms", t.as_millis()));
    }
    Ok(a)
}

fn check(session: &Session, paths: &Paths) -> serde_json::Value {
    let gpu = gpu::detect();
    let images = ["system.img", "vendor.img"].iter().all(|i| {
        let image = paths.images().join(i);
        paths.system.is_none() && image.exists() || container::unpacked(paths, &image)
    });
    serde_json::json!({
        // Not empty: `waydroid-pogue setup` has to run once as root (e.g. through pkexec).
        "setup": setup::missing(session),
        "binderfs": binder::available(),
        "gpu": gpu.as_ref().map(|g| serde_json::json!({ "node": g.render_node, "driver": g.kernel_driver })),
        // Where games would show: "wayland", "x11" or nowhere.
        "display": session.display().map(|d| if d == paths::Display::X11 { "x11" } else { "wayland" }),
        "wayland": session.wayland_socket(),
        "pulse": session.pulse_socket(),
        "pasta": container::which("pasta"),
        "images": images,
        "data": paths.data(),
        // Why Android can't run on this computer at all, if so: "page-size" or "no-32-bit" (both only on ARM).
        "unsupported": setup::unsupported().map(|(code, _)| code),
        // The ARM translator for this CPU (ndk's licence allows AMD CPUs only); none on ARM.
        "translator": addon::translator_for_cpu(),
        "addons": addon::list(paths),
    })
}
