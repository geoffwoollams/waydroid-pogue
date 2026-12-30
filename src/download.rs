//! What Android needs, downloaded when the player asks for it, for playing without Pogue.

use crate::container::{log, which};
use crate::paths::{ensure_dir, Paths};
use crate::texts::text;
use crate::newer::{self, Here, World};
use crate::delta::contents_in;
use crate::{addon, container, sys, window};
use anyhow::{bail, Context, Result};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The files of this version, and what each must hash to.
const LIST: &str = include_str!("../downloads_waydroid.txt");
/// The same list as it is today: a file that has moved is found without a new waydroid-pogue.
const ONLINE: &str = "https://raw.githubusercontent.com/geoffwoollams/pogue-data/main/downloads_waydroid.txt";

/// How long a download may be silent: a whole file, and what is only the shorter way to one.
const SILENCE: Duration = Duration::from_secs(60);
const SMALL_SILENCE: Duration = Duration::from_secs(10);
/// (the tests' server has no certificate)
const ONLY: &str = if cfg!(test) { "=http,https" } else { "=https" };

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

/// Today's list, or the built-in one where it can't be had.
fn list() -> String {
    let mut c = Command::new("curl");
    c.args(["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "10", "--max-time", "30", "--max-filesize", "1000000"]);
    let got = c.arg("--").arg(ONLINE).stdin(Stdio::null()).stderr(Stdio::null()).output().ok().filter(|o| o.status.success());
    let online = got.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    if !usable(&online) {
        log::info("today's list of downloads can't be had: going by the one that came with this version");
        return LIST.into();
    }
    let latest = find(&online, &here("system")).map_or("", |i| i.version);
    if number(latest) > number(version()) {
        log::info(&format!("{latest} is out: `waydroid-pogue update` gets it"));
    }
    choose(&online, LIST, &here("system"))
}

/// Both images are in it, with a checksum and an address each.
fn usable(list: &str) -> bool {
    ["system", "vendor"].iter().all(|n| {
        find(list, &here(n)).is_some_and(|i| i.sha256.len() == 64 && i.sha256.bytes().all(|b| b.is_ascii_hexdigit()) && i.sources.iter().all(|s| s.starts_with("https://")))
    })
}

/// The number at the end of a version: waydroid-pogue5
pub fn number(version: &str) -> u32 {
    version.rsplit_once("-pogue").and_then(|(_, n)| n.parse().ok()).unwrap_or(0)
}

/// Today's list where it is for this version. Another version's images may need another runtime: this one's own files stay then,
/// from where today's list has them.
fn choose(online: &str, own: &str, system: &str) -> String {
    let version = |list| find(list, system).map(|i| i.version);
    if version(online) == version(own) {
        return online.into();
    }
    let moved = |l: &str| online.lines().find(|o| o.split_whitespace().next() == l.split_whitespace().next() && o.split_whitespace().nth(2) == l.split_whitespace().nth(2));
    let files = own.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| moved(l).unwrap_or(l));
    files.chain(own.lines().filter(|l| l.starts_with("#contents "))).collect::<Vec<_>>().join("\n")
}

/// Downloads Android and the add-ons this computer needs, and those asked for: "arm" is the translator for its processor.
pub fn run(paths: &Paths, asked: &[String]) -> Result<()> {
    if let Some(home) = &paths.system {
        bail!("this Android uses the one in {}: download it there", home.display());
    }
    if let Some(tool) = ["curl", "xz", "sha256sum"].iter().find(|t| which(t).is_none()) {
        bail!("{tool} is missing: install it first");
    }
    let mut addons: Vec<&str> = vec![];
    let installed = addon::list(paths);
    for a in asked {
        addons.push(match a.as_str() {
            "arm" => addon::translator_for_cpu().context("ARM computers run ARM games without a translator")?,
            _ => bail!("download [arm]"),
        });
    }
    // (a translator that is there is kept up to date too)
    addons.extend(["houdini", "ndk"].iter().filter(|t| installed.iter().any(|a| a == *t)));
    addons.sort();
    addons.dedup();

    let list = list();
    let folder = paths.root.join("downloads");
    ensure_dir(&folder)?;
    let noted = paths.root.join("downloaded.json");
    let mut have: BTreeMap<String, String> = std::fs::read(&noted).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
    let mut done = |name: &str, sha256: String| -> Result<()> {
        have.insert(name.into(), sha256);
        crate::sys::replace_safely(&noted, &serde_json::to_vec_pretty(&have)?)
    };
    let before = std::fs::read(&noted).ok().and_then(|t| serde_json::from_slice::<BTreeMap<String, String>>(&t).ok()).unwrap_or_default();
    // Something from elsewhere is left alone.
    let current = |name: &str, there: bool, sha256: &str| there && before.get(name).is_none_or(|s| s == sha256);

    ensure_dir(&paths.images())?;
    let web = Web::new(&folder);
    for name in ["system", "vendor"] {
        let item = find(&list, &here(name)).with_context(|| format!("no {name} image for this kind of computer yet"))?;
        let image = paths.images().join(format!("{name}.img"));
        if current(name, image.exists() || container::unpacked(paths, &image), item.sha256) {
            log::info(&format!("{name}: already here"));
            continue;
        }
        let new = image.with_extension("new");
        // (one that was unpacked for playing without root may be gone since, and what an earlier try downloaded is gone on with)
        let older = before.get(name).filter(|_| image.is_file() && !place(&folder, name, item.sha256).exists());
        if let (Some(sum), Some(url), Some(inside)) = (older, item.sources.first(), contents_in(&list, item.sha256)) {
            window::step(text("Downloading Android…"));
            if newer::make(&web, name, url, item.sha256, Some(inside), Here::Sum(sum), &|_| Ok(image.clone()), &new)? {
                crate::sys::switch(&new, &image)?;
                done(name, item.sha256.into())?;
                continue;
            }
        }
        let packed = fetch(&folder, name, &item, SILENCE)?;
        log::info(&format!("{name}: unpacking"));
        window::step(text("Unpacking Android…"));
        let status = window::run(Command::new("xz").args(["-dc", "-T0"]).arg(&packed).stdout(std::fs::File::create(&new)?), || ())?;
        if !status.success() {
            bail!("unpacking {} failed", packed.display());
        }
        crate::sys::switch(&new, &image)?;
        std::fs::remove_file(&packed)?;
        done(name, item.sha256.into())?;
    }
    for name in addons {
        let Some(item) = find(&list, &format!("addon/{name}")) else {
            log::info(&format!("add-on {name}: this version has none to download"));
            continue;
        };
        if current(name, installed.iter().any(|a| a == name), item.sha256) {
            log::info(&format!("add-on {name}: already here"));
            continue;
        }
        let zip = fetch(&folder, name, &item, SILENCE)?;
        addon::add(paths, name, &[zip.clone()])?;
        std::fs::remove_file(zip)?;
        done(name, item.sha256.into())?;
    }
    let _ = std::fs::remove_dir(&folder);
    Ok(())
}

/// What newer.rs needs, by way of the same programs.
pub struct Web<'a> {
    folder: &'a Path,
    /// What was asked for already: both images are of the same releases.
    texts: RefCell<BTreeMap<String, Option<String>>>,
    /// It kept a question waiting for too long, and is asked no more.
    slow: Cell<bool>,
}

