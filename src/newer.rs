//! What is newer, made from the older one that is here by the small files its releases have for that (delta.rs). Where that can't
//! be done, for whatever reason, all of it is downloaded as ever: the log says why, and nothing else does.

use crate::container::log;
use crate::delta::{self, Address, Contents, Delta, Not};
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const OWNER: &str = "https://github.com/geoffwoollams/";
const SUMS: &str = "SHA256SUMS";
/// What stays free on the disk.
const FREE: u64 = 64 << 20;

/// How long all questions about one file may take together.
const PATIENCE: Duration = Duration::from_secs(10);

/// The internet, the disk, and the player who may have had enough.
pub trait World {
    /// A small text, if it is there and comes within that time.
    fn text(&self, url: &str, within: Duration) -> Option<String>;
    fn size(&self, url: &str, within: Duration) -> Option<u64>;
    /// A file, compared with its checksum. `name`: what it is for.
    fn file(&self, name: &str, sha256: &str, url: &str) -> Result<PathBuf>;
    fn free(&self, folder: &Path) -> u64;
    fn stopped(&self) -> bool;
    /// So much of it is made.
    fn made(&self, done: u64, of: u64);
}

/// How the older one that is here is known.
pub enum Here<'a> {
    Versions(Vec<String>),
    /// The checksum of the release's file it was in
    Sum(&'a str),
}

/// Makes what is in this file of a release (`url`, whose checksum is `sha256`) in `to`. `listed`: the checksum of what is in it, by
/// the list that has the file's own; none where that is the release's word too. `older`: gets the older one of a version, as
/// it was in its release. False: it has to be downloaded. An error only when the player stopped it.
#[allow(clippy::too_many_arguments)]
pub fn make(world: &dyn World, name: &str, url: &str, sha256: &str, listed: Option<&str>, here: Here, older: &dyn Fn(&str) -> Result<PathBuf>, to: &Path) -> Result<bool> {
    let between = to.with_extension("between");
    let clean = || [to, &between].iter().for_each(|f| drop(std::fs::remove_file(f)));
    clean();
    let r = by_deltas(world, name, url, sha256, listed, here, older, to, &between);
    let _ = std::fs::remove_file(&between);
    if r.is_err() {
        clean();
    }
    if world.stopped() {
        clean();
        bail!("stopped");
    }
    if let Err(e) = &r {
        log::info(&format!("{name}: all of it is downloaded ({e:#})"));
    }
    Ok(r.unwrap_or(false))
}

#[allow(clippy::too_many_arguments)]
fn by_deltas(world: &dyn World, name: &str, url: &str, sha256: &str, listed: Option<&str>, here: Here, older: &dyn Fn(&str) -> Result<PathBuf>, to: &Path, between: &Path) -> Result<bool> {
    let at = Address::of(url, OWNER).context("it isn't in a release")?;
    let until = Instant::now() + PATIENCE;
    let left = || Some(until.saturating_duration_since(Instant::now())).filter(|l| !l.is_zero() && !world.stopped());
    let mut sums = |tag: &str| world.text(&at.url(tag, SUMS), left()?);
    let own = sums(&at.tag).context("its release has no checksums")?;
    ensure!(delta::sum_in(&own, &at.file).as_deref() == Some(sha256), "its release has another checksum for it");
    // (what isn't packed is what is in it. A release without such a line has no deltas)
    let contents = if at.contents() == at.file { sha256 } else if let Some(c) = delta::contents_in(&own, sha256) { c } else { return Ok(false) };
    ensure!(listed.is_none_or(|l| l == contents), "its release says that something else is in it");
    let here = match here {
        Here::Versions(v) => v,
        Here::Sum(sum) => vec![version_with(&at, sum, &mut sums).context("the one that is here is of none of the releases before it")?],
    };
    let steps = delta::steps(&at, &here, &mut sums).context("there is no way from the one that is here")?;
    let size = |file: &str, tag: &str| left().and_then(|l| world.size(&at.url(tag, file), l)).with_context(|| format!("{file} isn't there"));
    let small = steps.iter().map(|s| size(&s.file, &s.to)).sum::<Result<u64>>()?;
    ensure!(small <= size(&at.file, &at.tag)? / 2, "what changed is over half of it");

    let from = here.iter().find(|v| *v == &steps[0].from).context("another version")?;
    let start = older(from)?;
    let mut files = Vec::new();
    let r = (|| {
        for s in &steps {
            files.push(world.file(name, &s.sha256, &at.url(&s.to, &s.file))?);
        }
        apply(world, &steps, &files, contents, &start, to, between)
    })();
    // (stopped, those that are here lie ready for the next time)
    if !world.stopped() {
        files.iter().for_each(|f| drop(std::fs::remove_file(f)));
    }
    r?;
    log::info(&format!("{name}: made from {from}, with {small} bytes downloaded"));
    Ok(true)
}

