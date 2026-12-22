//! waydroid-pogue: runs Android apps for Pogue, on a trimmed Waydroid image that boots in seconds.

mod addon;
mod android;
mod binder;
mod container;
mod gpu;
mod loopdev;
mod paths;
mod props;
mod sandbox;
mod sys;

use anyhow::{bail, Context, Result};
use paths::{Paths, Session};
use std::time::{Duration, Instant};

const USAGE: &str = "usage: waydroid-pogue <command>

  check                     what this machine supports
  start                     start Android and wait until it is ready
  stop                      stop Android
  status                    whether Android is running (JSON)
  install <file>...         install .apk / .xapk / .apks / .apkm files
  uninstall <package>       remove an app and its data
  list                      installed apps (JSON)
  launch <package> [--keep-running]
                            start Android if needed, run the app, wait until it ends,
                            then stop Android (unless it was already running or --keep-running)
  shell [command...]        a shell inside Android
  logcat [args...]          Android's log
  addon add <name> <zip>... add (or replace) an add-on from downloaded ZIPs:
                            houdini or ndk (ARM translation), webview
  addon remove <name>       remove an add-on
  addon list                installed add-ons (JSON)
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("waydroid-pogue: {e:#}");
            std::process::exit(1);
        }
    }
}

fn run(args: &[String]) -> Result<i32> {
    let cmd = args.first().map(String::as_str).unwrap_or("help");
    if cmd == "__nsexec" {
        let pid = args.get(1).context("pid")?.parse()?;
        return android::nsexec_main(pid, &args[2..]);
    }
    let session = Session::detect()?;
    let paths = Paths::new(&session);
    match cmd {
        "check" => check(&session, &paths),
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
            start(&session, &paths)?;
            container::log::info(&format!("Android ready in {} ms", t0.elapsed().as_millis()));
            Ok(0)
        }
        "stop" => {
            if !container::stop(&paths)? {
                container::log::info("Android was not running");
            }
            Ok(0)
        }
        "status" => {
            let s = container::running(&paths);
            let booted = s.is_some() && android::Android::attach(&paths).and_then(|a| a.getprop("sys.boot_completed")).map_or(false, |v| v == "1");
            println!("{}", serde_json::json!({ "running": s.is_some(), "ready": booted, "pid": s.map(|s| s.pid) }));
            Ok(0)
        }
        "install" => {
            if args.len() < 2 {
                bail!("install what?");
            }
            let a = start(&session, &paths)?;
            for f in &args[1..] {
                let t0 = Instant::now();
                let pkg = a.install(std::path::Path::new(f)).with_context(|| format!("installing {f}"))?;
                container::log::info(&format!("installed {} in {} ms", pkg.as_deref().unwrap_or(f), t0.elapsed().as_millis()));
            }
            Ok(0)
        }
        "uninstall" => {
            let a = start(&session, &paths)?;
            a.uninstall(args.get(1).context("uninstall which package?")?)?;
            Ok(0)
        }
        "list" => {
            let a = start(&session, &paths)?;
            println!("{}", serde_json::to_string_pretty(&a.list()?)?);
            Ok(0)
        }
        "launch" => {
            let pkg = args.get(1).context("launch which package?")?;
            let keep = args.iter().any(|a| a == "--keep-running");
            let was_running = container::running(&paths).is_some();
            let t0 = Instant::now();
            let r = (|| -> Result<()> {
                let a = start(&session, &paths)?;
                let since = a.launch(pkg)?;
                container::log::info(&format!("{pkg} launched {} ms after the request", t0.elapsed().as_millis()));
                let r = a.wait_game_end(pkg, since);
                container::log::info(&format!("{pkg} ended after {} s", t0.elapsed().as_secs()));
                if was_running || keep {
                    let _ = a.hide();
                    let _ = a.force_stop(pkg);
                }
                r
            })();
            if !was_running && !keep {
                container::stop(&paths)?;
            }
            r?;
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

/// Starts Android if it is not running, and waits until it is ready.
fn start(session: &Session, paths: &Paths) -> Result<android::Android> {
    let was = container::running(paths).is_some();
    container::start(session, paths)?;
    let a = android::Android::attach(paths)?;
    if !was {
        let t = a.wait_boot(Duration::from_secs(90))?;
        container::log::info(&format!("Android booted in {} ms", t.as_millis()));
    }
    Ok(a)
}

fn check(session: &Session, paths: &Paths) -> Result<i32> {
    let binder = std::fs::read_to_string("/proc/filesystems").map_or(false, |s| s.contains("binder"))
        || std::path::Path::new(&format!("/lib/modules/{}", uname_release())).exists();
    let gpu = gpu::detect();
    let report = serde_json::json!({
        "root": sys::is_root(),
        "binderfs": binder,
        "gpu": gpu.as_ref().map(|g| serde_json::json!({ "node": g.render_node, "driver": g.kernel_driver })),
        "wayland": session.wayland_socket(),
        "pulse": session.pulse_socket(),
        "pasta": container::which("pasta"),
        "images": paths.images().join("system.img").exists() && paths.images().join("vendor.img").exists(),
        "data": paths.data(),
        // The ARM translator for this CPU (ndk's licence allows AMD CPUs only).
        "translator": addon::translator_for_cpu(),
        "addons": addon::list(paths),
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(0)
}

fn uname_release() -> String {
    let mut u: libc::utsname = unsafe { std::mem::zeroed() };
    unsafe { libc::uname(&mut u) };
    unsafe { std::ffi::CStr::from_ptr(u.release.as_ptr()) }.to_string_lossy().into_owned()
}
