#!/usr/bin/env python3
"""Tests update/ with a runner made for it and a GitHub made up here: a proxy on this computer that is every https address there is,
with a certificate only these programs are told of. Nothing goes to the network, and all files are in a folder of its own.
usage: tests/update.py                                all the checks, several at the same time
       tests/update.py WORD...                        only those with one of these words in their name (=NAME: only that one), one after the other
       tests/update.py --pair PROGRAM OLD NEW         two archives of a real runner's releases: OLD is updated to NEW with the delta between them.
                                                      The runner made for this test is in them, where PROGRAM was. Large ones: set TMPDIR
       tests/update.py --runner NAME PROGRAM FOLDER [SUMS]
                                                      a real runner, built as an older release: FOLDER is as in its release, and PROGRAM
                                                      where it is in that; SUMS is the file with its checksums. A copy of it is updated to a
                                                      release made up here. Its updater has to take the key of these tests, which no
                                                      released one does: built with -DPOGUE_UPDATE_TEST_KEY='"KEY"'
       tests/update.py --key                          that KEY"""
import base64, concurrent.futures, hashlib, http.server, io, json, os, random, re, shutil, signal, socketserver, ssl, subprocess, sys, tarfile, tempfile, threading, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
WORK = Path(tempfile.mkdtemp(prefix="pogue-update-test-"))
ARCH = "aarch64" if os.uname().machine == "aarch64" else "x86_64"
FILE = f"try-pogue-{ARCH}.tar.xz"
REPO = "/geoffwoollams/try-pogue/releases"
LIST = "SHA256SUMS"
SIGNED = "https://raw.githubusercontent.com/geoffwoollams/pogue-data/main/signed.txt"
SECOND = "https://raw.githubusercontent.com/geoffwoollams/pogue/main/backup/signed.txt"    # (nothing there, unless a check puts it)
FILES = "https://release-assets.githubusercontent.com/"
run = lambda *a, **k: subprocess.run([str(x) for x in a], check=True, **k)

# ---- the key of the tests: everybody has it, and only an updater built here takes it
def make_key(seed, name):
    pem = WORK / name
    pem.write_text("-----BEGIN PRIVATE KEY-----\n%s\n-----END PRIVATE KEY-----\n" % base64.b64encode(bytes.fromhex("302e020100300506032b657004220420") + seed).decode())
    return pem, subprocess.run(["openssl", "pkey", "-in", pem, "-pubout", "-outform", "DER"], stdout=subprocess.PIPE, check=True).stdout[-32:].hex()
KEY, PUBLIC = make_key(hashlib.sha256(b"tests/update.py").digest(), "signing-key")
OTHER_KEY, _ = make_key(hashlib.sha256(b"somebody else").digest(), "other-key")
def sign(body, key=None, context=b"pogue signed list 1\n"):
    """The signed list with this in it."""
    with tempfile.TemporaryDirectory(dir=WORK) as d:
        (Path(d) / "in").write_bytes(context + body)
        run("openssl", "pkeyutl", "-sign", "-inkey", key or KEY, "-rawin", "-in", Path(d) / "in", "-out", Path(d) / "out")
        return b"pogue-signed-list 1\nsignature %s\n\n" % (Path(d) / "out").read_bytes().hex().encode() + body
def body(lists, files=(), number=1):
    return json.dumps({"format": 1, "number": number, "made": 1, "files": list(files), "lists": lists}, ensure_ascii=False, separators=(",", ":")).encode()

# ---- the programs, one for each release
def updater():
    out = Path(os.environ.get("UPDATER", WORK / "updater.o"))
    if not out.exists(): run("cc", "-std=c11", "-O1", "-Wall", "-Wextra", *os.environ.get("CFLAGS", "").split(), f'-DPOGUE_UPDATE_TEST_KEY="{PUBLIC}"', "-c", "-o", out, HERE / "../update/pogue_update.c")
    return out
def program(version, where="try-pogue"):
    out = WORK / f"bin/{version}-{where.replace('/', '-')}"
    if not out.exists():
        out.parent.mkdir(exist_ok=True)
        run("cc", "-std=c11", "-O1", "-Wall", "-Wextra", *os.environ.get("CFLAGS", "").split(), f'-DVERSION="{version}"', f'-DPROGRAM="{where}"', "-o", out, HERE / "update.c", updater())
    return out.read_bytes()

def archive(version, change=lambda files: None, more=(), where="try-pogue", top="./", big=0):
    """A release as the runners' are packed: every time in it is 0."""
    files = {where: program(version, where), "LICENSE": b"licence", "mods/a/mod.txt": version.encode(), "mods/link": "a/mod.txt",
             f"only-in-{version}": b"x", "big": random.Random(1).randbytes(big)}
    change(files)
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w:xz", format=tarfile.GNU_FORMAT, preset=0) as t:
        for name, data in sorted(files.items()):
            i = tarfile.TarInfo(top + name)
            i.mode = 0o755 if name == where else 0o644
            if isinstance(data, str):
                i.type, i.linkname = tarfile.SYMTYPE, data
                t.addfile(i)
            else:
                i.size = len(data)
                t.addfile(i, io.BytesIO(data))
        for i in more:
            t.addfile(i)
    return out.getvalue()