/// The release that had a file with this checksum, on the way back from this one.
fn version_with(at: &Address, sum: &str, sums: &mut dyn FnMut(&str) -> Option<String>) -> Option<String> {
    let mut found = None;
    // (no release is called nothing: it goes back until there it is)
    delta::steps(at, &[String::new()], &mut |tag| {
        let text = sums(tag)?;
        if tag != at.tag && delta::sum_in(&text, &at.file).as_deref() == Some(sum) {
            found = Some(tag.to_string());
            return None;
        }
        Some(text)
    });
    found
}

fn apply(world: &dyn World, steps: &[delta::Step], files: &[PathBuf], contents: &str, start: &Path, to: &Path, between: &Path) -> Result<()> {
    let stop = || world.stopped();
    let deltas = files.iter().map(|f| Delta::open(f)).collect::<Result<Vec<_>, _>>().map_err(why)?;
    let fit = deltas.iter().zip(steps).all(|(d, s)| d.from == s.from && d.to == s.to) && deltas.windows(2).all(|w| w[0].new == w[1].old);
    ensure!(fit && deltas.last().is_some_and(|d| d.new.sha256 == contents), "what changed doesn't belong together");
    let largest = |d: &[Delta]| d.iter().map(|d| d.new.size).max().unwrap_or(0);
    let need = largest(&deltas) + if deltas.len() > 1 { largest(&deltas[..deltas.len() - 1]) } else { 0 } + FREE;
    ensure!(world.free(to.parent().context("folder")?) >= need, "there isn't room for both");

    let mut old = File::open(start).with_context(|| start.display().to_string())?;
    let is: Contents = delta::look(&old, &stop).map_err(why)?;
    ensure!(is == deltas[0].old, "the one that is here was changed");
    let all: u64 = deltas.iter().map(|d| d.new.size).sum();
    let mut done = 0;
    for (i, d) in deltas.iter().enumerate() {
        if i > 0 {
            std::fs::rename(to, between)?;
            old = File::open(between)?;
        }
        // (a new one: whoever else makes the same has another)
        d.apply(&old, &mut File::create_new(to)?, &stop, &mut |n| world.made(done + n, all)).map_err(why)?;
        done += d.new.size;
    }
    Ok(())
}