impl Web<'_> {
    pub fn new(folder: &Path) -> Web<'_> {
        Web { folder, texts: RefCell::default(), slow: Cell::new(false) }
    }
    fn ask(&self, url: &str, within: Duration, how: &[&str]) -> Option<String> {
        if self.slow.get() {
            return None;
        }
        let mut c = Command::new("curl");
        c.args(["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--max-time", &format!("{:.3}", within.as_secs_f64()), "--max-filesize"]);
        c.args(how).arg("--").arg(url).stdin(Stdio::null()).stderr(Stdio::null());
        let out = c.output().ok()?;
        // (28: the time is over)
        self.slow.set(out.status.code() == Some(28));
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl World for Web<'_> {
    fn text(&self, url: &str, within: Duration) -> Option<String> {
        self.texts.borrow_mut().entry(url.into()).or_insert_with(|| self.ask(url, within, &["1000000"])).clone()
    }
    fn size(&self, url: &str, within: Duration) -> Option<u64> {
        self.ask(url, within, &["4294967296", "-I"]).map(|heads| whole_size(&heads)).filter(|n| *n > 0)
    }
    fn file(&self, name: &str, sha256: &str, url: &str) -> Result<PathBuf> {
        let r = fetch(self.folder, name, &Item { version: "", sha256, sources: vec![url] }, SMALL_SILENCE);
        if r.is_err() && !self.stopped() {
            self.slow.set(self.slow.get() || r.as_ref().is_err_and(|e| e.is::<Silent>()));
            let _ = std::fs::remove_file(place(self.folder, name, sha256));
        }
        r
    }
    fn free(&self, folder: &Path) -> u64 {
        sys::free(folder)
    }
    fn stopped(&self) -> bool {
        window::closed()
    }
    fn made(&self, done: u64, of: u64) {
        window::step(text("Unpacking Android…"));
        window::part(done, of);
    }
}

