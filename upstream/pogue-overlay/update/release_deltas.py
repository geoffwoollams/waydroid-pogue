#!/usr/bin/env python3
"""For a release that is about to be published: makes the deltas from the release before it, tries them, and writes SHA256SUMS.
usage: update/release_deltas.py REPOSITORY TAG FOLDER FILE[=OLD-NAME]... [--only [NAME...]] [--list LIST] [--dist FOLDER]
       update/release_deltas.py --check        only looks whether all that this needs is there: for the start of a release script
FOLDER has the files of the new release TAG of github.com/geoffwoollams/REPOSITORY; FILE is one that is updated by a delta, and OLD-NAME
what it was called in the release before. That release is the newest one on GitHub; its files are taken from DIST/<its tag>/ if they are
the published ones, else downloaded (DIST: the folder that FOLDER is in, or FOLDER itself if it isn't called TAG).
SHA256SUMS gets everything in FOLDER but *.sha256 and *.md; with --only the FILEs, their deltas and each NAME. For every FILE.xz it also
has a line with the checksum of what is in it, which sha256sum -c passes over: #contents SHA256 SHA256-OF-WHAT-IS-IN-IT
LIST is the downloads list with the new release's entries (NAME VERSION SHA256 MIN ADDRESS...), which must have one for each FILE.xz. It
gets the same lines at its end.
If anything goes wrong there is neither a SHA256SUMS nor a delta, and LIST is as it was. It needs curl, cc, zstd, xz and tar."""
import argparse, hashlib, json, re, shutil, subprocess, sys, tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
OWNER = "geoffwoollams"

class Wrong(Exception): pass

def run(*command, **more):
    r = subprocess.run([str(c) for c in command], **more)
    if r.returncode: raise Wrong(f"{next(Path(c).name for c in command if c not in (sys.executable, '-I'))} failed with {r.returncode}")
    return r.stdout

def checksum(file):
    with open(file, "rb") as f: return hashlib.file_digest(f, "sha256").hexdigest()

def inside(file):
    """The checksum of what is in an .xz."""
    with subprocess.Popen(["xz", "-dc", file], stdout=subprocess.PIPE) as p: sum = hashlib.file_digest(p.stdout, "sha256").hexdigest()
    if p.returncode: raise Wrong(f"{file.name} can't be unpacked")
    return sum

def download(url, to):
    run("curl", "-q", "-fsSL", "--proto", "=https", "--retry", "3", "--connect-timeout", "20", "--speed-limit", "100", "--speed-time", "60", "-o", to, "--", url)
    return to

def stem(name): return name.removesuffix(".xz").removesuffix(".tar")
def number(tag):
    found = re.search(r"-pogue(\d+)$", tag)
    return int(found[1]) if found else None

def release_before(repository, tag, work):
    """The newest release on GitHub, as its API has it; or None."""
    all_ = json.loads(download(f"https://api.github.com/repos/{OWNER}/{repository}/releases?per_page=100", work / "releases").read_text())
    there = [r for r in all_ if not r["draft"] and not r["prerelease"] and r["tag_name"] != tag]
    if not there: return None
    before = max(there, key=lambda r: r["published_at"])
    old = before["tag_name"]
    if not re.fullmatch(r"[A-Za-z0-9.-]{1,63}", old) or ".." in old: raise Wrong(f"{old!r} isn't a release's tag")
    versions = [tuple(map(int, t[1:].split("."))) if re.fullmatch(r"v\d+(\.\d+)*", t) else None for t in (old, tag)]
    if (number(tag) is not None and (number(old) or 0) >= number(tag)) or (None not in versions and versions[0] >= versions[1]):
        raise Wrong(f"{old} is on GitHub already, and {tag} isn't newer")
    return before