fn why(n: Not) -> anyhow::Error {
    match n {
        Not::Stopped => anyhow!("stopped"),
        Not::Wrong(what) => anyhow!(what),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delta::tests::{bytes, delta, sum};
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    /// Releases of one file: 1 is the oldest.
    struct Releases {
        dir: PathBuf,
        files: BTreeMap<String, Vec<u8>>,
        got: RefCell<Vec<String>>,
        free: u64,
        /// It is stopped when this was asked so many times.
        left: Cell<u32>,
        /// What the list says is in the third one.
        inside: String,
    }

    fn address(n: usize, file: &str) -> String {
        format!("{OWNER}waydroid-pogue/releases/download/waydroid-pogue{n}/{file}")
    }

    impl Releases {
        /// `packed`: as an image is, with other bytes in the release than what is in them.
        fn of(contents: &[Vec<u8>], packed: bool) -> Releases {
            let (file, inside) = if packed { ("system.img.xz", "system.img") } else { ("waydroid-pogue", "waydroid-pogue") };
            let mut files = BTreeMap::new();
            for (i, c) in contents.iter().enumerate() {
                let whole = if packed { [b"packed", &c[..]].concat() } else { c.clone() };
                let mut sums = format!("{}  {file}\n", sum(&whole));
                if packed {
                    sums += &format!("#contents {} {}\n", sum(&whole), sum(c));
                }
                if i > 0 {
                    let small = delta((&format!("waydroid-pogue{i}"), &format!("waydroid-pogue{}", i + 1)), &contents[i - 1], c);
                    let name = format!("{inside}.from-waydroid-pogue{i}.delta");
                    sums += &format!("{}  {name}\n", sum(&small));
                    files.insert(address(i + 1, &name), small);
                }
                files.insert(address(i + 1, SUMS), sums.into());
                files.insert(address(i + 1, file), whole);
            }
            Releases { dir: crate::sys::test_dir("newer"), files, got: RefCell::default(), free: u64::MAX, left: Cell::new(u32::MAX), inside: contents.get(2).map_or(String::new(), |c| sum(c)) }
        }

        fn delta(&mut self, n: usize) -> &mut Vec<u8> {
            self.files.iter_mut().find(|(k, _)| k.contains(&format!("/waydroid-pogue{n}/")) && k.ends_with(".delta")).unwrap().1
        }

        /// The list of a release with the checksum of its delta as it is now.
        fn listed(&mut self, n: usize, before: &str) {
            let now = sum(self.delta(n));
            let list = self.files.get_mut(&address(n, SUMS)).unwrap();
            *list = String::from_utf8(list.clone()).unwrap().replace(before, &now).into();
        }

        /// To the third one, from the image or the one file `old` of release `n`.
        fn make(&self, here: Here, old: &[u8], packed: bool) -> Result<bool> {
            let listed = packed.then(|| self.inside.clone());
            let url = address(3, if packed { "system.img.xz" } else { "waydroid-pogue" });
            std::fs::write(self.dir.join("old"), old)?;
            self.got.borrow_mut().clear();
            let r = make(self, "system", &url, &sum(&self.files[&url]), listed.as_deref(), here, &|_| Ok(self.dir.join("old")), &self.dir.join("made.new"));
            assert!(std::fs::read(self.dir.join("old"))? == old);
            r
        }

        fn made(&self) -> Vec<u8> {
            std::fs::read(self.dir.join("made.new")).unwrap()
        }

        /// It ended without anything left behind, but for whole deltas when it was stopped.
        fn left_nothing(&self, stopped: bool) {
            let names: Vec<_> = std::fs::read_dir(&self.dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            assert!(names.iter().all(|n| n == "old" || stopped && n.starts_with("small-")), "{names:?}");
        }
    }

    impl Drop for Releases {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl World for Releases {
        fn text(&self, url: &str, _: Duration) -> Option<String> {
            self.files.get(url).map(|t| String::from_utf8(t.clone()).unwrap())
        }
        fn size(&self, url: &str, _: Duration) -> Option<u64> {
            self.files.get(url).map(|f| f.len() as u64)
        }
        fn file(&self, _: &str, sha256: &str, url: &str) -> Result<PathBuf> {
            let file = self.files.get(url).context("not there")?;
            ensure!(sum(file) == sha256, "not the file it should be");
            self.got.borrow_mut().push(url.rsplit('/').next().unwrap().into());
            let to = self.dir.join(format!("small-{}", &sha256[..12]));
            std::fs::write(&to, file)?;
            Ok(to)
        }
        fn free(&self, _: &Path) -> u64 {
            self.free
        }
        fn stopped(&self) -> bool {
            self.left.set(self.left.get().saturating_sub(1));
            self.left.get() == 0
        }
        fn made(&self, done: u64, of: u64) {
            assert!(done <= of);
        }
    }

    fn three() -> Vec<Vec<u8>> {
        let one = bytes(1, 300_000);
        let two = [&one[..200_000], &bytes(2, 9000), &one[200_000..]].concat();
        let three = [&two[..250_000], &bytes(3, 7000)[..]].concat();
        vec![one, two, three]
    }
    fn is(n: usize) -> Here<'static> {
        Here::Versions(vec![format!("waydroid-pogue{n}")])
    }

    #[test]
    fn one_step_and_several() {
        let c = three();
        let r = Releases::of(&c, false);
        for n in [2, 1] {
            assert!(r.make(is(n), &c[n - 1], false).unwrap());
            assert!(r.made() == c[2] && r.got.borrow().len() == 3 - n);
            std::fs::remove_file(r.dir.join("made.new")).unwrap();
            r.left_nothing(false);
        }
        // of two that are here, the newer one
        assert!(r.make(Here::Versions(vec!["waydroid-pogue1".into(), "waydroid-pogue2".into()]), &c[1], false).unwrap());
        assert_eq!(r.got.borrow().len(), 1);
    }

    #[test]
    fn an_image_is_known_by_its_checksum() {
        let mut c = three();
        let r = Releases::of(&c, true);
        for n in [2, 1] {
            let of = sum(&r.files[&address(n, "system.img.xz")]);
            assert!(r.make(Here::Sum(&of), &c[n - 1], true).unwrap());
            assert!(r.made() == c[2] && r.got.borrow().len() == 3 - n);
        }
        // one from somewhere else
        assert!(!r.make(Here::Sum(&sum(b"x")), &c[1], true).unwrap());
        assert!(r.got.borrow().is_empty());
        r.left_nothing(false);
        // the same one in two releases
        c[1] = c[0].clone();
        let r = Releases::of(&c, true);
        assert!(r.make(Here::Sum(&sum(&r.files[&address(1, "system.img.xz")])), &c[0], true).unwrap());
        assert!(r.made() == c[2] && r.got.borrow().len() == 1);
    }

    /// Somebody who can change a release, but not the list, puts something else into its delta.
    #[test]
    fn the_list_vouches_for_what_is_in_an_image() {
        let (c, evil) = (three(), bytes(8, 5000));
        let mut r = Releases::of(&c, true);
        let of = sum(&r.files[&address(2, "system.img.xz")]);
        let before = sum(r.delta(3));
        *r.delta(3) = delta(("waydroid-pogue2", "waydroid-pogue3"), &c[1], &evil);
        r.listed(3, &before);
        let list = r.files.get_mut(&address(3, SUMS)).unwrap();
        *list = String::from_utf8(list.clone()).unwrap().replace(&sum(&c[2]), &sum(&evil)).into();
        assert!(!r.make(Here::Sum(&of), &c[1], true).unwrap());
        assert!(r.got.borrow().is_empty());
        r.left_nothing(false);
        // (it is the list that stops it)
        r.inside = sum(&evil);
        r.files.insert(address(3, "system.img.xz"), bytes(9, 100_000));
        let list = r.files.get_mut(&address(3, SUMS)).unwrap();
        *list = String::from_utf8(list.clone()).unwrap().replace(&sum(&[b"packed", &c[2][..]].concat()), &sum(&bytes(9, 100_000))).into();
        assert!(r.make(Here::Sum(&of), &c[1], true).unwrap() && r.made() == evil);
    }

    #[test]
    fn all_of_it_is_downloaded() {
        let c = three();
        let refused = |what: &str, r: &Releases, n: usize, old: &[u8], got: usize| {
            assert!(!r.make(is(n), old, false).unwrap(), "{what}");
            assert_eq!(r.got.borrow().len(), got, "{what}");
            r.left_nothing(false);
        };
        let new = || Releases::of(&c, false);
        // none in a release, no list, and a version that no release leads to
        let mut r = new();
        r.files.remove(&address(2, SUMS));
        refused("no list", &r, 1, &c[0], 0);
        assert!(r.make(is(2), &c[1], false).unwrap());
        let mut r = new();
        r.files.insert(address(3, SUMS), format!("{}  waydroid-pogue\n", sum(&c[2])).into());
        refused("no delta", &r, 2, &c[1], 0);
        let mut r = Releases::of(&c, true);
        let of = sum(&r.files[&address(2, "system.img.xz")]);
        let list = String::from_utf8(r.files[&address(3, SUMS)].clone()).unwrap();
        let line = list.lines().find(|l| l.starts_with('#')).unwrap().to_string();
        for lines in [String::new(), format!("{line}\n{}\n", line.replace(&sum(&c[2]), &sum(&c[0])))] {
            r.files.insert(address(3, SUMS), list.replace(&format!("{line}\n"), &lines).into());
            assert!(!r.make(Here::Sum(&of), &c[1], true).unwrap() && r.got.borrow().is_empty());
        }
        refused("another version", &new(), 7, &c[1], 0);
        // listed, but not there; and damaged on the way
        let mut r = new();
        r.files.remove(&address(3, "waydroid-pogue.from-waydroid-pogue2.delta"));
        refused("gone", &r, 2, &c[1], 0);
        let mut r = new();
        r.delta(3)[500] ^= 1;
        refused("damaged", &r, 2, &c[1], 0);
        refused("the second one damaged", &r, 1, &c[0], 1);
        // published damaged
        let mut r = new();
        let before = sum(r.delta(3));
        let end = r.delta(3).len();
        r.delta(3)[end - 100] ^= 1;
        r.listed(3, &before);
        refused("published damaged", &r, 2, &c[1], 1);
        refused("the second one published damaged", &r, 1, &c[0], 2);
        // of another version
        let mut r = new();
        let (before, other) = (sum(r.delta(3)), delta(("waydroid-pogue1", "waydroid-pogue3"), &c[1], &c[2]));
        *r.delta(3) = other;
        r.listed(3, &before);
        refused("another's", &r, 2, &c[1], 1);
        // what is here isn't what it was
        refused("changed", &new(), 2, &c[0], 1);
        // no room, just too little, and enough
        let mut r = new();
        for (n, need) in [(2, c[2].len()), (1, c[1].len().max(c[2].len()) + c[1].len())] {
            r.free = FREE + need as u64 - 1;
            refused("no room", &r, n, &c[n - 1], 3 - n);
            r.free += 1;
            assert!(r.make(is(n), &c[n - 1], false).unwrap());
            std::fs::remove_file(r.dir.join("made.new")).unwrap();
        }
        // nearly all of it is another
        let r = Releases::of(&[c[0].clone(), c[1].clone(), bytes(9, 300_000)], false);
        refused("too much", &r, 2, &c[1], 0);
        // the older one can't be had
        let r = new();
        let url = address(3, "waydroid-pogue");
        assert!(!make(&r, "x", &url, &sum(&c[2]), None, is(2), &|_| bail!("no"), &r.dir.join("made.new")).unwrap());
        // the list has another checksum than the one that is known
        assert!(!make(&r, "x", &url, &sum(&c[1]), None, is(2), &|_| Ok(r.dir.join("old")), &r.dir.join("made.new")).unwrap());
        assert!(r.got.borrow().is_empty());
        r.left_nothing(false);
    }

    #[test]
    fn stopped_anywhere_it_starts_again() {
        let c = three();
        let r = Releases::of(&c, false);
        let mut ended = false;
        for n in 1..200 {
            r.left.set(n);
            match r.make(is(1), &c[0], false) {
                Err(e) => {
                    assert_eq!(e.to_string(), "stopped");
                    r.left_nothing(true);
                }
                Ok(made) => {
                    assert!(made && n > 10, "{n}");
                    ended = true;
                    break;
                }
            }
        }
        assert!(ended && r.made() == c[2]);
        // killed, it leaves files: they are no trouble
        for f in ["made.new", "made.between"] {
            std::fs::write(r.dir.join(f), "half").unwrap();
        }
        r.left.set(u32::MAX);
        assert!(r.make(is(1), &c[0], false).unwrap() && r.made() == c[2]);
        assert!(!r.dir.join("made.between").exists());
    }
}