/// Where `file` puts it.
pub fn place(folder: &Path, name: &str, sha256: &str) -> PathBuf {
    folder.join(format!("{name}-{}", &sha256[..12.min(sha256.len())]))
}

/// One file from one place, checked against its checksum.
pub fn file(folder: &Path, name: &str, sha256: &str, from: &str) -> Result<PathBuf> {
    fetch(folder, name, &Item { version: "", sha256, sources: vec![from] }, SILENCE)
}

/// Nothing came any more.
#[derive(Debug)]
struct Silent(String);

impl std::fmt::Display for Silent {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} could not be downloaded: its server went silent", self.0)
    }
}
impl std::error::Error for Silent {}

/// The file, checked. What an earlier try got of it is kept. Given up once nothing came for as long as `silence`.
fn fetch(folder: &Path, name: &str, item: &Item, silence: Duration) -> Result<PathBuf> {
    let mut silent = false;
    let to = place(folder, name, item.sha256);
    if hash(&to).is_some_and(|h| h == item.sha256) {
        return Ok(to);
    }
    for from in &item.sources {
        log::info(&format!("{name}: downloading from {from}"));
        // (a second time from the start, where the server can't go on from what is there)
        for _ in 0..2 {
            let resumed = to.exists();
            let mut c = Command::new("curl");
            c.args(["-fLN", "--proto", ONLY, "--proto-redir", ONLY, "--retry", "3", "--connect-timeout", "20", "-C", "-"]);
            c.arg(if unsafe { libc::isatty(2) } == 1 { "--progress-bar" } else { "-sS" });
            let heads = to.with_extension("heads");
            window::step(if ["system", "vendor"].contains(&name) { text("Downloading Android…") } else { text("Downloading what runs games made for ARM phones…") });
            c.arg("-D").arg(&heads).arg("-o").arg(&to).arg("--").arg(from).stdin(Stdio::null());
            let (mut last, mut since) = ((0, 0), Instant::now());
            let ended = window::run_while(&mut c, || {
                let said = std::fs::read_to_string(&heads).unwrap_or_default();
                let now = (std::fs::metadata(&to).map_or(0, |m| m.len()), said.len());
                window::part(now.0, whole_size(&said));
                if now != last {
                    (last, since) = (now, Instant::now());
                }
                since.elapsed() < silence
            });
            silent = since.elapsed() >= silence;
            let _ = std::fs::remove_file(&heads);
            let ended = ended?;
            let got = ended.success();
            if window::closed() {
                bail!("stopped");
            }
            if got && hash(&to).is_some_and(|h| h == item.sha256) {
                return Ok(to);
            }
            // (18, 56: cut off in the middle)
            if !got && (!resumed || silent || matches!(ended.code(), Some(18 | 56))) {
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
    if silent {
        return Err(Silent(name.into()).into());
    }
    bail!("{name} could not be downloaded");
}

/// How large the whole file is, as the last server that was asked says, or 0. (What is there already isn't sent again.)
fn whole_size(heads: &str) -> u64 {
    let last = heads.rfind("HTTP/").map_or("", |i| &heads[i..]);
    let of = |name: &str| last.lines().find_map(|l| l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim()));
    let range = of("content-range").and_then(|r| r.rsplit_once('/')).map(|(_, all)| all);
    range.or(of("content-length")).and_then(|n| n.parse().ok()).unwrap_or(0)
}

pub fn hash(file: &Path) -> Option<String> {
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
        assert!(find("addon/a 1 abc 0\n", "addon/a").is_none());
        for name in ["system", "vendor", "addon/houdini", "addon/ndk"] {
            let i = find(LIST, name).unwrap();
            assert!(i.sha256.len() == 64 && i.sources.iter().all(|s| s.starts_with("https://")), "{name}");
        }
        assert!(usable(LIST) && !usable("") && !usable("<html>404</html>") && !usable(&LIST.replace("https://", "http://")));
        assert!(number("waydroid-pogue10") > number("waydroid-pogue9") && number("x") == 0);
    }

    #[test]
    fn what_the_list_says_is_in_a_file() {
        let (a, b, c, d) = ("a".repeat(64), "b".repeat(64), "c".repeat(64), "d".repeat(64));
        let plain = format!("system waydroid-pogue5 {a} 0 https://a/s\nvendor waydroid-pogue5 {b} 0 https://a/v\n");
        let with = format!("#contents {a} {c}\n{plain}#contents {b} {d}\n#contents {a} {c}\n");
        assert_eq!((contents_in(&with, &a), contents_in(&with, &b), contents_in(&with, &c), contents_in(&plain, &a)), (Some(c.as_str()), Some(d.as_str()), None, None));
        // it changes nothing else, and stays with the files it is about when today's list is of another version
        let read = |l: &str| ["system", "vendor"].map(|n| find(l, n).map(|i| (i.version.to_string(), i.sha256.to_string(), i.sources[0].to_string())));
        assert!(usable(&with) && read(&with) == read(&plain));
        let newer = format!("#contents {d} {c}\nsystem waydroid-pogue6 {d} 0 https://n/s\nvendor waydroid-pogue6 {b} 0 https://n/v\n#contents {b} {a}\n");
        let l = choose(&newer, &with, "system");
        assert_eq!((contents_in(&l, &a), contents_in(&l, &b), contents_in(&l, &d)), (Some(c.as_str()), Some(d.as_str()), None));
        assert_eq!((find(&l, "system").unwrap().sha256, find(&l, "vendor").unwrap().sources[0]), (a.as_str(), "https://n/v"));
        assert_eq!(contents_in(&choose(&with, &plain, "system"), &a), Some(c.as_str()));
    }

    /// One that takes the connection and says nothing.
    #[test]
    fn a_silent_server_is_asked_once() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (dir, url) = (crate::sys::test_dir("silent"), format!("https://{}/a", l.local_addr().unwrap()));
        let (web, begun) = (Web::new(&dir), std::time::Instant::now());
        assert_eq!(web.text(&url, Duration::from_millis(500)), None);
        assert!(begun.elapsed() >= Duration::from_millis(450) && web.slow.get());
        for _ in 0..3 {
            assert_eq!((web.size(&url, Duration::from_secs(10)), web.text(&format!("{url}b"), Duration::from_secs(10))), (None, None));
        }
        assert!(begun.elapsed() < Duration::from_secs(8));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Serves these bytes at every address: `/half` only half of what is asked for, `/steady` in pieces, and then nothing for `/half`.
    fn server(all: Vec<u8>) -> String {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || for mut s in l.incoming().flatten() {
            let all = all.clone();
            std::thread::spawn(move || {
                let (mut r, mut head) = (BufReader::new(s.try_clone().unwrap()), String::new());
                while r.read_line(&mut head).is_ok_and(|n| n > 2) {}
                let from: usize = head.lines().find_map(|l| l.strip_prefix("Range: bytes=")?.trim_end_matches('-').parse().ok()).unwrap_or(0);
                let (body, range) = (&all[from..], format!("Content-Range: bytes {from}-{}/{}\r\n", all.len() - 1, all.len()));
                let _ = write!(s, "HTTP/1.1 {}\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n", if from > 0 { "206 Partial Content" } else { "200 OK" }, body.len(), if from > 0 { &range } else { "" });
                if head.contains("/half") {
                    let _ = s.write_all(&body[..body.len() / 2]);
                    std::thread::sleep(Duration::from_secs(40));
                } else if head.contains("/cut") {
                    let _ = s.write_all(&body[..body.len() / 2]);
                } else if head.contains("/steady") {
                    for piece in body.chunks(body.len().div_ceil(6)) {
                        let _ = s.write_all(piece);
                        std::thread::sleep(Duration::from_millis(1200));
                    }
                } else {
                    let _ = s.write_all(body);
                }
            });
        });
        base
    }

    /// A server that stops in the middle, and never goes on: it is given up, and what came is there for the next time.
    #[test]
    fn silent_in_the_middle() {
        let all: Vec<u8> = (0..200_000u32).flat_map(|n| n.to_le_bytes()).collect();
        let (dir, base, sum) = (crate::sys::test_dir("stuck"), server(all.clone()), crate::delta::tests::sum(&all));
        let get = |at: &str| fetch(&dir, "x", &Item { version: "", sha256: &sum, sources: vec![&format!("{base}/{at}")] }, Duration::from_secs(2));
        let here = || std::fs::metadata(place(&dir, "x", &sum)).map_or(0, |m| m.len());
        let begun = Instant::now();
        assert!(get("half").unwrap_err().is::<Silent>());
        assert!((2..6).contains(&begun.elapsed().as_secs()) && here() == 400_000);
        // each time some more, also when it is cut off, and in the end all of it
        assert!(get("half").unwrap_err().is::<Silent>() && here() == 600_000);
        assert!(!get("cut").unwrap_err().is::<Silent>() && here() == 700_000);
        assert!(std::fs::read(get("all").unwrap()).unwrap() == all);
        // one that keeps coming may take longer than that
        std::fs::remove_file(place(&dir, "x", &sum)).unwrap();
        let begun = Instant::now();
        assert!(std::fs::read(get("steady").unwrap()).unwrap() == all && begun.elapsed().as_secs() >= 5);
        std::fs::remove_file(place(&dir, "x", &sum)).unwrap();
        // a delta: nothing stays, and its server isn't asked for another one
        let (web, begun) = (Web::new(&dir), Instant::now());
        assert!(web.file("x", &sum, &format!("{base}/half")).is_err() && web.slow.get() && here() == 0);
        assert!((10..16).contains(&begun.elapsed().as_secs()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_files_size_comes_from_the_last_server() {
        let moved = "HTTP/2 302\r\ncontent-length: 0\r\nlocation: https://b/\r\n\r\n";
        assert_eq!(whole_size(moved), 0);
        assert_eq!(whole_size(&format!("{moved}HTTP/2 200\r\nContent-Length: 500\r\n\r\n")), 500);
        assert_eq!(whole_size(&format!("{moved}HTTP/2 206\r\ncontent-length: 100\r\ncontent-range: bytes 400-499/500\r\n\r\n")), 500);
        assert_eq!(whole_size(""), 0);
    }

    #[test]
    fn todays_list() {
        let own = "# own\nsystem waydroid-pogue5 aa 0 https://old/s\nvendor waydroid-pogue5 bb 0 https://old/v\naddon/ndk 1 cc 0 https://old/n\n";
        let source = |list: &str, name: &str| find(list, name).map(|i| (i.sha256.to_string(), i.sources[0].to_string())).unwrap();
        // the same version: all of today's list
        let same = own.replace("https://old/", "https://new/").replace(" cc ", " dd ");
        let l = choose(&same, own, "system");
        assert_eq!((source(&l, "system").1.as_str(), source(&l, "addon/ndk").0.as_str()), ("https://new/s", "dd"));
        // a newer version: this one's files, from where they are now
        let newer = "system waydroid-pogue6 ee 0 https://new/s6\nvendor waydroid-pogue6 bb 0 https://new/v\naddon/ndk 1 cc 0 https://new/n\n";
        let l = choose(newer, own, "system");
        assert_eq!(source(&l, "system"), ("aa".into(), "https://old/s".into()));
        assert_eq!((source(&l, "vendor").1.as_str(), source(&l, "addon/ndk").1.as_str()), ("https://new/v", "https://new/n"));
    }
}