# ---- GitHub
answers, asked, chunks = {}, [], {}
waits, stops = {}, {}     # seconds before an answer; how much of a file comes before nothing more does
class Answer(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_HEAD(self): self.do_GET()
    def do_GET(self):
        url = f"https://{self.host}{self.path}"
        asked.append(url if self.command == "GET" else f"HEAD {url}")
        time.sleep(waits.get(url, 0))
        status, heads, body = answers.get(url) or (signed_now() if url == SIGNED else (404, {}, b"Not Found"))
        self.send_response(status)
        for k, v in heads.items(): self.send_header(k, v)
        if "Content-Length" not in heads and "Transfer-Encoding" not in heads: self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.command == "HEAD": return
        if url in stops: self.wfile.write(body[:stops[url]]); self.wfile.flush(); time.sleep(100)
        size, wait = chunks.get(url, (1 << 20, 0))
        try:
            if "Transfer-Encoding" in heads:
                while True: self.wfile.write(b"1000\r\n" + b"x" * 4096 + b"\r\n")
            for at in range(0, len(body), size):
                self.wfile.write(body[at:at + size]); self.wfile.flush(); time.sleep(wait)
            if int(heads.get("Content-Length", 0)) > len(body): self.close_connection = True
        except OSError:
            self.close_connection = True

class Proxy(socketserver.StreamRequestHandler):
    def handle(self):
        line = self.rfile.readline().decode()
        while self.rfile.readline().strip(): pass
        if not line.startswith("CONNECT "):
            asked.append("not https: " + line.strip())
            return
        self.wfile.write(b"HTTP/1.1 200 OK\r\n\r\n"); self.wfile.flush()
        try:
            with context.wrap_socket(self.connection, server_side=True) as s:
                Answer.host = property(lambda h: h.headers["Host"])
                Answer(s, self.client_address, self.server)
        except OSError: pass
class Server(socketserver.ThreadingTCPServer):
    daemon_threads = allow_reuse_address = True
    def handle_error(self, *a): pass

key = ("-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes")
(WORK / "names").write_text("basicConstraints=critical,CA:FALSE\nsubjectAltName=DNS:github.com,DNS:api.github.com,DNS:*.githubusercontent.com,DNS:example.com\n")
quiet = {"stderr": subprocess.DEVNULL, "stdout": subprocess.DEVNULL}
run("openssl", "req", "-x509", *key, "-keyout", WORK / "ca-key", "-out", WORK / "ca", "-days", "2", "-subj", "/CN=made up", "-addext", "keyUsage=critical,keyCertSign", **quiet)
run("openssl", "req", "-new", *key, "-keyout", WORK / "key", "-out", WORK / "request", "-subj", "/CN=github.com", **quiet)
run("openssl", "x509", "-req", "-in", WORK / "request", "-CA", WORK / "ca", "-CAkey", WORK / "ca-key", "-set_serial", "1", "-days", "2", "-extfile", WORK / "names", "-out", WORK / "cert", **quiet)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(WORK / "cert", WORK / "key")
server = Server(("127.0.0.1", 0), Proxy)
threading.Thread(target=server.serve_forever, daemon=True).start()

def leads(to, status=302): return status, {"Location": to}, b""
def as_list():
    """The list of downloads that goes with the releases here: an entry for each archive in a release's checksums, and what those say is in it."""
    lines = []
    for url, (status, _, text) in sorted(answers.items()):
        found = re.fullmatch(re.escape(FILES) + r"([^/]+)/" + re.escape(LIST) + r"\?.*", url)
        for line in text.decode(errors="replace").split("\n") if found and status == 200 else ():
            entry = re.fullmatch(r"([0-9a-f]{64}) [ *](\S+\.tar\.xz)", line)
            if entry: lines.append(f"runtime {found[1]} {entry[1]} 0 https://github.com{REPO}/download/{found[1]}/{entry[2]}")
            elif not re.match(r"[0-9a-f]{64} ", line): lines.append(line)
    return "# made up\n" + "\n".join(lines) + "\n"
signed_made = {}
def signed_now():
    text = body({"downloads_try.txt": as_list()})
    if text not in signed_made: signed_made[text] = sign(text)
    return 200, {}, signed_made[text]
def contents_line(data):
    """What a list says is in this .xz."""
    return f"#contents {hashlib.sha256(data).hexdigest()} {hashlib.sha256(subprocess.run(['xz', '-dc'], input=data, stdout=subprocess.PIPE, check=True).stdout).hexdigest()}\n"
def release(version, data, sums=None, latest=True, deltas={}):
    """GitHub has this release. `deltas`: by the release each is from."""
    base = f"https://github.com{REPO}"
    if latest:
        answers.clear(); chunks.clear(); waits.clear(); stops.clear()
        answers[f"{base}/latest"] = leads(f"{base}/tag/{version}")
    if sums is None: sums = f"{'0' * 64}  try-pogue-source.tar.xz\n{hashlib.sha256(data).hexdigest()}  {FILE}\n".encode()
    if deltas: sums += contents_line(data).encode()
    for old, delta in deltas.items(): sums += f"{hashlib.sha256(delta).hexdigest()}  {DELTA(old)}\n".encode()
    for name, what in (LIST, sums), (FILE, data), *((DELTA(old), d) for old, d in deltas.items()):
        answers[f"{base}/download/{version}/{name}"] = leads(f"{FILES}{version}/{name}?sig=a%2Fb&x=1")
        answers[f"{FILES}{version}/{name}?sig=a%2Fb&x=1"] = 200, {}, what
ARCHIVE = lambda version: f"{FILES}{version}/{FILE}?sig=a%2Fb&x=1"
SUMS = lambda version: f"{FILES}{version}/SHA256SUMS?sig=a%2Fb&x=1"
DELTA = lambda old: f"{FILE.removesuffix('.tar.xz')}.from-{old}.delta"
DELTAS = lambda old, version: f"{FILES}{version}/{DELTA(old)}?sig=a%2Fb&x=1"

# ---- the player's side
HOME = WORK / "home"
def env(**more):
    e = {"PATH": os.environ["PATH"], "HOME": str(HOME), "https_proxy": f"http://127.0.0.1:{server.server_address[1]}", "CURL_CA_BUNDLE": str(WORK / "ca"), "LANG": "de_DE.UTF-8"}
    return {k: str(v) for k, v in {**e, **more}.items() if v is not None}
def place(version="try-pogue2", folder="games/my rünner: 1", data=None):
    """A release that the player unpacked."""
    to = HOME / folder
    to.mkdir(parents=True)
    (WORK / "place.tar.xz").write_bytes(data or archive(version))
    run("tar", "--force-local", "-C", to, "-xf", WORK / "place.tar.xz")
    asked.clear()
    return to
def state(folder):
    return {str(p.relative_to(folder)): os.readlink(p) if p.is_symlink() else p.read_bytes() for p in folder.rglob("*") if p.is_symlink() or not p.is_dir()}
def update(folder, name="try-pogue", **k):
    return subprocess.run([str(folder / name), "update"], capture_output=True, text=True, env=env(**k.pop("env", {})), timeout=100, **k)

checks, failed, counted = [], [], [0]
def check(f): checks.append(f); return f
def is_(what, got, want):
    counted[0] += 1
    if got != want: raise AssertionError(f"{what}: {got!r}, not {want!r}")
def says(r, status, text):
    is_(f"exit status with {r.stderr!r}", r.returncode, status)
    is_("stdout", r.stdout, "")
    counted[0] += 1
    if text not in r.stderr: raise AssertionError(f"says {r.stderr!r}, not {text!r}")
def clean(folder): is_("left over", [p.name for p in folder.parent.iterdir() if p.name.endswith(".update")], [])
def stays(folder, text, status=1, **k):
    """Whatever it is that is wrong: the old one is as it was, and nothing is left over."""
    before = state(folder)
    r = update(folder, **k)
    says(r, status, text)
    is_("the old one", state(folder) == before, True)
    clean(folder)

@check
def updates():
    folder = place()
    (folder.parent / "saves").mkdir(); (folder.parent / "saves/one").write_text("mine")
    folder.chmod(0o750)
    (folder / "mods/a/mod.txt").write_text("changed by hand")
    (HOME / ".local/bin").mkdir(parents=True); (HOME / ".local/bin/try").symlink_to(folder / "try-pogue")
    (HOME / ".curlrc").write_text("no-such-option\n"); (HOME / ".wgetrc").write_text("no_such = 1\n")
    data = archive("try-pogue10"); release("try-pogue10", data)
    r = subprocess.run([HOME / ".local/bin/try", "update"], capture_output=True, text=True, env=env(TAR_OPTIONS="--nonsense"), cwd=folder)
    says(r, 0, f"{folder}/try-pogue: try-pogue2 is now try-pogue10\n")
    says(r, 0, "a terminal that is in that folder")
    new = state(folder)
    is_("files", sorted(new), sorted(["try-pogue", "LICENSE", "mods/a/mod.txt", "mods/link", "only-in-try-pogue10", "big"]))
    is_("the program", new["try-pogue"] == program("try-pogue10"), True)
    is_("its files", (new["mods/a/mod.txt"], new["mods/link"]), (b"try-pogue10", "a/mod.txt"))
    is_("the folder's mode", folder.stat().st_mode & 0o777, 0o750)
    is_("saves", (folder.parent / "saves/one").read_text(), "mine")
    clean(folder)
    is_("asked", asked, [f"https://github.com{REPO}/latest", SIGNED,
                         f"https://github.com{REPO}/download/try-pogue10/{FILE}", ARCHIVE("try-pogue10")])
    asked.clear()
    stays(folder, f"{folder}/try-pogue is up to date (try-pogue10)", 0)
    is_("asked", asked, [f"https://github.com{REPO}/latest"])

@check
def never_an_older_one():
    folder = place("try-pogue10")
    for old in "try-pogue2", "try-pogue9": release(old, archive(old)); stays(folder, "is up to date (try-pogue10)", 0)
    folder = place("try-pogue2-5-g0123abc-dirty", "own")
    release("try-pogue2", archive("try-pogue2")); stays(folder, "is up to date", 0)
    release("try-pogue3", archive("try-pogue3")); says(update(folder), 0, "is now try-pogue3")

@check
def in_a_folder_of_the_archive():
    folder = place(folder="dos/try", data=archive("dos-2026.12.01-pogue8", where="bin/try-pogue"))
    release("dos-2027.01.02-pogue9", archive("dos-2027.01.02-pogue9", where="bin/try-pogue", top="try-pogue/"))
    says(update(folder / "bin"), 0, "dos-2026.12.01-pogue8 is now dos-2027.01.02-pogue9")
    is_("mod", state(folder)["mods/a/mod.txt"], b"dos-2027.01.02-pogue9"); clean(folder)

@check
def damaged_downloads():
    folder = place(); data = archive("try-pogue3")
    release("try-pogue3", data)
    answers[ARCHIVE("try-pogue3")] = 200, {}, data[:-9] + b"x" + data[-8:]
    stays(folder, "the download is damaged")
    answers[ARCHIVE("try-pogue3")] = 200, {}, data[:1000]
    stays(folder, "the download is damaged")
    answers[ARCHIVE("try-pogue3")] = 200, {"Content-Length": str(len(data))}, data[:1000]
    stays(folder, "GitHub can't be reached")
    other = "0" * 64 + "  other.tar.xz\n"
    for sums in b"", b"<html>", other.encode(), f"abc  {FILE}\n".encode(), f"{hashlib.sha256(data).hexdigest()}  x{FILE}\n".encode():
        release("try-pogue3", data, sums); stays(folder, f"Pogue's signed list doesn't name its {FILE} yet")
    release("try-pogue3", b"not an archive"); stays(folder, "try-pogue3 can't be unpacked")

@check
def only_what_is_signed():
    folder = place(); data = archive("try-pogue3"); sum = hashlib.sha256(data).hexdigest(); address = f"https://github.com{REPO}/download/try-pogue3/{FILE}"
    entry = f"runtime try-pogue3 {sum} 0 {address}"; other = "aarch64" if ARCH == "x86_64" else "x86_64"
    def lists(text, files=(), **k): release("try-pogue3", data); answers[SIGNED] = 200, {}, text if isinstance(text, bytes) else sign(body({"downloads_try.txt": text}, files), **k)
    def file(name="try-pogue", version="try-pogue3", arch=ARCH, sha256=sum): return {"name": name, "version": version, "arch": arch, "sha256": sha256, "size": len(data)}
    good = sign(body({"downloads_try.txt": entry + "\n"})); start = good.index(b"\n\n") + 2
    # nobody's, somebody else's, for something else, or changed since
    unreadable = [b"", b"<html>", good[start:], b"pogue-signed-list 1\n\n" + good[start:], good.replace(b"signature ", b"signature 00", 1), good + b" ", good[:-1], good.replace(b"list 1", b"list 2", 1),
                  sign(body({"downloads_try.txt": entry}), key=OTHER_KEY), sign(body({"downloads_try.txt": entry}), context=b""), sign(body({"downloads_try.txt": entry}).replace(b'"format":1', b'"format":2')),
                  *(good[:i] + bytes([good[i] ^ 1]) + good[i + 1:] for i in (30, 100, start, start + 40, len(good) - 2))]
    for text in unreadable: lists(text); asked.clear(); stays(folder, "Pogue's signed list can't be read, so nothing was changed"); is_("nothing is fetched", [a for a in asked if FILE in a], [])
    release("try-pogue3", data); answers[SIGNED] = 404, {}, b""; stays(folder, "GitHub doesn't have it")
    # signed, but this release isn't in it: another one, another file, a line that is none
    unnamed = ["", "# " + entry, entry.replace("try-pogue3", "try-pogue4"), entry.replace("try-pogue3 ", "try-pogue30 "), entry.replace(FILE, FILE.replace(ARCH, other)), entry.replace("/try-pogue/", "/other-pogue/"),
               entry.replace(address, address + ".sig"), entry.replace(address, address + "/x"), entry.replace(sum, sum[:-1]), entry.replace(sum, sum.upper()), entry.replace(" 0 ", "\t0 "), f"runtime x try-pogue3 {sum} 0 {address}",
               f"#contents {sum} {sum}", entry.replace(f" {address}", f"\n{address}"), entry.replace("runtime ", "# x\truntime ")]
    for text in unnamed: lists(text + "\n"); asked.clear(); stays(folder, f"try-pogue3 is out, but Pogue's signed list doesn't name its {FILE} yet"); is_("nothing is fetched", [a for a in asked if FILE in a], [])
    for files in [file("other-pogue")], [file(version="try-pogue4")], [file(arch=other)], [file(sha256="x")]: lists("", files); stays(folder, "signed list doesn't name")
    # named with another checksum: what GitHub has isn't it
    for text, files in (entry.replace(sum, "0" * 64), ()), ("", [file(sha256="0" * 64)]): lists(text, files); stays(folder, "the download is damaged")
    # and named: among others, with more addresses, at the list's end, or as a file of its own
    for i, (text, files) in enumerate([(entry, ()), (f"# x\nruntime try-pogue2 {'0' * 64} 0 {address.replace('pogue3', 'pogue2')}\nruntime/arm64 try-pogue3 {'1' * 64} 0 {address.replace(ARCH, other)}\nruntime try-pogue3 {sum} 0 https://example.com/x {address} https://example.com/y\n", ()),
                                       ("say \"x\" \\n\n" + entry + "\n", [file("other-pogue", sha256="0" * 64)]), ("", [file("pogue", "1.0", sha256="1" * 64), file()])]):
        lists(text, files); says(update(place(folder=f"named {i}")), 0, "is now try-pogue3")

@check
def the_second_place():
    data = archive("try-pogue3")
    def lists(first=None, second=None, late=0):
        """The release, with these answers where the signed list is asked for. None: the good list first, nothing second."""
        release("try-pogue3", data)
        good = signed_now()
        answers[SIGNED] = first or good
        if second == "good": answers[SECOND] = good
        elif second: answers[SECOND] = second
        if late: waits[SIGNED] = late
    # the first answers: the second isn't asked
    lists(second="good"); folder = place(folder="first"); says(update(folder), 0, "is now try-pogue3")
    is_("asked", [a for a in asked if "signed.txt" in a], [SIGNED])
    # it is gone, sends rubbish, somebody else's list or somewhere else, or doesn't answer
    bad = [(404, {}, b""), (451, {}, b""), (500, {}, b""), (200, {}, b"<html>"), (200, {}, sign(body({}), key=OTHER_KEY)), leads("https://example.com/x")]
    for i, first in enumerate(bad):
        lists(first, "good"); folder = place(folder=f"second {i}"); r = update(folder); says(r, 0, "is now try-pogue3")
        is_("nothing is said of the first", r.stderr.count("GitHub"), 0)
        is_("asked", [a for a in asked if "signed.txt" in a], [SIGNED, SECOND]); clean(folder)
    lists(second="good", late=30); folder = place(folder="late"); says(update(folder), 0, "is now try-pogue3")
    # neither gives one
    folder = place(folder="neither")
    lists((404, {}, b""), (404, {}, b"")); stays(folder, f"GitHub doesn't have it: {SIGNED}")
    lists((451, {}, b""), (200, {}, b"<html>")); stays(folder, "Pogue's signed list can't be read, so nothing was changed")
    lists((200, {}, b"<html>"), (404, {}, b"")); stays(folder, "Pogue's signed list can't be read, so nothing was changed")

@check
def answers_from_github():
    folder = place(); base = f"https://github.com{REPO}"
    for status, text in (404, "doesn't have it"), (429, "too many questions"), (403, "too many questions"), (410, "can't give it now (410)"), (200, "can't give it now (200)"):
        release("try-pogue3", archive("try-pogue3")); answers[f"{base}/latest"] = status, {}, b"no"; stays(folder, text)
    answers[f"{base}/latest"] = leads(base); stays(folder, "try-pogue has no release yet")
    for tag in "nightly", "try-pogue", "..-pogue3", "a%20-pogue3", "try-pogue3?x=/..", "try-pogue1234567890", "x" * 70 + "-pogue3":
        answers[f"{base}/latest"] = leads(f"{base}/tag/{tag}"); stays(folder, "GitHub's answer isn't a release of try-pogue")
    answers[f"{base}/latest"] = leads(f"{base}/latest"); stays(folder, "lead nowhere")
    # the repository was given another name
    release("try-pogue3", archive("try-pogue3")); answers["https://github.com/geoffwoollams/new/releases/latest"] = answers[f"{base}/latest"]
    answers[f"{base}/latest"] = leads("https://github.com/geoffwoollams/new/releases/latest", 301); says(update(folder), 0, "is now try-pogue3")

@check
def leading_elsewhere():
    folder = place(); data = archive("try-pogue3"); base = f"https://github.com{REPO}"
    for to in "https://example.com/x", "http://github.com/x", "https://github.com.example.com/x", "https://github.com@example.com/x", "https://github.com:444/x", \
              "https://xgithubusercontent.com/x", "https://.githubusercontent.com.example.com/", "file:///etc/passwd", "ftp://github.com/x":
        for at in f"{base}/latest", SIGNED, f"{base}/download/try-pogue3/{FILE}":
            release("try-pogue3", data); answers["https://example.com/x"] = 200, {}, signed_now()[2] if at == SIGNED else data; answers[at] = leads(to)
            asked.clear(); stays(folder, "leads somewhere else")
            is_("nobody else is asked", [a for a in asked if "github.com/geoff" not in a and "release-assets.githubusercontent.com" not in a and a not in (SIGNED, SECOND)], [])

@check
def too_large():
    folder = place(); release("try-pogue3", archive("try-pogue3"))
    answers[ARCHIVE("try-pogue3")] = 200, {"Content-Length": str(3 << 30)}, b"x"; stays(folder, "too large")
    answers[SIGNED] = 200, {"Transfer-Encoding": "chunked"}, b""; stays(folder, "too large")

@check
def no_network():
    folder = place(); release("try-pogue3", archive("try-pogue3"))
    stays(folder, "GitHub can't be reached", env={"https_proxy": "http://127.0.0.1:1"})
    is_("asked", asked, [])
    stays(folder, "GitHub can't be reached", env={"CURL_CA_BUNDLE": None}) # a certificate nobody vouches for

@check
def wrong_archives():
    folder = place()
    def info(name, kind=tarfile.REGTYPE, link="", mode=0o644):
        i = tarfile.TarInfo(name); i.type, i.linkname, i.mode = kind, link, mode
        return i
    def drop(f): del f["try-pogue"]
    def foreign(f): f["try-pogue"] = f["try-pogue"][:18] + bytes([243, 0]) + f["try-pogue"][20:]
    outside = WORK / "outside"
    for text, kw in [
        ("can't be unpacked", {"more": [info("../../../outside")]}), ("can't be unpacked", {"more": [info("mods/../../../../outside")]}),
        ("doesn't belong there", {"more": [info("l", tarfile.SYMTYPE, "../x")]}), ("doesn't belong there", {"more": [info("l", tarfile.SYMTYPE, "/etc")]}),
        ("doesn't belong there", {"more": [info("mods/a/l", tarfile.SYMTYPE, "../../x/../..")]}), ("doesn't belong there", {"more": [info("pipe", tarfile.FIFOTYPE)]}),
        ("doesn't belong there", {"more": [info("mods/a/l", tarfile.SYMTYPE, "../.."), info("mods/a/m", tarfile.SYMTYPE, "l/../..")]}),
        ("", {"more": [info("l", tarfile.SYMTYPE, str(WORK)), info("l/outside")]}), ("can't be unpacked", {"more": [info("l", tarfile.LNKTYPE, "../../../../etc/passwd")]}),
        ("has no try-pogue in it", {"change": drop}), ("doesn't run on this computer", {"change": foreign}),
        ("isn't try-pogue3", {"change": lambda f: f.update({"try-pogue": program("try-pogue4")})}), ("isn't try-pogue3", {"change": lambda f: f.update({"try-pogue": program("try-pogue1")})}),
        ("isn't try-pogue3", {"change": lambda f: f.update({"try-pogue": program("try-pogue30")})}),
        ("has no try-pogue in it", {"change": lambda f: f.update({"try-pogue": "/bin/true"})}),
    ]:
        release("try-pogue3", archive("try-pogue3", **kw)); stays(folder, text); is_("outside", outside.exists(), False)
    # (tar takes the first / away: it stays inside; and a link may end at another)
    release("try-pogue3", archive("try-pogue3", more=[info(str(outside)), info("mods/a/l", tarfile.SYMTYPE, "../link")])); says(update(folder), 0, "is now try-pogue3"); is_("outside", outside.exists(), False); clean(folder)

@check
def the_players_files():
    release("try-pogue3", archive("try-pogue3"))
    folder = place()
    for name in "holiday.jpg", "mods/mine/mod.txt", ".hidden":
        (folder / name).parent.mkdir(exist_ok=True); (folder / name).write_text("mine")
        stays(folder, f"has something in it that didn't come with try-pogue: {name}. Nothing was changed. Move it out of there, then update again")
        (folder / name).unlink()
    (folder / "mods").rename(folder.parent / "mods"); (folder / "mods").symlink_to("../mods")
    stays(folder, "didn't come with try-pogue: mods.")

@check
def files_with_other_times():
    release("try-pogue3", archive("try-pogue3")); folder = place()
    for name in ("only-in-try-pogue2", "mods/link"): os.utime(folder / name, (1e9, 1e9), follow_symlinks=False)
    stays(folder, "didn't come with try-pogue: only-in-try-pogue2.")
    for no in "", "only-in-try-pogue\n", "x/only-in-try-pogue2\n", "only-in-try-pogue2/x": (folder / "files").write_text(no); os.utime(folder / "files", (0, 0)); stays(folder, "didn't come with try-pogue: only-in-try-pogue2.")
    (folder / "mods/__pycache__").mkdir(); (folder / "mods/__pycache__/a.cpython-314.pyc").write_text("x")
    for names in "only-in-try-pogue2", "LICENSE\nonly-in-try-pogue2\nmods/link\n":
        (folder / "files").write_text(names); os.utime(folder / "files", (0, 0)); (folder / "mine").write_text("x"); stays(folder, "didn't come with try-pogue: mine."); (folder / "mine").unlink()
    (folder / "mods/__pycache__/notes.txt").write_text("x"); stays(folder, "mods/__pycache__/notes.txt"); (folder / "mods/__pycache__/notes.txt").unlink()
    says(update(folder), 0, "is now try-pogue3"); is_("dropped", (folder / "only-in-try-pogue2").exists(), False)

@check
def not_for_it_to_update():
    release("try-pogue3", archive("try-pogue3"))
    folder = place(folder=".local/share/pogue/try/runtime"); stays(folder, "this one belongs to Pogue, which updates it")
    folder = place(folder="elsewhere/runtime"); (folder.parent / "installed.json").write_text("{}"); stays(folder, "this one belongs to Pogue")
    folder = place(folder=".local/share/pogue/runners/try"); stays(folder, "this one belongs to Pogue")
    folder = place(folder="tagged"); (folder / "INSTALLED_TAG").write_text("x"); stays(folder, "this one belongs to Pogue")
    folder = place(folder=".local/share/wine-pogue/try"); (folder / ".release").write_text("x"); stays(folder, "this one belongs to wine-pogue, which updates it")
    is_("asked", asked, [])
    folder = place(folder="renamed"); (folder / "try-pogue").rename(folder / "try"); stays(folder, "isn't as it was in the release", name="try")
    is_("asked", asked, [])
    # its own runner data beside it doesn't make it Pogue's
    folder = place(folder="pogue/try"); says(update(folder), 0, "is now try-pogue3")

@check
def packaged():
    # /usr/bin and /usr/local, in a view of the computer of its own
    release("try-pogue3", archive("try-pogue3")); folder = place()
    for to, text in ("/usr/lib", "this one came with the system's packages"), ("/usr/local/lib", ": try-pogue2 is now try-pogue3"):
        r = subprocess.run(["unshare", "-rm", "sh", "-c", 'mount -t tmpfs x "$1" && ls -d "$1" > /dev/null && cp -a "$2" "$1/try" && exec "$1/try/try-pogue" update', "sh",
            to if "local" in to else "/usr/share", folder], capture_output=True, text=True, env=env(), timeout=60)
        says(r, 1 if "packages" in text else 0, text)

@check
def not_writable():
    if not os.geteuid(): return
    folder = place(); release("try-pogue3", archive("try-pogue3"))
    for locked in folder, folder.parent:
        locked.chmod(0o555)
        try: stays(folder, f"try-pogue3 is out, but {locked} can't be written to: Permission denied")
        finally: locked.chmod(0o755)
        is_("nothing is downloaded", [a for a in asked if "download" in a], [])

@check
def is_running():
    folder = place(); release("try-pogue3", archive("try-pogue3"))
    game = subprocess.Popen([folder / "try-pogue", "play"]); time.sleep(0.2)
    try: stays(folder, "try-pogue is running: close it first")
    finally: game.kill(); game.wait()
    # one that is started while it downloads
    chunks[ARCHIVE("try-pogue3")] = 4000, 0.3
    games = []
    timer = threading.Timer(0.7, lambda: games.append(subprocess.Popen([folder / "try-pogue", "play"]))); timer.start()
    try: stays(folder, "try-pogue is running: close it first")
    finally: timer.join(); [(g.kill(), g.wait()) for g in games]
    # another copy is no reason
    other = place(folder="other"); game = subprocess.Popen([other / "try-pogue", "play"])
    try: chunks.clear(); says(update(folder), 0, "is now try-pogue3")
    finally: game.kill(); game.wait()

def begun(folder, **k):
    return subprocess.Popen([folder / "try-pogue", "update"], stderr=subprocess.PIPE, text=True, env=env(), **k)

@check
def two_at_once():
    folder = place(); release("try-pogue3", archive("try-pogue3")); chunks[ARCHIVE("try-pogue3")] = 4000, 0.3
    first = begun(folder); time.sleep(0.8); second = update(folder); err = first.communicate()[1]
    is_("the first", (first.returncode, "is now try-pogue3" in err), (0, True))
    says(second, 1, "another update is at work"); clean(folder)
    # many at the same moment
    chunks.clear(); folder = place(folder="many"); all_ = [begun(folder) for _ in range(12)]
    for p in all_:
        err = p.communicate()[1]
        counted[0] += 1
        if not ((p.returncode == 0 and ("is now" in err or "up to date" in err)) or (p.returncode == 1 and ("another update" in err or "running" in err or "can't be told" in err))): raise AssertionError(err)
    is_("the end", state(folder)["mods/a/mod.txt"], b"try-pogue3"); clean(folder)

@check
def told_to_stop():
    data = archive("try-pogue3", big=3 << 20); release("try-pogue3", data)
    for number, (sig, group) in enumerate([(signal.SIGTERM, False), (signal.SIGINT, True), (signal.SIGHUP, False)]):
        folder = place(folder=f"stop{number}"); before = state(folder); chunks[ARCHIVE("try-pogue3")] = 100000, 0.2
        p = begun(folder, start_new_session=True); time.sleep(0.9)
        os.killpg(p.pid, sig) if group else p.send_signal(sig)
        t = time.time(); err = p.communicate(timeout=10)[1]
        is_("stopped", (p.returncode, "stopped: nothing was changed" in err, time.time() - t < 3), (1, True, True))
        is_("the old one", state(folder) == before, True); clean(folder)

@check
def ended_by_force():
    old, new = archive("try-pogue2", big=2 << 20), archive("try-pogue3", big=2 << 20)
    release("try-pogue3", new); chunks[ARCHIVE("try-pogue3")] = 300000, 0.02
    folder = place(folder="force", data=old); a = state(folder)
    t = time.time(); says(update(folder), 0, "is now"); whole = time.time() - t; b = state(folder)
    seen, left = [0, 0], 0
    rounds = 60
    for i in range(rounds):
        shutil.rmtree(folder); place(folder="force2", data=old).rename(folder)
        p = subprocess.Popen([folder / "try-pogue", "update"], stderr=subprocess.DEVNULL, env=env(), start_new_session=True)
        time.sleep(whole * 1.1 * i / rounds); p.kill(); p.wait()
        now = state(folder); counted[0] += 1
        if now != a and now != b: raise AssertionError(f"after {i}: neither the old one nor the new one")
        seen[now == b] += 1; left += (folder.parent / ".force.update").exists()
        r = update(folder); says(r, 0, "try-pogue3"); is_("then", state(folder) == b, True)
        clean(folder) if "is now" in r.stderr else shutil.rmtree(folder.parent / ".force.update", ignore_errors=True)
    is_("both were seen, and things left over", (seen[0] > 0, left > 0), (True, True))
    print(f"        ended {rounds} times: {seen[0]} old, {seen[1]} new, {left} with something left over")

@check
def left_over():
    folder = place(); release("try-pogue3", archive("try-pogue3"))
    beside = folder.parent / f".{folder.name}.update"; (beside / "new/mods/deep").mkdir(parents=True)
    (beside / "new/mods/deep/x").write_text("old"); (beside / "archive").write_text("half"); (beside / "lock").touch()
    precious = HOME / "precious"; precious.mkdir(); (precious / "x").write_text("mine"); (beside / "new/link").symlink_to(precious)
    says(update(folder), 0, "is now try-pogue3"); clean(folder); is_("where a link led", (precious / "x").read_text(), "mine")
    folder = place(folder="in the way"); beside = folder.parent / ".in the way.update"; beside.symlink_to(precious)
    says(update(folder), 1, "is in the way: move it away first"); is_("precious", sorted(p.name for p in precious.iterdir()), ["x"]); beside.unlink()

@check
def disk_full():
    release("try-pogue3", archive("try-pogue3", big=6 << 20)); folder = place(); small = WORK / "small"; small.mkdir()
    for size, text in ("3m", "the download can't be written to"), ("9m", "can't be unpacked in"), ("16m", "is now try-pogue3"):
        r = subprocess.run(["unshare", "-rm", "sh", "-c", 'mount -t tmpfs -o size=$1 x "$2" && cp -a "$3" "$2/try" && "$2/try/try-pogue" update; s=$?; "$2/try/try-pogue" version >&2; ls -A "$2" >&2; exit $s',
            "sh", size, small, folder], capture_output=True, text=True, env=env(), timeout=60)
        is_(f"{size}: {r.stderr}", (r.returncode, text in r.stderr, r.stderr.splitlines()[-2:]), (int("is now" not in text), True, [f"try-pogue {'try-pogue3' if 'is now' in text else 'try-pogue2'} (made up)", "try"]))

@check
def swapped_in_two_steps():
    run("cc", "-shared", "-fPIC", "-o", WORK / "no-exchange.so", HERE / "no-exchange.c", "-ldl")
    release("try-pogue3", archive("try-pogue3")); folder = place()
    for at in 1, 2: stays(folder, "can't be replaced: Input/output error", env={"LD_PRELOAD": WORK / "no-exchange.so", "FAIL_AT": at})
    r = update(folder, env={"LD_PRELOAD": WORK / "no-exchange.so"}); says(r, 0, "is now try-pogue3"); is_("mod", state(folder)["mods/a/mod.txt"], b"try-pogue3"); clean(folder)

def only(*tools):
    to = WORK / f"path-{'-'.join(tools)}"; to.mkdir(exist_ok=True)
    for t in tools: (to / t).exists() or (to / t).symlink_to(shutil.which(t))
    return to

@check
def missing_tools():
    release("try-pogue3", archive("try-pogue3")); folder = place()
    stays(folder, "curl is missing: install it first", env={"PATH": only("tar", "xz", "sha256sum")})
    for gone in "tar", "xz", "sha256sum":
        stays(folder, f"{gone} is missing: install it first", env={"PATH": only(*{"curl", "tar", "xz", "sha256sum"} - {gone})})
    is_("asked", asked, [])

@check
def with_wget():
    if not shutil.which("wget"): print("        skipped: no wget"); return
    path = only("tar", "xz", "sha256sum"); real = shutil.which("wget")
    (path / "wget").write_text(f'#!/bin/sh\nexec {real} --ca-certificate={WORK}/ca "$@"\n'); (path / "wget").chmod(0o755)
    e = {"env": {"PATH": path}}
    folder = place(); data = archive("try-pogue3"); release("try-pogue3", data); base = f"https://github.com{REPO}"
    answers[f"{base}/latest"] = leads("https://example.com/x"); stays(folder, "leads somewhere else", **e)
    answers[f"{base}/latest"] = 429, {}, b""; stays(folder, "too many questions", **e)
    answers[f"{base}/latest"] = 404, {}, b""; stays(folder, "doesn't have it", **e)
    release("try-pogue3", data); answers[SUMS("try-pogue3")] = 200, {"Transfer-Encoding": "chunked"}, b""; r = update(folder, **e); is_("too large", r.returncode, 1); clean(folder)
    release("try-pogue3", data)
    r = update(folder, env={"PATH": path, "https_proxy": "http://127.0.0.1:1"}); is_("no network", (r.returncode, "can't be reached" in r.stderr), (1, True))
    answers[ARCHIVE("try-pogue3")] = 200, {}, data[:1000]; r = update(folder, **e); is_(f"damaged: {r.stderr}", (r.returncode, "damaged" in r.stderr), (1, True)); clean(folder)
    release("try-pogue3", data); r = update(folder, **e); is_(f"with wget: {r.stderr}", (r.returncode, "is now try-pogue3" in r.stderr), (0, True)); clean(folder)

# ---- deltas
def make_delta(old, new, a, b):
    """What update/make_delta.py makes of two releases (their tags, and archives as bytes or files)."""
    folder = Path(tempfile.mkdtemp(dir=WORK))
    for name, what in ("old", a), ("new", b):
        (folder / name).mkdir()
        if isinstance(what, bytes): (folder / name / FILE).write_bytes(what)
        else: (folder / name / FILE).symlink_to(what)
    run(sys.executable, "-I", HERE / "../update/make_delta.py", folder / "old" / FILE, folder / "new" / FILE, "--from", old, "--to", new, "--out", folder / "out", stdout=subprocess.DEVNULL)
    is_("what it leaves", [p.name for p in (folder / "out").iterdir()], [DELTA(old)])
    delta = (folder / "out" / DELTA(old)).read_bytes()
    shutil.rmtree(folder)
    return delta
zstd = lambda data, *how: subprocess.run(["zstd", "-qc", *how], input=data, stdout=subprocess.PIPE, check=True).stdout
def parts(delta):
    """The seven lines of its head, its table, and the pieces' frames."""
    head, rest = delta.split(b"\n\n", 1)
    head = head.split(b"\n"); packed = int(head[5].split()[2])
    return head, zstd(rest[:packed], "-d"), rest[packed:]
def joined(head, table, frames):
    packed = zstd(table)
    return b"\n".join(head[:5] + [b"table %d %d" % (len(table), len(packed))]) + b"\n\n" + packed + frames
def pair(old="try-pogue2", new="try-pogue3", **k):
    a, b = archive(old, **k), archive(new, **k)
    return a, b, make_delta(old, new, a, b)
def downloads(): return [a.split("?")[0].rsplit("/", 2)[-2:] for a in asked if a.startswith(FILES)]
def with_delta(folder, text, **k):
    asked.clear(); r = update(folder, **k); says(r, 0, text)
    is_("not needed", ("can't be used" in r.stderr, [a for a in downloads() if a[1] == FILE]), (False, [])); clean(folder)
    return r
def without_delta(folder, why, old, **k):
    """All of the release was downloaded instead; the old one is put back."""
    asked.clear(); r = update(folder, **k)
    if why is None: is_(f"says nothing of deltas: {r.stderr}", "can't be used" in r.stderr or "changed from" in r.stderr, False)
    else: says(r, 0, f"can't be used, so all of try-pogue3 is downloaded ({why}")
    says(r, 0, "is now try-pogue3"); is_("mod", state(folder)["mods/a/mod.txt"], b"try-pogue3"); is_("downloaded", ["try-pogue3", FILE] in downloads(), True); clean(folder)
    shutil.rmtree(folder); place(folder="back", data=old).rename(folder)

@check
def delta_of_one_step():
    a, b, d = pair(big=1 << 20); release("try-pogue3", b, deltas={"try-pogue2": d}); folder = place(data=a)
    r = with_delta(folder, "try-pogue2 is now try-pogue3")
    is_("says", r.stderr.splitlines()[:2], ["try-pogue: looking for the newest release", "try-pogue: downloading what changed from try-pogue2 to try-pogue3"])
    is_("times", {p.lstat().st_mtime for p in folder.rglob("*") if p.is_file()}, {0})
    base = f"https://github.com{REPO}"
    is_("asked", asked, [f"{base}/latest", SIGNED, f"{base}/download/try-pogue3/SHA256SUMS", SUMS("try-pogue3"), f"HEAD {base}/download/try-pogue3/{FILE}", "HEAD " + ARCHIVE("try-pogue3"),
        f"HEAD {base}/download/try-pogue3/{DELTA('try-pogue2')}", "HEAD " + DELTAS("try-pogue2", "try-pogue3"), f"{base}/download/try-pogue3/{DELTA('try-pogue2')}", DELTAS("try-pogue2", "try-pogue3")])
    is_("the same", state(folder) == state(place(folder="whole", data=b)), True)

@check
def delta_for_a_file_of_the_signed_list():
    a, b, d = pair(big=1 << 20); full = hashlib.sha256(b).hexdigest(); inside = contents_line(b).split()[2]; base = {"name": "try-pogue", "version": "try-pogue3", "arch": ARCH, "sha256": full, "size": len(b)}
    def lists(text="", **more): release("try-pogue3", b, deltas={"try-pogue2": d}); answers[SIGNED] = 200, {}, sign(body({"downloads_try.txt": text}, [{**base, **more}]))
    lists(contents=inside); with_delta(place(data=a), "is now try-pogue3")
    folder = place(folder="none", data=a)
    for more in {}, {"contents": inside[:-1]}, {"contents": inside.upper()}, {"inside": inside}: lists(**more); without_delta(folder, None, a)
    lists(f"#contents {full} {'0' * 64}\n", contents=inside); without_delta(folder, None, a)       # two that differ
    lists(contents="0" * 64); without_delta(folder, "it doesn't make try-pogue3)", a)

@check
def delta_in_a_folder_of_the_archive():
    k = {"where": "bin/try-pogue", "big": 1 << 20}
    a, b = archive("dos-2026.12.01-pogue8", top="dos-8/", **k), archive("dos-2027.01.02-pogue9", top="dos-9/", **k)
    release("dos-2027.01.02-pogue9", b, deltas={"dos-2026.12.01-pogue8": make_delta("dos-2026.12.01-pogue8", "dos-2027.01.02-pogue9", a, b)})
    folder = place(folder="x", data=a) / "dos-8"
    r = subprocess.run([folder / "bin/try-pogue", "update"], capture_output=True, text=True, env=env()); says(r, 0, "is now dos-2027.01.02-pogue9")
    is_("all of it", [d for d in downloads() if d[1] == FILE], []); is_("mod", state(folder)["mods/a/mod.txt"], b"dos-2027.01.02-pogue9")

@check
def deltas_of_several_steps():
    tags = [f"try-pogue{i}" for i in range(2, 13)]; all_ = [archive(t, big=3 << 20) for t in tags]
    deltas = [make_delta(tags[i], tags[i + 1], all_[i], all_[i + 1]) for i in range(10)]
    def github(newest, missing=()):
        release(tags[newest], all_[newest], deltas={} if newest in missing else {tags[newest - 1]: deltas[newest - 1]})
        for i in range(1, newest): release(tags[i], all_[i], latest=False, deltas={} if i in missing else {tags[i - 1]: deltas[i - 1]})
    for newest, steps in (3, 3), (8, 8):
        folder = place(folder=f"to{newest}", data=all_[0]); github(newest); r = with_delta(folder, f"try-pogue2 is now {tags[newest]}")
        is_("steps, the oldest first", [d[0] for d in downloads() if d[1].endswith(".delta") ][-steps:], tags[1:newest + 1])
        is_("the same", state(folder) == state(place(folder=f"whole{newest}", data=all_[newest])), True)
    for newest, missing, why in (9, (), "too many steps"), (3, (2,), "none in one of them"), (3, (1,), "none in the first"), (3, (3,), "none in the newest"):
        folder = place(folder=f"no{newest}{missing}", data=all_[0]); github(newest, missing); asked.clear(); r = update(folder); says(r, 0, f"is now {tags[newest]}")
        is_(why, ("changed from" in r.stderr, "can't be used" in r.stderr, [tags[newest], FILE] in downloads(), [d for d in downloads() if d[1].endswith(".delta")]), (False, False, True, [])); clean(folder)
    # the second of three is damaged
    folder = place(folder="second", data=all_[0]); github(3); answers[DELTAS(tags[1], tags[2])] = 200, {}, bytes(len(deltas[1])); r = update(folder)
    says(r, 0, "can't be used, so all of try-pogue5 is downloaded (the download is damaged)"); says(r, 0, "is now try-pogue5"); clean(folder)
    # several versions behind, with files that aren't as they were
    for number, change in enumerate((lambda f: f.write_bytes(b"changed" + f.read_bytes()[7:]), lambda f: f.write_bytes(f.read_bytes()[:5000]), lambda f: f.unlink())):
        folder = place(folder=f"damaged{number}", data=all_[0]); github(3); change(folder / "big"); r = update(folder); says(r, 0, "can't be used, so all of try-pogue5 is downloaded ("); says(r, 0, "is now try-pogue5")
        is_("whole again", state(folder) == state(place(folder=f"good{number}", data=all_[3])), True); clean(folder)
    # one step doesn't fit the one before it
    folder = place(folder="misfit", data=all_[0]); github(2)
    head, table, frames = parts(deltas[1]); head[3] = head[3][:-64] + b"0" * 64; bad = joined(head, table, frames); release(tags[2], all_[2], deltas={tags[1]: bad}); release(tags[1], all_[1], latest=False, deltas={tags[0]: deltas[0]})
    says(update(folder), 0, "downloaded (it isn't for what the one before makes)"); clean(folder)

@check
def lists_with_other_deltas():
    a, b, d = pair(big=1 << 20); folder = place(data=a); full = hashlib.sha256(b).hexdigest(); sum = hashlib.sha256(d).hexdigest(); inside = hashlib.sha256(subprocess.run(["xz", "-dc"], input=b, stdout=subprocess.PIPE).stdout).hexdigest()
    good = f"{full}  {FILE}\n{contents_line(b)}"; is_("the line", contents_line(b), f"#contents {full} {inside}\n")
    def lists(text): release("try-pogue3", b, deltas={"try-pogue2": d}); answers[SUMS("try-pogue3")] = 200, {}, text.encode()
    for name in DELTA("try-pogue3"), DELTA("try-pogue4"), DELTA("try-pogue1"), DELTA("nightly"), DELTA("../x-pogue2"), DELTA("a b-pogue2"), DELTA(""), f"x{DELTA('try-pogue2')}", DELTA("try-pogue2") + ".sig":
        lists(good + f"{sum}  {name}\n"); without_delta(folder, None, a)
    lists(f"{full}  {FILE}\n{sum}  {DELTA('try-pogue2')}\n"); without_delta(folder, None, a)     # nothing to check the result with
    lists(f"{full}  {FILE}\n#contents {full} {'0' * 64}\n{sum}  {DELTA('try-pogue2')}\n"); without_delta(folder, "it doesn't make try-pogue3)", a)
    # the line with the checksum of what is in it: as it is said to be, or it is none
    line, small, other = f"#contents {full} {inside}", f"{sum}  {DELTA('try-pogue2')}\n", f"#contents {'0' * 64} {'1' * 64}"
    wrongs = [f"{inside}  {FILE[:-3]}", other, f"#contents {inside} {full}", f"#contents {full}", f"#contents {full} ", f"#contents {full} {inside[:-1]}", f"{line}0", f"{line} ", f"{line}\r", f"{line} x", f" {line}", f"# contents {full} {inside}",
              f"contents {full} {inside}", f"#Contents {full} {inside}", f"##contents {full} {inside}", f"#contents  {full} {inside}", f"#contents {full}  {inside}", f"#contents\t{full} {inside}", f"#contents {full}\t{inside}", f"#contents {full.upper()} {inside}",
              f"#contents {full} {inside.upper()}", f"#contents {full} {inside[:-1]}g", f"#contents {full} {inside[:30]}\0{inside[31:]}", f"{line[:-1]}\0", f"#contents {FILE} {inside}", f"#{'x' * 1022}{line}", f"{line}\n#contents {full} {'0' * 64}", f"#contents {full} {'0' * 64}\n{line}", f"{line}\n{line}\n#contents {full} {full}"]
    for wrong in wrongs: lists(f"{full}  {FILE}\n{wrong}\n{small}"); without_delta(folder, None, a)
    for right in f"{line}\n{line}", f"{other}\n{line}\n# {line}\n#contents {inside} {full}", f"{line}\n{line}0\n#contents {full} x": lists(f"{full}  {FILE}\n{right}\n{small}"); with_delta(place(folder="right", data=a), "is now try-pogue3"); shutil.rmtree(HOME / "right", ignore_errors=True)
    lists(f"{small}{full}  {FILE}\n{line}"); with_delta(place(folder="last", data=a), "is now try-pogue3")     # without a line end
    lists(f"{small}{'0' * 64}  {FILE}\n{line}\n"); r = update(folder); is_(f"another file: {r.stderr}", (r.returncode, "what changed" in r.stderr), (1, False))
    lists(good + f"{sum}  {DELTA('try-pogue1')}\n{sum} *{DELTA('try-pogue2')}\n{'0' * 64}  {DELTA('nightly')}\n"); with_delta(folder, "is now try-pogue3")
    # a build of one's own isn't a release
    folder = place(folder="own", data=archive("try-pogue2-5-g0123abc", big=1 << 20)); lists(good + f"{sum}  {DELTA('try-pogue2')}\n"); asked.clear(); says(update(folder), 0, "is now try-pogue3"); is_("all of it", ["try-pogue3", FILE] in downloads(), True)

@check
def deltas_from_github():
    a, b, d = pair(big=1 << 20); folder = place(data=a); base = f"https://github.com{REPO}/download/try-pogue3"; at = DELTAS("try-pogue2", "try-pogue3")
    def github(delta=d): release("try-pogue3", b, deltas={"try-pogue2": delta})
    for status, why in (404, "GitHub doesn't have it"), (429, "GitHub has had too many questions"), (500, "GitHub can't give it now (500)"):
        github(); answers[at] = status, {}, b"no"; asked.clear(); r = update(folder); says(r, 0, "is now try-pogue3"); says(r, 0, f"downloaded ({why}"); shutil.rmtree(folder); place(folder="back", data=a).rename(folder)
    github(); answers[f"{base}/{DELTA('try-pogue2')}"] = leads("https://example.com/x"); answers["https://example.com/x"] = 200, {}, d; without_delta(folder, "GitHub's answer leads somewhere else", a)
    is_("nobody else is asked", [x for x in asked if "example.com" in x], [])
    # over half of all of it
    github(random.Random(2).randbytes(len(b) // 2 + 1)); without_delta(folder, None, a); is_("not downloaded", [x for x in downloads() if x[1] == DELTA("try-pogue2") and f"{at}" in asked], [])
    # another one than the list has, a longer one, a shorter one
    for other in d[:-1] + bytes([d[-1] ^ 1]), d[:-9]: github(); answers[at] = 200, {}, other; without_delta(folder, "the download is damaged)", a)
    github(); answers[at] = 200, {"Content-Length": str(len(d))}, d[:100]; without_delta(folder, "GitHub can't be reached", a)
    github(); with_delta(folder, "is now try-pogue3")

@check
def wrong_deltas():
    a, b, d = pair(big=1 << 20); folder = place(data=a); head, table, frames = parts(d); (WORK / "outside").write_bytes(b"x" * 5000)
    def tries(delta, why): release("try-pogue3", b, deltas={"try-pogue2": delta}); without_delta(folder, why, a)
    def head_with(i, line): return joined(head[:i] + [line] + head[i + 1:], table, frames)
    tries(head_with(1, b"from try-pogue1"), "it is for other releases)"); tries(head_with(2, b"to try-pogue4"), "it is for other releases)"); tries(head_with(0, b"pogue-delta 2"), "it is for other releases)")
    tries(head_with(4, head[4][:-64] + b"0" * 64), "a file here isn't as it was in the release, or it is damaged)")
    tries(head_with(4, b"new %d %s" % (4 * (1 << 30) + 1, head[4][-64:])), "its sizes are wrong)"); tries(head_with(4, b"new -1 " + head[4][-64:]), "its head is wrong)"); tries(head_with(4, b"new 99999999999999999999 " + head[4][-64:]), "its head is wrong)")
    tries(d.replace(b"\ntable ", b"\ntable 9"), "its "); tries(d + b"x", "its table doesn't add up)"); tries(d[:-1], "its table")
    tries(d[:60], "its head is wrong)"); tries(joined(head, b"", frames), "its sizes are wrong)"); tries(joined(head, table[:-1], frames), "its table is wrong)")
    tries(joined(head, table + b"\0", frames), "its table is wrong)"); tries(joined(head, table.replace(b"\n", b"\0", 1), frames), "its table is wrong)")

@check
def hostile_tables():
    a, b, d = pair(big=1 << 20); folder = place(data=a); head, table, frames = parts(d); outside = folder.parent / "outside"
    lines = table.splitlines(); i = next(n for n, l in enumerate(lines) if l.startswith(b"c ") and l.endswith(b" big")); size, offset = (int(x) for x in lines[i].split()[1:3])
    j = next(n for n, l in enumerate(lines) if l.startswith(b"p ")); p = lines[j].split(b" ", 5); k = next(n for n, l in enumerate(lines) if l.startswith(b"d ")); q = lines[k].split()
    old_size = int(head[3].split()[1])
    def tries(n, line, why="its table is wrong)"):
        outside.write_bytes(random.Random(1).randbytes(1 << 20))
        release("try-pogue3", b, deltas={"try-pogue2": joined(head, b"\n".join(lines[:n] + [line] + lines[n + 1:]) + b"\n", frames)}); without_delta(folder, why, a)
    c = lambda size=size, offset=offset, path=b"0 big": b"c %d %d %s" % (size, offset, path)
    for path in b"0 ../outside", b"0 mods/../../outside", b"0 /etc/passwd", b"0 " + str(outside).encode(), b"0 ./big", b"0 mods//big", b"0 mods/", b"0 ", b"big", b"", b"-1 big", b"0 bi\x01g", b"0 bi\x7fg", b"0 ..", b"0 " + b"x" * 5000, b"- ", b"--":
        tries(i, c(path=path))
    for bad in c(size=(64 << 20) + 1), c(size=0), c(size=-1), c(offset=old_size - size + 1), c(offset=old_size + 1), c(offset=-1), c(offset=10 ** 15), b"c %d" % size, b"x" + c()[1:], b"c" + c(), b"", c() + b"\n", c(size=size + 1): tries(i, bad, "its table")
    for bad in c(size=size - 1), c() + b"\n" + c(): tries(i, bad, "its table")
    for path in b"1048000 big", b"999999999999999 big", b"0 not-there", b"0 mods/not-there", b"0 mods", b"0 mods/link", b"0 big/x", b"0 mods/link/x": tries(i, c(path=path), path.split(b" ", 1)[1].decode() + " isn't as it was in the release)")
    tries(i, c(path=b"-"), "it needs the archive of the release before)"); tries(i, c(path=b"0 mods/a/mod.txt"), "mods/a/mod.txt isn't as it was in the release)")
    for at, value in (1, b"%d" % ((64 << 20) + 1)), (2, b"99999999"), (2, b"0"), (4, b"%d" % ((192 << 20) + 1)), (4, b"0"), (4, b"%d" % old_size): tries(j, b" ".join(p[:at] + [value] + p[at + 1:]), "its table is wrong)")
    # frames that give more, or less, than the table says
    pieces = [l.split(b" ") for l in lines]; at = sum(int(x[2]) for x in pieces[:k] if x[0] != b"c"); new, packed = int(q[1]), int(q[2])
    for frame, why in (zstd(bytes(new + 1)), "a piece of it is damaged"), (zstd(bytes(new - 1)), "a piece of it is damaged"), (zstd(bytes(300 << 20)), "its table is wrong" if len(zstd(bytes(300 << 20))) > new + 600 else "a piece of it is damaged"), (bytes(packed), "a piece of it is damaged"), \
                      (zstd(b"x" * (new // 2)) + zstd(b"x" * (new - new // 2)), "a piece of it is damaged"), (zstd(bytes(new)), "a file here isn't as it was in the release, or it is damaged"):
        changed = [*lines]; changed[k] = b"d %d %d" % (new, len(frame))
        release("try-pogue3", b, deltas={"try-pogue2": joined(head, b"\n".join(changed) + b"\n", frames[:at] + frame + frames[at + packed:])}); without_delta(folder, why, a)
    is_("outside", outside.read_bytes(), random.Random(1).randbytes(1 << 20))
    # a table that unpacks to more than it says
    bomb = zstd(bytes(200 << 20)); release("try-pogue3", b, deltas={"try-pogue2": b"\n".join(head[:5] + [b"table 1000 %d" % len(bomb)]) + b"\n\n" + bomb}); without_delta(folder, "its table can't be read)", a)

@check
def deltas_and_changed_files():
    a, b, d = pair(big=1 << 20, change=lambda f: f.update({"mods/a/data": random.Random(3).randbytes(9000)})); release("try-pogue3", b, deltas={"try-pogue2": d}); folder = place(data=a)
    big = (folder / "big").read_bytes(); copy = WORK / "a copy"; copy.write_bytes(big)
    def zero(path): os.utime(path, (0, 0), follow_symlinks=False)
    def tries(change, why): change(folder / "big"); without_delta(folder, why, a)
    tries(lambda f: f.write_bytes(big[:-1] + bytes([big[-1] ^ 1])), "a file here isn't as it was in the release, or it is damaged)")
    tries(lambda f: f.write_bytes(big[:-1]), "big isn't as it was in the release)"); tries(lambda f: f.write_bytes(b""), "big isn't"); tries(lambda f: f.unlink(), "big isn't")
    tries(lambda f: (f.unlink(), f.symlink_to(copy)), "big isn't"); tries(lambda f: (f.unlink(), f.mkdir()), "big isn't"); tries(lambda f: (f.unlink(), os.mkfifo(f)), "big isn't"); tries(lambda f: f.chmod(0), "big isn't")
    def folder_by_link(f): (folder / "mods/a").rename(folder / "mods/b"); (folder / "mods/a").symlink_to("b"); [zero(x) for x in (folder / "mods").rglob("*")]
    folder_by_link(None); asked.clear(); r = update(folder); says(r, 0, "downloaded (mods/a/data isn't as it was in the release)"); says(r, 0, "is now try-pogue3")
    is_("the copy", copy.read_bytes() == big, True)
    # what isn't needed for it may be another
    shutil.rmtree(folder); folder = place(folder="other", data=a); (folder / "LICENSE").write_text("changed"); (folder / "mods/a/mod.txt").unlink(); with_delta(folder, "is now try-pogue3")
    # the player's own files, still
    folder = place(folder="own", data=a); (folder / "holiday.jpg").write_text("mine"); stays(folder, "didn't come with try-pogue: holiday.jpg")

@check
def delta_of_a_wrong_release():
    # what the releases' maker did wrong is seen as in a whole one
    for change, text in (lambda f: f.update({"try-pogue": program("try-pogue4")}), "isn't try-pogue3"), (lambda f: f.update({"mods/out": "../../x"}), "doesn't belong there"):
        a, b = archive("try-pogue2", big=1 << 20), archive("try-pogue3", change, big=1 << 20); release("try-pogue3", b, deltas={"try-pogue2": make_delta("try-pogue2", "try-pogue3", a, b)})
        folder = place(folder=text, data=a); asked.clear(); stays(folder, text); is_("all of it", ["try-pogue3", FILE] in downloads(), False)

@check
def delta_and_a_full_disk():
    a, b, d = pair(big=6 << 20); release("try-pogue3", b, deltas={"try-pogue2": d}); whole = place(folder="to try", data=a); small = WORK / "small for deltas"; small.mkdir(); seen = set(); good = place(folder="good", data=b)
    for size in 6700, 9216, 13312, 15360, 19500, 24576:
        r = subprocess.run(["unshare", "-rm", "sh", "-c", 'mount -t tmpfs -o size=60m x "$2" && fallocate -l $((61440 - $1))k "$2/room" && cp -a "$3" "$2/try" && "$2/try/try-pogue" update; s=$?; "$2/try/try-pogue" version >&2; ls -A -I room "$2" >&2; rm "$2/room" && "$2/try/try-pogue" update && "$2/try/try-pogue" version && diff -r --no-dereference "$4" "$2/try" && ls -A "$2"; exit $s',
            "sh", str(size), small, whole, good], capture_output=True, text=True, env=env(), timeout=60)
        now = "try-pogue2" if r.returncode else "try-pogue3"; lines = r.stderr.splitlines(); i = lines.index("try")
        is_(f"{size}: {r.stderr}", lines[i - 1], f"try-pogue {now} (made up)"); is_(f"{size}, then with room: {r.stderr}", (r.stdout, "can't be used" in "".join(lines[i:])), ("try-pogue try-pogue3 (made up)\ntry\n", False))
        seen.add((r.returncode, "can't be used" in "".join(lines[:i])))
    is_("seen: not at all, and with the delta", {(1, True), (0, False)} <= seen, True)

@check
def stopped_with_a_delta():
    a, b, d = pair(big=8 << 20); folder = place(data=a); before = state(folder); at = DELTAS("try-pogue2", "try-pogue3")
    for number, sig in enumerate((signal.SIGTERM, signal.SIGINT, signal.SIGHUP)):
        release("try-pogue3", b, deltas={"try-pogue2": d}); chunks[at] = len(d) // 20 + 1, 0.2
        p = begun(folder, start_new_session=True); time.sleep(1.2); os.killpg(p.pid, sig) if number == 1 else p.send_signal(sig); t = time.time(); err = p.communicate(timeout=10)[1]
        is_(f"stopped: {err}", (p.returncode, err.endswith("stopped: nothing was changed\n"), "can't be used" in err, time.time() - t < 3), (1, True, False, True)); is_("the old one", state(folder) == before, True); clean(folder)

@check
def ended_by_force_with_a_delta():
    tags = "try-pogue1", "try-pogue2", "try-pogue3"; old, middle, new = (archive(t, big=8 << 20) for t in tags)
    release(tags[2], new, deltas={tags[1]: make_delta(*tags[1:], middle, new)}); release(tags[1], middle, latest=False, deltas={tags[0]: make_delta(*tags[:2], old, middle)}); folder = place(folder="force", data=old); a = state(folder)
    t = time.time(); with_delta(folder, "is now"); whole = time.time() - t; b = state(folder); seen, left, rounds = [0, 0], 0, 40
    for i in range(rounds):
        shutil.rmtree(folder); place(folder="force2", data=old).rename(folder); sig = signal.SIGKILL if i % 2 else signal.SIGTERM
        p = subprocess.Popen([folder / "try-pogue", "update"], stderr=subprocess.DEVNULL, env=env(), start_new_session=True); time.sleep(whole * 1.1 * i / rounds); p.send_signal(sig); p.wait()
        now = state(folder); counted[0] += 1
        if now != a and now != b: raise AssertionError(f"after {i}: neither the old one nor the new one")
        seen[now == b] += 1; left += (folder.parent / ".force.update").exists(); r = update(folder); says(r, 0, "try-pogue3"); is_("then", state(folder) == b, True)
        clean(folder) if "is now" in r.stderr else shutil.rmtree(folder.parent / ".force.update", ignore_errors=True)
    is_("both were seen, and things left over", (seen[0] > 0, left > 0), (True, True))

def only_wget():
    path = WORK / "wget only"; path.mkdir(); [(path / t).symlink_to(shutil.which(t)) for t in ("tar", "xz", "sha256sum")]
    (path / "wget").write_text(f'#!/bin/sh\nexec {shutil.which("wget")} --ca-certificate={WORK}/ca "$@"\n'); (path / "wget").chmod(0o755); return {"env": {"PATH": path}}
def silence(tool, where):
    """GitHub takes the connection, and then nothing comes. All of the release is downloaded, soon, and it is said in one line."""
    if not shutil.which(tool): print(f"        skipped: no {tool}"); return
    e = only_wget() if tool == "wget" else {}; tags = [f"try-pogue{i}" for i in (2, 3, 4)]; all_ = [archive(t, big=1 << 20) for t in tags]; ds = [make_delta(tags[i], tags[i + 1], all_[i], all_[i + 1]) for i in (0, 1)]
    release(tags[2], all_[2], deltas={tags[1]: ds[1]}); release(tags[1], all_[1], latest=False, deltas={tags[0]: ds[0]}); folder = place(data=all_[0])
    first, second = DELTAS(tags[0], tags[1]), DELTAS(tags[1], tags[2]); least, most, line = 9, 14, "what changed since try-pogue2 can't be used, so all of try-pogue4 is downloaded (GitHub "
    if where == "list": waits[SUMS(tags[1])] = 100; line = "GitHub doesn't say what changed since try-pogue2, so all of try-pogue4 is downloaded"
    if where == "size": waits[second] = 100
    if where == "both": waits[SUMS(tags[1])] = 6; waits[second] = 100     # ten seconds for all of them
    if where == "delta": stops[second] = 100
    if where == "start": stops[second] = 0
    if where == "slow": chunks[first] = max(1, len(ds[0]) // 5), 3; least, most, line = 12, 40, "downloading what changed from try-pogue2 to try-pogue4"
    t = time.time(); r = update(folder, **e); t = time.time() - t; says(r, 0, "is now try-pogue4"); says(r, 0, line)
    is_(f"it takes {t:.1f} s", least <= t <= most, True); lines = r.stderr.splitlines()
    is_(f"only its own lines: {r.stderr!r}", [l for l in lines if not l.startswith("try-pogue: ")], []); is_("one about that", sum("GitHub" in l for l in lines), int(where != "slow"))
    is_("all of it", [tags[2], FILE] in downloads(), where != "slow"); is_("the same", state(folder) == state(place(folder="whole", data=all_[2])), True); clean(folder)
for tool in "curl", "wget":
    for where in "list", "size", "both", "start", "delta", "slow":
        def one(tool=tool, where=where): silence(tool, where)
        one.__name__ = f"silence_{where}_{tool}"; check(one)

@check
def newest_release_from_nobody():
    """What there is no other way for is waited for longer, and is said first."""
    folder = place(); release("try-pogue3", archive("try-pogue3")); waits[f"https://github.com{REPO}/latest"] = 4; p = subprocess.Popen([folder / "try-pogue", "update"], stderr=subprocess.PIPE, text=True, env=env())
    t = time.time(); is_("says at once", p.stderr.readline(), "try-pogue: looking for the newest release\n"); is_("before the answer", time.time() - t < 3, True); is_("then", "is now try-pogue3" in p.communicate(timeout=60)[1], True)

@check
def delta_with_wget():
    if not shutil.which("wget"): print("        skipped: no wget"); return
    e = only_wget()
    a, b, d = pair(big=1 << 20); folder = place(data=a); release("try-pogue3", b, deltas={"try-pogue2": d}); with_delta(folder, "is now try-pogue3", **e)
    shutil.rmtree(folder); folder = place(folder="again", data=a); at = DELTAS("try-pogue2", "try-pogue3")
    answers[at] = 404, {}, b"no"; r = update(folder, **e); says(r, 0, "is now try-pogue3"); says(r, 0, "downloaded (GitHub doesn't have it"); shutil.rmtree(folder); folder = place(folder="more", data=a)
    answers[at] = 200, {}, bytes(len(d)); r = update(folder, **e); says(r, 0, "is now try-pogue3"); says(r, 0, "downloaded (the download is damaged)")

@check
def damaged_deltas_by_chance():
    """Only what makes one of them is tried here, with the compiler's own checks for memory and arithmetic."""
    tool = WORK / "apply"; checked = ["-fsanitize=address,undefined", "-fno-sanitize-recover=all", "-g"]
    run("cc", "-std=c11", "-O1", *checked, "-o", tool, HERE / "../update/apply_delta.c")
    a, b, d = pair(big=300000, change=lambda f: f.update({f"mods/{i}": random.Random(i).randbytes(700) + f["try-pogue"][40:90] for i in range(20)})); folder = place(data=a); rounds = int(os.environ.get("ROUNDS", 1500))
    tar = {n: subprocess.run(["xz", "-dc"], input=x, stdout=subprocess.PIPE).stdout for n, x in (("old", a), ("new", b))}
    (WORK / "old.tar").write_bytes(tar["old"]); many = WORK / "many"; many.mkdir(); chance = random.Random(int(os.environ.get("SEED", 1))); head, table, frames = parts(d)
    def bits(data, most):
        data = bytearray(data)
        for _ in range(chance.randint(1, most)):
            at = chance.randrange(len(data)); what = chance.randrange(4)
            if what == 0: data[at] ^= 1 << chance.randrange(8)
            elif what == 1: data[at] = chance.randrange(256)
            elif what == 2: del data[at:at + chance.randint(1, 9)]
            else: data[at:at] = data[chance.randrange(len(data)):][:chance.randint(1, 30)]
            data = data or bytearray(b"x")
        return bytes(data)
    def numbers(data): return re.sub(rb"\d+", lambda m: chance.choice([b"0", b"1", b"-1", b"67108864", b"67108865", b"201326592", b"4294967296", b"9223372036854775807", b"999999999999999", str(int(m[0]) + chance.choice([-1, 1, 512])).encode()]) if chance.random() < 0.02 else m[0], data)
    for i in range(rounds):
        kind = i % 5
        (many / f"{i:05}").write_bytes(d if i == 0 else bits(d, 3) if kind == 0 else joined(head, bits(table, 3), frames) if kind == 1 else joined(head, numbers(table), frames) if kind == 2 else joined(head, table, bits(frames, 6)) if kind == 3 else bits(b"\n".join(head[:6]), 2) + d[d.index(b"\n\n"):])
    for before in "-", WORK / "old.tar":
        r = subprocess.run([tool, "try-pogue2", "try-pogue3", folder, before, WORK / "made", *sorted(many.iterdir())], capture_output=True, text=True, errors="replace", env={**env(), "UBSAN_OPTIONS": "print_stacktrace=1"}, timeout=300)
        lines = r.stdout.split("\n")[:-1]; is_(f"no fault: {r.stderr[-1500:]}", (r.returncode, len(lines), lines[0]), (0, rounds, "made")); made = [n for n, l in enumerate(lines) if l == "made"]
        why = set(lines)
        is_("only whole ones are made", all((tar["new"] == (WORK / f"made.{n}").read_bytes()) for n in made), True); [(WORK / f"made.{n}").unlink() for n in made]
        is_("each part was reached", len(why) > 6, True); counted[0] += rounds
    print(f"        {rounds} damaged ones, each from the folder and from an archive: {len(made)} did no harm")

# ---- before a release: update/release_deltas.py
API = "https://api.github.com/repos/geoffwoollams/try-pogue/releases?per_page=100"
def on_github(*releases):
    """These releases are there, the newest one last: (tag, {name: data}, whether it is a draft)."""
    answers.clear(); chunks.clear(); asked.clear(); listed = []
    for number, (tag, files, *draft) in enumerate(releases):
        files = {**files, LIST: files.get(LIST) or "".join(f"{hashlib.sha256(d).hexdigest()}  {n}\n" for n, d in files.items()).encode()}
        listed.insert(number % 2, {"tag_name": tag, "draft": draft == [True], "prerelease": False, "published_at": f"2026-12-{number + 10}T00:00:00Z", "assets": [{"name": n} for n in files]})
        for n, d in files.items(): answers[f"https://github.com{REPO}/download/{tag}/{n}"] = leads(f"{FILES}{tag}/{n}?sig=a%2Fb&x=1"); answers[f"{FILES}{tag}/{n}?sig=a%2Fb&x=1"] = 200, {}, d
    answers[API] = 200, {}, json.dumps(listed).encode()
def releases(files, tag="try-pogue3", kept=(), args=(FILE,), folder=None, **more):
    """What a release's script does with these files."""
    dist = Path(tempfile.mkdtemp(dir=WORK)); out = dist / (folder or tag); out.mkdir(exist_ok=True)
    for name, data in files.items(): (out / name).write_bytes(data)
    (out / "SHA256SUMS").write_text("of an earlier try"); (out / f"{args[0].split('=')[0].removesuffix('.tar.xz')}.from-try-pogue1.delta").write_text("of an earlier try")
    for old, name, data in kept: (dist / old).mkdir(exist_ok=True); (dist / old / name).write_bytes(data)
    r = subprocess.run([sys.executable, HERE / "../update/release_deltas.py", "try-pogue", tag, out, *args], capture_output=True, text=True, env=env(TMPDIR=os.environ.get("TMPDIR"), **more), timeout=100)
    return r, out
def list_of(out):
    """The files in it, and by "#" and a file's name what is in that. The files are all there, and as it says."""
    is_("sha256sum -c", subprocess.run(["sha256sum", "-c", "--quiet", "--strict", "SHA256SUMS"], cwd=out, capture_output=True, text=True).stderr, "")
    lines = (out / "SHA256SUMS").read_text().splitlines(); sums = {n: s for s, n in (l.split("  ") for l in lines if l[0] != "#")}
    for l in lines:
        if l[0] == "#": word, file, inside = l.split(" "); is_("the line", word, "#contents"); sums |= {f"#{n}": inside for n, s in list(sums.items()) if s == file}
    return sums
def fails(r, out, text):
    is_(f"fails: {r.stdout} {r.stderr}", (r.returncode, text in r.stderr), (1, True)); is_("nothing to publish", [p.name for p in out.iterdir() if p.name[0] == "." or p.name == "SHA256SUMS" or p.name.endswith(".delta")], [])
sum_of = lambda data: hashlib.sha256(data).hexdigest()
unxz = lambda data: subprocess.run(["xz", "-dc"], input=data, stdout=subprocess.PIPE, check=True).stdout

@check
def releasing():
    a, b = archive("try-pogue2", big=1 << 20), archive("try-pogue3", big=1 << 20); files = {FILE: b, "try-pogue-source.tar.xz": b"source", "libraries.tar": b"more", "NOTES.md": b"notes"}
    on_github(("try-pogue1", {FILE: b"x"}), ("try-pogue2", {FILE: a}), ("try-pogue9", {FILE: b"x"}, True), ("try-pogue3", {FILE: b"x"}))
    for kept, fetched, said in ([("try-pogue2", FILE, a)], False, ""), ([("try-pogue2", "other-name.tar.xz", a)], False, ""), ([], True, "downloading"), ([("try-pogue2", FILE, a[:-1] + b"x")], True, "isn't the one that was published"), ([("try-pogue2", FILE, b"")], True, "isn't the one"):
        asked.clear(); r, out = releases(files, kept=kept); is_(f"works: {r.stdout} {r.stderr}", (r.returncode, said in r.stdout), (0, True)); d = (out / DELTA("try-pogue2")).read_bytes()
        is_("downloaded", f"https://github.com{REPO}/download/try-pogue2/{FILE}" in asked, fetched); is_("files", sorted(p.name for p in out.iterdir()), sorted([*files, DELTA("try-pogue2"), "SHA256SUMS"]))
        is_("the list", list_of(out), {FILE: sum_of(b), f"#{FILE}": sum_of(unxz(b)), "try-pogue-source.tar.xz": sum_of(b"source"), "libraries.tar": sum_of(b"more"), DELTA("try-pogue2"): sum_of(d)})
    # a player gets that
    release("try-pogue3", b, (out / "SHA256SUMS").read_bytes(), deltas={"try-pogue2": d}); with_delta(place(data=a), "try-pogue2 is now try-pogue3")
    # nothing changed in it
    on_github(("try-pogue2", {FILE: a})); r, out = releases({FILE: a}); is_(f"the same: {r.stderr}", (r.returncode, (out / DELTA("try-pogue2")).stat().st_size < 2000), (0, True))

@check
def releasing_the_first_one():
    b = archive("try-pogue3")
    for there in [], [("try-pogue3", {FILE: b})], [("try-pogue2", {FILE: b}, True)]:
        on_github(*there); r, out = releases({FILE: b}); is_(f"works: {r.stderr}", (r.returncode, r.stdout), (0, "try-pogue has no release before try-pogue3: no deltas\n")); is_("the list", list_of(out), {FILE: sum_of(b), f"#{FILE}": sum_of(unxz(b))})

@check
def releasing_with_other_names():
    a, b = archive("try-pogue2"), archive("try-pogue3"); on_github(("v0.1.0", {"runner.tar.xz": a})); d = DELTA("v0.1.0")
    r, out = releases({FILE: b}); is_(f"not told: {r.stderr}", (r.returncode, f"NOTE: v0.1.0 has no {FILE}, so there is no delta" in r.stdout, sorted(list_of(out))), (0, True, sorted([FILE, f"#{FILE}"])))
    r, out = releases({FILE: b}, args=(f"{FILE}=runner.tar.xz",)); is_(f"told: {r.stderr}", (r.returncode, sorted(list_of(out))), (0, sorted([FILE, f"#{FILE}", d])))
    fails(*releases({FILE: b}, args=(f"{FILE}=wrong.tar.xz",)), "v0.1.0 has no wrong.tar.xz")
    # a program that isn't packed, with others in its folder, and the same one packed
    one, two = random.Random(1).randbytes(90000), random.Random(1).randbytes(90000) + b"new"; packed = subprocess.run(["xz", "-c"], input=two, stdout=subprocess.PIPE).stdout
    on_github(("v0.9.9", {"try": one, "SHA256SUMS": b"x", "try.sha256": f"{sum_of(one)}  try\n".encode()})); files = {"try": two, "try.xz": packed, "try.sha256": b"x", "of-an-older-one": b"x"}
    r, out = releases(files, "v0.10.0", args=("try", "--only", "try.xz"), folder="dist"); is_(f"works: {r.stderr}", r.returncode, 0)
    is_("the list", list_of(out), {"try": sum_of(two), "try.xz": sum_of(packed), "#try.xz": sum_of(two), "try.from-v0.9.9.delta": sum_of((out / "try.from-v0.9.9.delta").read_bytes())}); is_("small", (out / "try.from-v0.9.9.delta").stat().st_size < 400, True)
    fails(*releases({**files, "try": two + b"x"}, "v0.10.0", args=("try", "--only", "try.xz"), folder="dist"), "try.xz isn't the same as try")
    fails(*releases(files, "v0.9.8", args=("try",)), "v0.9.9 is on GitHub already, and v0.9.8 isn't newer")

@check
def looking_before_a_release():
    def look(folder=HERE / "../update", path=None): r = subprocess.run([folder / "release_deltas.py", "--check"], capture_output=True, text=True, env=env(PATH=path) if path else env()); return r.returncode, r.stdout, r.stderr
    is_("all is there", look(), (0, "", "")); real = {t: shutil.which(t) for t in ("curl", "cc", "zstd", "xz", "tar", "sha256sum", "env", "python3")}
    for without in "curl", "cc", "zstd", "xz":
        path = Path(tempfile.mkdtemp(dir=WORK)); [(path / t).symlink_to(at) for t, at in real.items() if t != without]; is_(f"no {without}", look(path=path), (1, "", f"release_deltas.py: install {without} first: the deltas are made with it\n"))
    for without in "make_delta.py", "apply_delta.c", "pogue_update.c", "pogue_update.h", "zstddeclib.c", "tweetnacl.c", "tweetnacl.h":
        to = WORK / f"without {without}"; shutil.copytree(HERE / "../update", to); (to / without).unlink(); is_(f"no {without}", look(to), (1, "", f"release_deltas.py: {to} is too old: it has no {without}\n"))

@check
def releasing_goes_wrong():
    a, b = archive("try-pogue2"), archive("try-pogue3"); base = f"{FILES}try-pogue2/"; files = {FILE: b}
    def github(): on_github(("try-pogue2", {FILE: a}))
    github(); fails(*releases(files, args=(FILE, "missing.tar.xz")), "has no missing.tar.xz"); fails(*releases(files, "try-pogue1"), "try-pogue1 isn't newer"); fails(*releases({FILE: b[:-50]}), "can't be unpacked")
    for status in 404, 500, 403: github(); answers[API] = status, {}, b"{}"; fails(*releases(files), "curl failed")
    github(); answers[API] = 200, {}, b"{}<html>"; fails(*releases(files), ""); github(); answers[API] = 200, {}, json.dumps([{"tag_name": "../x", "draft": False, "prerelease": False, "published_at": "1", "assets": []}]).encode(); fails(*releases(files), "isn't a release's tag")
    github(); answers[f"{base}{FILE}?sig=a%2Fb&x=1"] = 200, {}, a[:-1] + b"x"; fails(*releases(files), "doesn't have the checksum it was published with")
    for list_ in b"", b"no list", f"{'0' * 64}  other\n".encode(), f"{'0' * 64}  {FILE}\n{'1' * 64}  {FILE}\n".encode(): on_github(("try-pogue2", {FILE: a, LIST: list_ or b"\n"})); fails(*releases(files), "has no checksum of")
    # tools that do wrong: the delta's own check, and then the runners' code, tell
    def with_tool(name, script): to = Path(tempfile.mkdtemp(dir=WORK)); (to / name).write_text(f"#!/bin/bash\nreal={shutil.which(name)}\n{script}"); (to / name).chmod(0o755); return f"{to}:{os.environ['PATH']}"
    github(); fails(*releases(files, PATH=with_tool("cc", "exit 1")), "cc failed"); fails(*releases(files, PATH=with_tool("zstd", "exit 1")), "failed")
    r, out = releases(files, PATH=with_tool("zstd", '[[ " $* " = *" -19 "*" --patch-from="* ]] || exec $real "$@"; $real "$@"; for last; do :; done; printf x | dd of="$last" bs=1 seek=$(($(stat -c %s "$last") - 9)) conv=notrunc status=none')); fails(r, out, "make_delta.py failed")
    # (a program that says that all is well)
    fails(*releases(files, PATH=with_tool("cc", """for last; do out=$prev; prev=$last; done; printf '#!/bin/sh\\nfor i; do case $i in */made) echo x > "$i.0";; esac; done; echo made\\n' > "$out"; chmod +x "$out"
""")), "doesn't make the new release")
    r, out = releases(files); is_(f"and then it works: {r.stderr}", r.returncode, 0)

@check
def releasing_with_a_list():
    a, b, other = archive("try-pogue2"), archive("try-pogue3"), archive("try-pogue3", big=1 << 16); second = FILE.replace("try", "other"); files = {FILE: b, second: other, "plain": b"plain"}
    entry = lambda name, data, sum=None: f"{name.split('-')[0]} try-pogue3 {sum or sum_of(data)} 0 https://github.com{REPO}/download/try-pogue3/{name}\n"
    head = f"# a list\n# ---- entries\n\n"; patches = f"patches 1b2f {'5' * 64} 0 https://example.com/patches.zip\n"; list_ = WORK / "downloads.txt"; line = lambda data: f"#contents {sum_of(data)} {sum_of(unxz(data))}\n"
    def go(text, *args): on_github(("try-pogue2", {FILE: a, second: a, "plain": b"old"})); list_.write_text(text); return releases(files, args=(*args, "--list", list_))
    text = head + entry(FILE, b) + entry(second, other) + patches
    r, out = go(text, FILE, second, "plain"); is_(f"works: {r.stderr}", (r.returncode, list_.read_text()), (0, text + line(b) + line(other)))
    is_("as in SHA256SUMS", (list_of(out)[FILE], list_of(out)[f"#{FILE}"]), tuple(line(b).split()[1:]))
    # only the files that are updated so, and never an older release's
    r, out = go(text + line(a), FILE); is_(f"works: {r.stderr}", (r.returncode, list_.read_text()), (0, text + line(b)))
    on_github(); list_.write_text(text); r, out = releases(files, args=(FILE, "--list", list_)); is_(f"the first one: {r.stderr}", (r.returncode, list_.read_text()), (0, text + line(b)))
    for wrong in head, head + entry(second, other), head + entry(FILE, a), "# " + entry(FILE, b), head + entry(FILE, b).replace(FILE, "another.tar.xz"):
        fails(*go(wrong, FILE), f"has no entry with the checksum of {FILE}"); is_("the list is as it was", list_.read_text(), wrong)

def a_real_pair(where, *files):
    """The program made for this test goes to PROGRAM's place, and that beside it, so that the delta has the real ones to do."""
    global archive
    tags = "try-pogue20", "try-pogue21"; made = []
    for tag, file in zip(tags, files):
        out = WORK / f"{tag}.tar"; names = []
        with tarfile.open(file, "r:xz") as t, tarfile.open(out, "w", format=tarfile.GNU_FORMAT) as to:
            for m in t:
                plain = m.name.removeprefix("./")
                if m.isreg() and (plain == where or plain.split("/", 1)[-1] == where):
                    top = m.name[:len(m.name) - len(where)]; real = t.extractfile(m); m.name += ".real"; to.addfile(m, real)
                    i = tarfile.TarInfo(top + where); i.mode = 0o755; own = program(tag, where); i.size = len(own); to.addfile(i, io.BytesIO(own)); names += [where, where + ".real"]
                else: to.addfile(m, t.extractfile(m) if m.isreg() else None); names.append(plain)
            i = tarfile.TarInfo(top + "files"); strip = top.removeprefix("./"); data = "".join(f"{n.removeprefix(strip)}\n" for n in names).encode(); i.size = len(data); to.addfile(i, io.BytesIO(data))
        run("xz", "-0", "-T4", out); made.append(out.with_name(out.name + ".xz"))
    d = make_delta(*tags, *made); full = made[1].read_bytes(); release(tags[1], full, deltas={tags[0]: d}); folder = HOME / "my runners: 1"; folder.mkdir()
    made[1].unlink()
    whole = HOME / "whole"; whole.mkdir(); subprocess.run(["tar", "-xJf", "-", "-C", whole], input=full, check=True); inside = list(whole.iterdir())
    if len(inside) == 1 and inside[0].is_dir(): whole = inside[0]
    print(f"        {len(d)} bytes, not {len(full)} (packed less than the real one)")
    for how in ["", *filter(None, os.environ.get("WITH", "").split(";"))]:     # (WITH: commands to run it with, as taskset)
        to = folder / f"{counted[0]}"; to.mkdir(); run("tar", "--force-local", "-C", to, "-xf", made[0]); inside = list(to.iterdir())
        if len(inside) == 1 and inside[0].is_dir(): to = inside[0]
        os.sync(); t = time.time(); child = subprocess.Popen([*how.split(), to / where, "update"], stderr=subprocess.PIPE, text=True, env=env(XDG_RUNTIME_DIR=os.environ.get("XDG_RUNTIME_DIR") if how else None), start_new_session=True); most = [0, 0]
        while child.poll() is None:
            all_, own = 0, 0
            for p in filter(str.isdigit, os.listdir("/proc")):     # (what they hold, without the files' cache)
                try:
                    if os.getsid(int(p)) != child.pid: continue
                    held = sum(int(line.split()[1]) for line in open(f"/proc/{p}/status") if line.startswith("RssAnon"))
                    all_ += held; own += held * (int(p) == child.pid)
                except OSError: pass
            most = [max(most[0], own), max(most[1], all_)]; time.sleep(0.01)
        t = time.time() - t; r = subprocess.CompletedProcess([], child.returncode, "", child.stderr.read())
        says(r, 0, "is now try-pogue21"); is_(f"with the delta: {r.stderr}", "can't be used" in r.stderr, False); clean(to); run("diff", "-r", "--no-dereference", whole, to); shutil.rmtree(to)
        print(f"        updated in {t:.1f} s, with {most[0] // 1024} MiB at most in the program, and {most[1] // 1024} in all it runs: {how or 'as it is'}")

def a_real_runner(name, where, given, sums="SHA256SUMS"):
    global REPO, FILE, LIST
    LIST = sums
    REPO, FILE, tag = f"/geoffwoollams/{name}/releases", f"{name}-{ARCH}.tar.xz", f"{name}999"
    folder = HOME / "my runners: 1" / name
    shutil.copytree(given, folder, symlinks=True)
    kept = HOME / f".local/share/pogue/runnerdata/{name}"; kept.mkdir(parents=True); (kept / "save").write_text("mine")
    old = state(folder); new = {**old, where: program(tag, where)}
    data = archive(tag, lambda files: (files.clear(), files.update(new)), where=where)
    (WORK / "run").mkdir(mode=0o700)
    def go(*args):
        r = subprocess.run([folder / where, *args], capture_output=True, text=True, timeout=100, env=env(XDG_RUNTIME_DIR=WORK / "run", DISPLAY=None))
        return r.returncode, r.stdout, r.stderr
    release(tag, data[:-9] + bytes(9), sums=f"{hashlib.sha256(data).hexdigest()}  {FILE}\n".encode())
    is_("a damaged one", go("update"), (1, "", f"{name}: looking for the newest release\n{name}: downloading {tag}\n{name}: the download is damaged, so nothing was changed: try again later\n"))
    is_("the old one", state(folder) == old, True)
    (folder / "holiday.jpg").write_text("mine"); release(tag, data); code, _, err = go("update")
    is_("with a file of the player's", (code, "Move it out of there, then update again" in err), (1, True)); (folder / "holiday.jpg").unlink()
    is_("the old one", state(folder) == old, True)
    version = go("version")[1].split(); code, out, err = go("update")
    is_(f"says {err!r}", (code, out, err.endswith(f" is now {tag}\n"), err.split(" is now ")[0].split()[-1] in version), (0, "", True, True))
    is_("the new one", state(folder) == new, True); is_("a save", (kept / "save").read_text(), "mine"); clean(folder)
    print(err, end="")

if sys.argv[1:] == ["--key"]: print(PUBLIC); shutil.rmtree(WORK, ignore_errors=True); sys.exit()
if sys.argv[1:2] == ["--pair"]:
    pair_ = sys.argv[2:]; checks[:] = [lambda: a_real_pair(*pair_)]; checks[0].__name__ = "a real pair"; sys.argv[1:] = ["=a real pair"]
if sys.argv[1:2] == ["--runner"]:
    real = sys.argv[2:]; checks[:] = [lambda: a_real_runner(*real)]; checks[0].__name__ = real[0]; sys.argv[1:] = [f"={real[0]}"]
def in_a_process(c):
    r = subprocess.run([sys.executable, __file__, f"={c.__name__}"], capture_output=True, text=True, env={**os.environ, "UPDATER": str(updater())})
    lines = r.stdout.splitlines()
    if r.returncode or not lines or not re.match(r"\d+ checks$", lines[-1]): failed.append(c.__name__); lines.append(r.stderr)
    else: counted[0] += int(lines.pop().split()[0])
    print("\n".join(lines), flush=True)
try:
    if not sys.argv[1:]:
        updater()
        with concurrent.futures.ThreadPoolExecutor(8) as pool: list(pool.map(in_a_process, checks))
    for c in checks:
        if not any(w == f"={c.__name__}" if w[0] == "=" else w in c.__name__ for w in sys.argv[1:]): continue
        shutil.rmtree(HOME, ignore_errors=True); HOME.mkdir(); asked.clear()
        try: c(); print("ok     ", c.__name__.replace("_", " "))
        except Exception as e:
            failed.append(c.__name__); print("FAILED ", c.__name__.replace("_", " "), "\n       ", type(e).__name__, e)
finally:
    subprocess.run(["chmod", "-R", "u+rwX", WORK]); shutil.rmtree(WORK, ignore_errors=True)
print(f"{counted[0]} checks" + (f", failed in: {', '.join(failed)}" if failed else ""))
sys.exit(bool(failed))
