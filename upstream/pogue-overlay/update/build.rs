//! Compiles pogue_update.c with the C compiler that Rust links with: CC (or CC_<target>), else cc, or <arch>-linux-gnu-gcc.
use std::{env, path::PathBuf, process::Command};

fn main() {
    let var = |name: &str| env::var(name).ok().filter(|v| !v.is_empty());
    let (target, host, out) = (var("TARGET").unwrap(), var("HOST").unwrap(), PathBuf::from(var("OUT_DIR").unwrap()));
    let named = format!("CC_{}", target.replace('-', "_"));
    println!("cargo::rerun-if-env-changed={named}");
    println!("cargo::rerun-if-env-changed=CC");
    println!("cargo::rerun-if-changed=pogue_update.c");
    println!("cargo::rerun-if-changed=pogue_update.h");
    println!("cargo::rerun-if-changed=zstddeclib.c");
    println!("cargo::rerun-if-changed=tweetnacl.c");
    println!("cargo::rerun-if-changed=tweetnacl.h");
    let (arch, same) = (target.split('-').next().unwrap(), target.split('-').next() == host.split('-').next());
    let compiler = var(&named).or_else(|| var("CC").filter(|_| same)).unwrap_or(if same { "cc".into() } else { format!("{arch}-linux-gnu-gcc") });
    let mut command = Command::new(&compiler);
    command.args(["-std=c11", "-O2", "-g1", "-fPIC", "-ffunction-sections", "-Wall"]);
    let object = out.join("pogue_update.o");
    assert!(command.arg("-c").arg("pogue_update.c").arg("-o").arg(&object).status().is_ok_and(|s| s.success()), "{compiler} doesn't compile pogue_update.c");
    // (an archive of the one file: rustc wants a library)
    let library = out.join("libpogue_update.a");
    let _ = std::fs::remove_file(&library);
    let archiver = if same { "ar".into() } else { format!("{arch}-linux-gnu-ar") };
    assert!(Command::new(&archiver).arg("crs").arg(&library).arg(&object).status().is_ok_and(|s| s.success()), "{archiver} doesn't work");
    println!("cargo::rustc-link-search=native={}", out.display());
    println!("cargo::rustc-link-lib=static=pogue_update");
}