def old_file(release, repository, name, dist, work):
    """The published file: the one kept in dist/, or else downloaded."""
    tag, assets = release["tag_name"], {a["name"] for a in release["assets"]}
    address = f"https://github.com/{OWNER}/{repository}/releases/download/{tag}/"
    lists = [l for l in ("SHA256SUMS", f"{name}.sha256") if l in assets]
    sums = [line.split() for l in lists for line in download(address + l, work / "list").read_text().splitlines()]
    published = {s[0] for s in sums if len(s) == 2 and s[1].lstrip("*") == name and re.fullmatch("[0-9a-f]{64}", s[0])}
    if len(published) != 1: raise Wrong(f"{tag} has no checksum of {name}, or more than one")
    sum, kept = published.pop(), dist / tag
    others = sorted(p for p in kept.glob("*") if p.is_file() and p.suffix == Path(name).suffix) if kept.is_dir() else []
    # (it may have been kept under another name)
    for file in sorted(others, key=lambda p: p.name != name):
        if checksum(file) == sum: return file
        if file.name == name: print(f"{file} isn't the one that was published")
    print(f"downloading {name} of {tag}")
    folder = work / "published"
    folder.mkdir(exist_ok=True)
    file = download(address + name, folder / name)
    if checksum(file) != sum: raise Wrong(f"the {name} on GitHub doesn't have the checksum it was published with")
    return file

def as_a_player(tool, delta, old, new_sum, tags, work):
    """Applies it as the runners do, to the files that the old release leaves when it is unpacked; or to the old file, if it is no archive."""
    folder, before, made = work / "installed", "-", work / "made"
    folder.mkdir()
    if stem(old.name) + ".tar" in (old.name, old.name.removesuffix(".xz")):
        run("tar", "--force-local", "--no-same-owner", "-C", folder, "-xf", old)
        there = list(folder.iterdir())
        program = there[0] if len(there) == 1 and there[0].is_dir() else folder
    else:
        program, before = folder, old
        if old.suffix == ".xz":
            before = work / "before"
            with open(before, "wb") as out: run("xz", "-dc", old, stdout=out)
    said = run(tool, *tags, program, before, made, delta, stdout=subprocess.PIPE, text=True, errors="replace").strip()
    made = made.with_name(made.name + ".0")
    if said != "made": raise Wrong(f"{delta.name} can't be applied: {said}")
    if checksum(made) != new_sum: raise Wrong(f"{delta.name} doesn't make the new release")
    made.unlink()
    if before == work / "before": before.unlink()
    run("chmod", "-R", "u+rwX", folder)
    shutil.rmtree(folder)

def line(sums, contents, name): return f"#contents {sums[name]} {contents[name]}"

def with_contents(list_, files, sums, contents):
    """The downloads list, with a line for what is in each .xz of this release."""
    lines = [l for l in list_.read_text().splitlines() if l.split()[:1] != ["#contents"]]
    entries = [l.split() for l in lines if not l.startswith("#")]
    for name in files:
        if not name.endswith(".xz"): continue
        if not any(len(e) > 4 and e[2] == sums[name] and any(x.endswith(f"/{name}") for x in e[4:]) for e in entries):
            raise Wrong(f"{list_} has no entry with the checksum of {name}")
        lines.append(line(sums, contents, name))
    return "\n".join(lines) + "\n"

