#!/usr/bin/env python3
"""Change the system image so Android starts faster and more steadily.

usage: patch.py <image root>      (files are changed in place; one already fixed is left alone)

Each fix is made only where exactly the expected code is found once; anything else stops the build.

libhidlbase: Waydroid's "Always re-new ServiceManager" patch makes defaultServiceManager1_2() drop
  and remake the process's one connection to hwservicemanager on every call. Two threads calling it
  at once can use the connection as the other drops it: system_server crashes and starts again. The
  patch was for switching to the host's binder, which is never there here. This puts back Android's
  own behaviour: a connection that is there already is used.
libbinder: a process that looks for servicemanager just before it is up sleeps for a whole second
  (defaultServiceManager(), "Waiting 1s on context object"). This makes it look again after 2 ms.
init: every change of a persist.* setting waits for the disk twice, and all other settings wait for
  that: up to seconds in all on a busy disk. The file is still replaced in one step (rename), so
  only a power cut at that moment could lose the latest settings.
init.rc: leaves out start-up self-tests of the encryption library, and vold's checkpoint checks (for
  undoing a failed system update, which never happens here).
"""
import re
import subprocess
import sys
from pathlib import Path

NOP5 = b"\x0f\x1f\x44\0\0"


def plt(path):
    """Where calls to other libraries' functions go: name -> address."""
    out = subprocess.run(["objdump", "-d", "-j", ".plt", path], capture_output=True, text=True, check=True).stdout
    return {m[2]: int(m[1], 16) for m in re.finditer(r"^([0-9a-f]+) <(\w+)@plt>:", out, re.M)}


def rel32(data, at):
    return int.from_bytes(data[at:at + 4], "little", signed=True)


def hidl(data, path):
    """test sm; je clear; <drop the old one>  ->  test sm; jne have; jmp clear"""
    code = {
        # load sm; test; je +0x13; drop the old one; clear: ... access(); test; je have; return null
        2: rb"\x48\x8b\x2b\x48\x85\xed(\x74\x13\x48\x8b|\x75.\xeb\x11)\x45\x00\x48\x8b\x78\xe8\x48\x01\xef\x48\x89\xde\xe8.{4}"
           rb"\x48\x3b\x2b\x74\x05.{5}\x48\xc7\x03\0\0\0\0.{23,36}?\xe8.{4}\x85\xc0(\x74.)\x49\xc7\x06\0\0\0\0",
        1: rb"\x8b\x3e\x85\xff(\x74\x13\x8b\x07|\x75.\xeb\x11)\x8b\x40\xf4\x89\x74\x24\x04\x01\xf8\x89\x04\x24\xe8.{4}"
           rb"\x8a\x55\x0c\x3b\x3e\x74\x08.{8}.{14}\xc7\x06\0\0\0\0.{14}\xe8.{4}\x85\xc0(\x74.)\x8b\x75\x08",
    }[data[4]]
    m = once(code, data, path)
    drop, checked = m.start(1), m.start(2)
    jump = checked + 2 + data[checked + 1] - (drop + 2)
    if not 0 < jump < 128:
        sys.exit(f"{path}: the jump is too far")
    return {drop: bytes([0x75, jump, 0xEB, 0x11])}


def binder(data, path):
    """__android_log_print(...); ~String8(); sleep(1)  ->  usleep(2000)"""
    m = once(rb"\x31\xc0\xe8.{4}\x4c\x89\xe7\xe8.{4}(\xbf(?:\x01\0\0\0|\xd0\x07\0\0)\xe8.{4})", data, path)
    at, f = m.start(1), plt(path)
    if data[at + 1] == 0xD0:
        return {}
    call = rel32(data, at + 6) + f["usleep"] - f["sleep"]
    return {at: b"\xbf" + (2000).to_bytes(4, "little") + b"\xe8" + call.to_bytes(4, "little", signed=True)}


def init(data, path):
    """The two fsync() calls of WritePersistentPropertyFile()  ->  nothing"""
    file = once(rb"\x84\xc0\x0f\x84.{4}\x8b\x7c\x24\x18(\xe8.{4}|\x0f\x1f\x44\0\0)\xe8.{4}\x49\x89\xc6", data, path)
    folder = once(rb"\x8b\x7c\x24\x10\x85\xff\x78\x21(\xe8.{4}|\x0f\x1f\x44\0\0)\x0f\x57\xc0", data, path)
    a, b = file.start(1), folder.start(1)
    if data[a:a + 5] == NOP5:
        return {}
    # Both must call the same function, and that must be fsync.
    first = re.search(rb"\xe8", data[a:a + 1]) and a + 5 + rel32(data, a + 1)
    if first != b + 5 + rel32(data, b + 1) or first + segment(data, a) != plt(path)["fsync"]:
        sys.exit(f"{path}: those are not calls to fsync")
    return {a: NOP5, b: NOP5}


def segment(data, at):
    """What to add to a place in the file for its address in memory (64-bit)."""
    start, size, n = int.from_bytes(data[32:40], "little"), *(int.from_bytes(data[o:o + 2], "little") for o in (54, 56))
    for h in range(start, start + size * n, size):
        kind = int.from_bytes(data[h:h + 4], "little")
        offset, address, _, length = (int.from_bytes(data[h + o:h + o + 8], "little") for o in (8, 16, 24, 32))
        if kind == 1 and offset <= at < offset + length:
            return address - offset
    sys.exit("damaged program")


def once(code, data, path):
    found = list(re.finditer(code, data, re.S))
    if len(found) != 1:
        sys.exit(f"{path}: the code to fix was found {len(found)} times, not once; has Waydroid changed it?")
    return found[0]


def init_rc(data, path):
    """Blanks lines, keeping the file's length"""
    lines = list(re.finditer(rb"^    exec_start boringssl_self_test\w+$|^    exec - system system -- /system/bin/vdc checkpoint "
                             rb"(?:markBootAttempt|prepareCheckpoint)$", data, re.M))
    done = len(re.findall(rb"^#{20,}$", data, re.M))
    if len(lines) + done != 6:
        sys.exit(f"{path}: found {len(lines)} lines to leave out, not 6; has Waydroid changed it?")
    return {m.start(): b"#" * len(m[0]) for m in lines}


vndk = "system/apex/com.android.vndk.current"
FILES = {f"{d}/libhidlbase.so": hidl for d in ("system/lib", "system/lib64", f"{vndk}/lib", f"{vndk}/lib64")}
FILES |= {"system/lib64/libbinder.so": binder, "system/bin/init": init,
          "system/etc/init/hw/init.rc": init_rc}

root = Path(sys.argv[1])
for name, fix in FILES.items():
    path = root / name
    data = path.read_bytes()
    if path.suffix != ".rc" and data[:4] != b"\x7fELF":
        sys.exit(f"{path}: not a program")
    changes = {at: new for at, new in fix(data, path).items() if data[at:at + len(new)] != new}
    with open(path, "r+b") as f:
        for at, new in changes.items():
            f.seek(at)
            f.write(new)
    print(f"{name}: {'fixed' if changes else 'already fixed'}")
