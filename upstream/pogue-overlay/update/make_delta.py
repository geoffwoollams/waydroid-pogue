#!/usr/bin/env python3
"""Makes the small file that updates one release to the next: what pogue_update.c and Pogue read.
usage: update/make_delta.py OLD NEW --from TAG --to TAG --out FOLDER [--sums]
OLD and NEW are the same file of both releases: NAME.tar.xz, NAME.xz, or any other file, which is taken as it is. It writes
FOLDER/NAME.from-TAG.delta, once it has made NEW from OLD with it. --sums: also puts the checksum of what is in NEW, if that is an
.xz, into FOLDER/SHA256SUMS: #contents SHA256-OF-NEW SHA256-OF-WHAT-IS-IN-IT. It needs zstd, xz and tar, and room in FOLDER for both files unpacked, three times."""
import argparse, collections, concurrent.futures, hashlib, mmap, os, re, shutil, subprocess, sys, tarfile, tempfile
from pathlib import Path

MiB = 1 << 20
LEVEL = "-19"
PROCESSES = 6
PIECE = 64 * MiB        # the most new bytes in a piece,
PREFIX = 192 * MiB      # and old ones for it
LARGEST = 4 << 30
TABLE = 64 * MiB
SMALL = 512             # a file up to this size goes with the headers around it
STEP = 4 * MiB          # how closely the place of the old ones is chosen

Piece = collections.namedtuple("Piece", "kind at size offset length path", defaults=(0, 0, "-"))

def run(*command, **more):
    return subprocess.run([str(c) for c in command], check=True, **more)

def together(work, things, processes=PROCESSES):
    with concurrent.futures.ThreadPoolExecutor(processes) as pool:
        waiting = [pool.submit(work, *t) for t in things]
        try:
            return [w.result() for w in waiting]
        except BaseException:
            pool.shutdown(cancel_futures=True)
            raise

def unpacked(file, to):
    if file.suffix != ".xz": return file
    with open(to, "wb") as out: run("xz", "-dc", f"-T{PROCESSES // 2}", file, stdout=out)
    return to

def mapped(file):
    if not file.stat().st_size: raise SystemExit(f"{file} is empty")
    with open(file, "rb") as f: return mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ)

def checksum(data):
    sum = hashlib.sha256()
    for at in range(0, len(data), MiB): sum.update(data[at:at + MiB])
    return sum.hexdigest()

# ---- what there is to do

def files(archive):
    """Its files by their path in the installed folder: (offset, size). Those that can't be found there again are left out."""
    with tarfile.open(archive, "r:") as t: members = t.getmembers()
    parts = [[p for p in m.name.split("/") if p not in ("", ".")] for m in members]
    tops = {p[0] for p in parts if p}
    inside = len(tops) == 1 and any(len(p) > 1 for p in parts)
    names = ["/".join(p[inside:]) for p in parts]
    count, links = collections.Counter(names), {n for n, m in zip(names, members) if m.issym()}
    found = {}
    for name, m in zip(names, members):
        above = name.split("/")[:-1]
        plain = name and ".." not in name.split("/") and not re.search(r"[\0-\x1f\x7f]", name) and count[name] == 1
        if plain and m.isreg() and not m.issparse() and m.size and not any("/".join(above[:i + 1]) in links for i in range(len(above))):
            found[name] = m.offset_data, m.size
    return found

def marks(data, at, size):
    """Places in it that are found again where the same bytes are anywhere else: about one in 2000, and a hash of what is there."""
    for m in re.compile(rb"[\x40-\x47][\x80-\x83]").finditer(data, at, at + size): yield m.start(), hash(data[m.start():m.start() + 32])

def places(at, size):
    """Where the marks of these old bytes are; those that are in many places tell nothing."""
    found = {}
    for where, mark in marks(DATA[0], at, size): found.setdefault(mark, []).append(where)
    return {m: w for m, w in found.items() if len(w) < 3}