def work_on(a, files, work, made):
    for name in files:
        if not (a.folder / name).is_file(): raise Wrong(f"{a.folder} has no {name}")
    contents = {n: inside(a.folder / n) if n.endswith(".xz") else checksum(a.folder / n) for n in files}
    release = release_before(a.repository, a.tag, work)
    if not release: print(f"{a.repository} has no release before {a.tag}: no deltas")
    else:
        before = release["tag_name"]
        tool = work / "apply_delta"
        run("cc", "-std=c11", "-O2", "-o", tool, HERE / "apply_delta.c")
        for name, old_name in files.items():
            if old_name not in {x["name"] for x in release["assets"]}:
                if old_name != name: raise Wrong(f"{before} has no {old_name}")
                print(f"NOTE: {before} has no {name}, so there is no delta of it. Did it have another name? Then: {name}=OLD-NAME")
                continue
            old = old_file(release, a.repository, old_name, a.dist, work)
            delta = a.folder / f"{stem(name)}.from-{before}.delta"
            made.append(delta)
            run(sys.executable, "-I", HERE / "make_delta.py", old, a.folder / name, "--from", before, "--to", a.tag, "--out", a.folder)
            as_a_player(tool, delta, old, contents[name], (before, a.tag), work)
            shutil.rmtree(work / "published", ignore_errors=True)
    listed = {*files, *(d.name for d in made), *a.only} if a.only is not None else {p.name for p in a.folder.iterdir() if p.is_file() and p.suffix not in (".sha256", ".md")}
    sums = {n: checksum(a.folder / n) for n in sorted(listed)}
    packed = [n for n in sorted({*files, *(a.only or ())}) if n.endswith(".xz")]
    for name in packed:
        if name not in contents: contents[name] = inside(a.folder / name)
        plain = name.removesuffix(".xz")
        if sums.get(plain, contents[name]) != contents[name]: raise Wrong(f"{name} isn't the same as {plain}")
    part = work / "SHA256SUMS"
    part.write_text("".join(f"{sum}  {name}\n" for name, sum in sums.items()) + "".join(f"{line(sums, contents, n)}\n" for n in packed))
    run("sha256sum", "-c", "--quiet", "--strict", part, cwd=a.folder)
    # the runners' own look for it in the list (they know no other tags)
    for delta in made:
        if number(release["tag_name"]) is None or number(a.tag) is None: continue
        name = next(n for n in files if stem(n) == delta.name.split(".from-")[0])
        found = run(tool, "find", part, stem(name), release["tag_name"], a.tag, sums[name], stdout=subprocess.PIPE, text=True).split()
        if found != [release["tag_name"], sums[delta.name], contents[name] if name in packed else "-"]: raise Wrong(f"a runner doesn't find {delta.name} in SHA256SUMS")
    if a.list: a.list.write_text(with_contents(a.list, files, sums, contents))
    part.replace(a.folder / "SHA256SUMS")

def look():
    files = [f for f in ("make_delta.py", "apply_delta.c", "pogue_update.c", "pogue_update.h", "zstddeclib.c", "tweetnacl.c", "tweetnacl.h") if not (HERE / f).is_file()]
    programs = [p for p in ("curl", "cc", "zstd", "xz", "tar", "sha256sum") if not shutil.which(p)]
    if files: raise Wrong(f"{HERE} is too old: it has no {', '.join(files)}")
    if programs: raise Wrong(f"install {', '.join(programs)} first: the deltas are made with it")

def main():
    if sys.argv[1:] == ["--check"]: return look()
    p = argparse.ArgumentParser(usage=__doc__.split("\n", 1)[1])
    p.add_argument("repository"), p.add_argument("tag"), p.add_argument("folder", type=Path), p.add_argument("files", nargs="+")
    p.add_argument("--only", nargs="*"), p.add_argument("--list", type=Path), p.add_argument("--dist", type=Path)
    a = p.parse_args()
    a.folder = a.folder.resolve()
    a.dist = a.dist or (a.folder.parent if a.folder.name == a.tag else a.folder)
    files = dict((f.split("=", 1) if "=" in f else (f, f)) for f in a.files)
    # (never an earlier try's, or another release's, beside these)
    (a.folder / "SHA256SUMS").unlink(missing_ok=True)
    for name in files:
        for old in a.folder.glob("*.delta"):
            if old.name.startswith(f"{stem(name)}.from-"): old.unlink()
    work, made, good = Path(tempfile.mkdtemp(prefix=".release-deltas-", dir=a.folder)), [], False
    try:
        work_on(a, files, work, made)
        good = True
    finally:
        if not good:
            for delta in made: delta.unlink(missing_ok=True)
        subprocess.run(["chmod", "-R", "u+rwX", work])
        shutil.rmtree(work, ignore_errors=True)

if __name__ == "__main__":
    try: main()
    except (Wrong, OSError, ValueError, KeyError) as e: sys.exit(f"release_deltas.py: {e}")