def nearest(old, at, size, middle, known):
    """The PREFIX bytes of `old`, an offset and size, that have the most of the `size` new ones at `at`; `middle` if none have any."""
    start, end = old[0], old[0] + old[1]
    seen = collections.Counter(where // STEP for _, mark in marks(DATA[1], at, size) for where in known.get(mark, ()))
    if seen:
        first = max(range(start // STEP, end // STEP + 1), key=lambda s: (sum(seen[s + i] for i in range(PREFIX // STEP)), -abs(s * STEP + PREFIX // 2 - middle)))
        middle = first * STEP + PREFIX // 2
    return max(start, min(middle - PREFIX // 2, end - PREFIX)), PREFIX

def pieces_of(old, at, size, path):
    """`size` new bytes at `at` that are like `old`, an offset and size in the old contents."""
    known = places(*old) if old[1] > PREFIX else None
    for done in range(0, size, PIECE):
        length, there = min(PIECE, size - done), old[0] + done
        same = done + length <= old[1] and DATA[0][there:there + length] == DATA[1][at + done:at + done + length]
        if same: start, taken = there, 0
        elif known is None: start, taken = old
        else: start, taken = nearest(old, at + done, length, there + length // 2, known)
        yield Piece("c" if same else "p", at + done, length, start, taken, path if path == "-" else f"{start - old[0]} {path}")

def plan(archives):
    old, new = DATA
    if not archives: return list(pieces_of((0, len(old)), 0, len(new), "-"))
    before, after = map(files, archives)
    loose = lambda name: re.sub(r"\d+", "", name.rsplit("/", 1)[-1])
    by_sum, by_name = {}, collections.defaultdict(list)
    for name, (at, size) in before.items():
        by_sum.setdefault(hashlib.sha256(old[at:at + size]).digest(), name)
        if name not in after: by_name[loose(name)].append(name)
    pieces, done = [], 0
    def new_data(until):
        for at in range(done, until, PIECE): pieces.append(Piece("d", at, min(PIECE, until - at)))
    for name, (at, size) in sorted(after.items(), key=lambda f: f[1]):
        if size <= SMALL: continue
        like = name if name in before and new[at:at + size] == old[before[name][0]:sum(before[name])] else by_sum.get(hashlib.sha256(new[at:at + size]).digest())
        if not like and name in before: like = name
        if not like and len(by_name[loose(name)]) == 1: like = by_name[loose(name)][0]
        if not like: continue
        new_data(at)
        pieces += pieces_of(before[like], at, size, like)
        done = at + size
    new_data(len(new))
    return pieces

# ---- the file

def pack(number, piece, folder):
    """The frame of one piece, in a file."""
    new, old, out = folder / f"{number}.new", folder / f"{number}.old", folder / f"{number}.zst"
    new.write_bytes(DATA[1][piece.at:piece.at + piece.size])
    more = []
    if piece.kind == "p":
        old.write_bytes(DATA[0][piece.offset:piece.offset + piece.length])
        more = [f"--patch-from={old}"]
    window = (piece.size + piece.length - 1).bit_length()
    if window > 20: more.append(f"--long={window}")
    if window > 23:
        # (by itself it only looks through the end of so many old bytes)
        more.append(f"--zstd=hlog={min(window - 1, 26)},clog={min(window + 1, 28)},slog={5 if window > 27 else 7},lhlog={min(window - 2, 25)},lhrlog=4,lmml=32")
    run("zstd", "-q", LEVEL, "--no-check", "--single-thread", *more, new, "-o", out)
    new.unlink(), old.unlink(missing_ok=True)

def write(pieces, tags, out, folder):
    packed = sorted((i for i, p in enumerate(pieces) if p.kind != "c"), key=lambda i: -(pieces[i].size + pieces[i].length))
    # (one needs up to 2 GiB)
    free = int(re.search(r"MemAvailable: +(\d+)", Path("/proc/meminfo").read_text())[1]) << 10
    together(pack, [(i, pieces[i], folder) for i in packed], max(1, min(PROCESSES, free // (3 << 30))))
    frames = [folder / f"{i}.zst" for i in range(len(pieces))]
    lines = []
    for p, frame in zip(pieces, frames):
        if p.kind == "c": lines.append(f"c {p.size} {p.offset} {p.path}\n")
        elif p.kind == "d": lines.append(f"d {p.size} {frame.stat().st_size}\n")
        else: lines.append(f"p {p.size} {frame.stat().st_size} {p.offset} {p.length} {p.path}\n")
    table = "".join(lines).encode("utf-8", "surrogateescape")
    if len(table) > TABLE: raise SystemExit("there are too many files for a delta")
    small = run("zstd", "-q", LEVEL, "--no-check", f"--stream-size={len(table)}", "-c", input=table, stdout=subprocess.PIPE).stdout
    with open(out, "wb") as f:
        f.write(b"pogue-delta 1\nfrom %s\nto %s\n" % tuple(t.encode() for t in tags))
        for word, data in zip(("old", "new"), DATA): f.write(f"{word} {len(data)} {checksum(data)}\n".encode())
        f.write(f"table {len(table)} {len(small)}\n\n".encode() + small)
        for p, frame in zip(pieces, frames):
            if p.kind == "c": continue
            with open(frame, "rb") as one: shutil.copyfileobj(one, f, MiB)
            frame.unlink()

# ---- the check: nothing of the above is used here, but for run() and together()

def check(delta, old, new, installed, tags, folder):
    """Makes the new contents again, from the installed folder where there is one, and compares them."""
    def wrong(what): raise SystemExit(f"the delta is wrong: {what}")
    with open(delta, "rb") as f:
        head = [f.readline(1000).decode("ascii") for _ in range(7)]
        match = re.fullmatch(r"pogue-delta 1\nfrom (\S+)\nto (\S+)\nold (\d+) ([0-9a-f]{64})\nnew (\d+) ([0-9a-f]{64})\ntable (\d+) (\d+)\n\n", "".join(head))
        if not match or match.group(1, 2) != tuple(tags): wrong("its head")
        old_size, new_size, table_size, table_packed = (int(match[i]) for i in (3, 5, 7, 8))
        if (old_size, new_size) != (old.stat().st_size, new.stat().st_size) or new_size > 4 * 1024 ** 3 or table_size > 64 * 1024 ** 2: wrong("its sizes")
        for file, sum in (old, match[4]), (new, match[6]):
            with open(file, "rb") as h:
                if hashlib.file_digest(h, "sha256").hexdigest() != sum: wrong(f"the checksum of {file.name}")
        table = run("zstd", "-dcq", input=f.read(table_packed), stdout=subprocess.PIPE).stdout
        if len(table) != table_size or not table.endswith(b"\n"): wrong("the table's size")
        at, data, todo = 0, f.tell(), []
        for number, line in enumerate(table[:-1].split(b"\n")):
            kind, size, rest = line.split(b" ", 2)
            size, packed, offset, length, path = int(size), 0, 0, 0, b"-"
            if kind == b"d": packed = int(rest)
            elif kind == b"c": offset, path = rest.split(b" ", 1); offset = int(offset); length = size
            elif kind == b"p": packed, offset, length, path = rest.split(b" ", 3); packed, offset, length = int(packed), int(offset), int(length)
            else: wrong(line)
            if not 0 < size <= 64 * 1024 ** 2 or length > 192 * 1024 ** 2 or offset + length > old_size: wrong(line)
            todo.append((number, kind, at, size, data, packed, offset, length, path))
            at, data = at + size, data + packed
        if at != new_size or data != delta.stat().st_size: wrong("its pieces aren't all of it")
    def part(file, at, size):
        with open(file, "rb") as h:
            h.seek(at)
            return h.read(size)
    def before(offset, length, path):
        bytes_ = part(old, offset, length)
        if path != b"-":
            inside, name = path.split(b" ", 1)
            here = os.fsencode(installed)
            for step in name.split(b"/"):
                here += b"/" + step
                if step in (b"", b".", b"..") or os.path.islink(here): wrong(path)
            if part(here, int(inside), length) != bytes_: wrong(path)
        elif installed: wrong("a piece isn't in the installed folder")
        return bytes_
    def same(at, size, result):
        if len(result) != size or result != part(new, at, size): wrong(f"what it makes at {at}")
    def with_old(number, kind, at, size, data, packed, offset, length, path):
        if kind == b"c": return same(at, size, before(offset, length, path))
        prefix, frame, made = (folder / f"check-{number}{end}" for end in (".old", ".zst", ""))
        prefix.write_bytes(before(offset, length, path)), frame.write_bytes(part(delta, data, packed))
        run("zstd", "-dq", "--long=31", f"--patch-from={prefix}", frame, "-o", made)
        same(at, size, made.read_bytes())
        for f in prefix, frame, made: f.unlink()
    def without(*several):
        names = [folder / f"check-{t[0]}.zst" for t in several]
        for t, name in zip(several, names): name.write_bytes(part(delta, t[4], t[5]))
        run("zstd", "-dq", "--long=31", "--rm", *names)
        for t, name in zip(several, names):
            same(t[2], t[3], name.with_suffix("").read_bytes())
            name.with_suffix("").unlink()
    fresh = [t for t in todo if t[1] == b"d"]
    together(without, [fresh[i:i + 200] for i in range(0, len(fresh), 200)])
    together(with_old, [t for t in todo if t[1] != b"d"])

def add_contents(sums, file, inside):
    lines = sums.read_text().splitlines() if sums.exists() else []
    lines = [l for l in lines if l.split()[:2] != ["#contents", file]] + [f"#contents {file} {inside}"]
    part = sums.with_name(sums.name + ".part")
    part.write_text("\n".join(lines) + "\n")
    part.replace(sums)

def tag(text):
    if not re.fullmatch(r"[A-Za-z0-9.-]{1,63}", text) or ".." in text: raise argparse.ArgumentTypeError(f"{text!r} isn't a release's tag")
    return text

def main():
    global DATA
    p = argparse.ArgumentParser(usage=__doc__.split("\n", 1)[1])
    p.add_argument("old", type=Path), p.add_argument("new", type=Path)
    p.add_argument("--from", dest="before", type=tag, required=True), p.add_argument("--to", type=tag, required=True)
    p.add_argument("--out", type=Path, required=True), p.add_argument("--sums", action="store_true")
    a = p.parse_args()
    contents = a.new.name.removesuffix(".xz")
    is_archive = contents.endswith(".tar")
    if (a.old.suffix == ".xz") != (a.new.suffix == ".xz") or a.old.name.removesuffix(".xz").endswith(".tar") != is_archive:
        raise SystemExit("OLD and NEW aren't the same kind of file")
    delta = a.out / f"{contents.removesuffix('.tar')}.from-{a.before}.delta"
    a.out.mkdir(parents=True, exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix=".make-delta-", dir=a.out))
    try:
        old, new = together(unpacked, [(a.old, folder / "old"), (a.new, folder / "new")])
        if new.stat().st_size > LARGEST: raise SystemExit(f"{a.new} is too large for a delta")
        DATA = mapped(old), mapped(new)
        pieces = plan([old, new] if is_archive else None)
        write(pieces, (a.before, a.to), folder / "delta", folder)
        installed = None
        if is_archive:
            installed = folder / "installed"
            installed.mkdir()
            run("tar", "--force-local", "--no-same-owner", "-C", installed, "-xf", old)
            inside = list(installed.iterdir())
            if len(inside) == 1 and inside[0].is_dir(): installed = inside[0]
        check(folder / "delta", old, new, installed, (a.before, a.to), folder)
        if a.sums and a.new.suffix == ".xz": add_contents(a.out / "SHA256SUMS", hashlib.sha256(a.new.read_bytes()).hexdigest(), checksum(DATA[1]))
        (folder / "delta").replace(delta)
    finally:
        subprocess.run(["chmod", "-R", "u+rwX", folder])
        shutil.rmtree(folder, ignore_errors=True)
    kinds = collections.Counter(p.kind for p in pieces)
    print(f"{delta.name}: {delta.stat().st_size} bytes, {delta.stat().st_size * 100 / a.new.stat().st_size:.1f}% of {a.new.name} ({kinds['c']} pieces kept, {kinds['p']} changed, {kinds['d']} new)")

if __name__ == "__main__":
    try: main()
    except subprocess.CalledProcessError as e: sys.exit(f"{e.cmd[0]} failed with {e.returncode}")
    except OSError as e: sys.exit(str(e))
