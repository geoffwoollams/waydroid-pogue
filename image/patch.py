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
MediaProvider.apk: after every start the shared storage (/sdcard) comes a whole second late. Before Android mounts it,
  MediaProvider looks whether its FUSE daemon runs, which it never does yet at the first look, and sleeps a second before
  the next of five. Now it looks again after 15, 62, 250, 1000 and 4000 ms: as patient in all. Installing a game waits
  for that storage, so the first install after a start took a second longer. (The APK's signature no longer fits its
  contents, which Android doesn't look at for what is in its own image.)
Generic.kcm, Virtual.kcm: a controller's middle button would go to the home screen, and so end the game, in every game
  that has no use for it. Now it does nothing there.
"""
import hashlib
import re
import struct
import subprocess
import sys
import zlib
from pathlib import Path

NOP5 = b"\x0f\x1f\x44\0\0"
NOP_ARM = b"\x1f\x20\x03\xd5"


def is_arm(data):
    return data[18] in (0x28, 0xB7)  # e_machine: 32- and 64-bit ARM


def word(data, at):
    return int.from_bytes(data[at:at + 4], "little")


def arm_plt(data, path):
    """The same as plt() for a 64-bit ARM program, whose stubs objdump has no names for: name -> address."""
    def number(at, size):
        return int.from_bytes(data[at:at + size], "little")
    table, size, count, names = number(40, 8), *(number(o, 2) for o in (58, 60, 62))
    sections = {}
    for i in range(count):
        h = table + size * i
        sections[i] = [number(h, 4), *(number(h + o, 8) for o in (16, 24, 32))]  # name, address, offset, size
    def text(at):
        return data[at:data.index(b"\0", at)].decode()
    where = {text(sections[names][2] + n): rest for n, *rest in sections.values()}
    # the slots the stubs jump through, by the relocations that fill them
    _, rela, length = where[".rela.plt"]
    slots = {}
    for r in range(rela, rela + length, 24):
        symbol = where[".dynsym"][1] + 24 * (number(r + 8, 8) >> 32)
        slots[number(r, 8)] = text(where[".dynstr"][1] + number(symbol, 4))
    address, offset, length = where[".plt"]
    found = {}
    for i in range(0, length - 4, 4):
        adrp, ldr = word(data, offset + i), word(data, offset + i + 4)
        if adrp & 0x9F00001F == 0x90000010 and ldr & 0xFFC003FF == 0xF9400211:  # adrp x16; ldr x17, [x16, #n]
            pages = (adrp >> 5 & 0x7FFFF) << 2 | adrp >> 29 & 3
            slot = ((address + i) & ~0xFFF) + ((pages ^ 0x100000) - 0x100000) * 0x1000 + (ldr >> 10 & 0xFFF) * 8
            if slot in slots:
                found[slots[slot]] = address + i
    return found


def arm_call(data, at, to=None):
    """The address a bl at this place in the file calls, or with `to`, the bl that calls that address."""
    here = at + segment(data, at)
    if to is not None:
        return (0x94000000 | (to - here) // 4 & 0x3FFFFFF).to_bytes(4, "little")
    code = word(data, at)
    return here + (((code & 0x3FFFFFF) ^ 0x2000000) - 0x2000000) * 4 if code >> 26 == 0x25 else None


def plt(path):
    """Where calls to other libraries' functions go: name -> address."""
    out = subprocess.run(["objdump", "-d", "-j", ".plt", path], capture_output=True, text=True, check=True).stdout
    return {m[2]: int(m[1], 16) for m in re.finditer(r"^([0-9a-f]+) <(\w+)@plt>:", out, re.M)}


def rel32(data, at):
    return int.from_bytes(data[at:at + 4], "little", signed=True)


def hidl(data, path):
    """test sm; je clear; <drop the old one>  ->  test sm; jne have; jmp clear"""
    if is_arm(data):
        return hidl_arm(data, path)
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
    if is_arm(data):
        return binder_arm(data, path)
    m = once(rb"\x31\xc0\xe8.{4}\x4c\x89\xe7\xe8.{4}(\xbf(?:\x01\0\0\0|\xd0\x07\0\0)\xe8.{4})", data, path)
    at, f = m.start(1), plt(path)
    if data[at + 1] == 0xD0:
        return {}
    call = rel32(data, at + 6) + f["usleep"] - f["sleep"]
    return {at: b"\xbf" + (2000).to_bytes(4, "little") + b"\xe8" + call.to_bytes(4, "little", signed=True)}


def init(data, path):
    """The two fsync() calls of WritePersistentPropertyFile()  ->  nothing"""
    if is_arm(data):
        return init_arm(data, path)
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


def hidl_arm(data, path):
    """cbz sm, clear; <drop the old one>  ->  cbnz sm, have; b clear"""
    if data[4] == 2:
        # ldr x19, [x22]; cbz x19, clear; ldr x8, [x19]; mov x1, x22; ldur; add; bl decStrong; clear: ldr x8, [x22];
        # cmp x19, x8; b.eq; bl; ... str xzr, [x22]; bl access; cbz w0, have; mov x0, x21; str xzr, [x24]
        m = once(rb"\xd3\x02\x40\xf9(\xd3\0\0\xb4\x68\x02\x40\xf9|.{3}\xb5\x05\0\0\x14)\xe1\x03\x16\xaa.{12}"
                 rb"\xc8\x02\x40\xf9\x7f\x02\x08\xeb.{36}\xdf\x02\0\xf9.{4}(.{3}\x34)\xe0\x03\x15\xaa\x1f\x03\0\xf9", data, path)
        drop, checked = m.start(1), m.start(2)
        words = checked + (word(data, checked) >> 5 & 0x7FFFF) * 4 - drop >> 2
        if not 0 < words < 0x40000:
            sys.exit(f"{path}: the jump is too far")
        return {drop: (0xB5000013 | words << 5).to_bytes(4, "little") + b"\x05\0\0\x14"}
    # The same in Thumb code: ldr r5, [r4]; cbz r5, clear; ldr r0, [r5]; mov r1, r4; ldr; add; blx decStrong;
    # clear: ldr r0, [r4]; cmp r5, r0; beq; blx; ... movs r1, #6; blx access; cbz r0, have; mov r0, r6; str r5, [r8]
    m = once(rb"\x25\x68(\x35\xb1\x28\x68|.\xb9\x05\xe0)\x21\x46.{10}\x20\x68\x85\x42.{24}\x06\x21.{4}(.\xb1)\x30\x46"
             rb"\xc8\xf8\0\x50", data, path)
    drop, checked = m.start(1), m.start(2)
    halves = (checked + 4 + (data[checked] >> 3) * 2 - (drop + 4)) // 2
    if not 0 < halves < 32 or data[checked] & 7:
        sys.exit(f"{path}: the jump is too far")
    return {drop: bytes([halves << 3 | 5, 0xB9, 0x05, 0xE0])}


def binder_arm(data, path):
    # mov w0, #1; bl sleep; ldur x8, [x29, #-16]; cbnz x8
    m = once(rb"(\x20\0\x80\x52|\0\xfa\x80\x52).{3}[\x94-\x97]\xa8\x03\x5f\xf8.{3}\xb5", data, path)
    at, f = m.start(1), arm_plt(data, path)
    if arm_call(data, at + 4) != f["sleep" if data[at] == 0x20 else "usleep"]:
        sys.exit(f"{path}: that is not a call to sleep")
    return {at: b"\0\xfa\x80\x52" + arm_call(data, at + 4, f["usleep"])}


def init_arm(data, path):
    # tbz w0, #0; ldr w0, [sp, #24]; bl fsync; bl __errno; ldr w21, [sp, #24]
    file = once(rb"[\0\x20\x40\x60\x80\xa0\xc0\xe0]..\x36\xe0\x1b\x40\xb9(.{4}).{3}[\x94-\x97]\xf5\x1b\x40\xb9", data, path)
    # ldr w0, [sp, #16]; tbnz w0, #31; bl fsync; movi v0.2d, #0; str xzr, [x19, #32]
    folder = once(rb"\xe0\x13\x40\xb9..\xf8\x37(.{4})\0\xe4\0\x6f\x7f\x12\0\xf9", data, path)
    f = arm_plt(data, path)["fsync"]
    for at in (file.start(1), folder.start(1)):
        if data[at:at + 4] != NOP_ARM and arm_call(data, at) != f:
            sys.exit(f"{path}: those are not calls to fsync")
    return {file.start(1): NOP_ARM, folder.start(1): NOP_ARM}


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


def media_provider(data, path):
    """Log.i(TAG, "Waiting 1000ms for FUSE start. Count " + n); sleep(1000)  ->  sleep(4000 >> (2 * n))"""
    # classes.dex is stored as it is: it is changed in place, and its sums with it
    local = [m.start() for m in re.finditer(rb"PK\x03\x04", data) if data[m.start() + 30:m.start() + 41] == b"classes.dex"
             and struct.unpack_from("<H", data, m.start() + 26)[0] == 11]
    if len(local) != 1:
        sys.exit(f"{path}: classes.dex was found {len(local)} times, not once")
    local = local[0]
    method, crc, size, _, name, extra = struct.unpack_from("<HxxxxIIIHH", data, local + 8)
    start = local + 30 + name + extra
    dex = bytearray(data[start:start + size])
    if method != 0 or zlib.crc32(dex) != crc:
        sys.exit(f"{path}: classes.dex is compressed or damaged")
    count, table = struct.unpack_from("<II", dex, 0x38)

    def text(i):
        at = struct.unpack_from("<I", dex, table + 4 * i)[0]
        while dex[at] & 0x80:
            at += 1
        return bytes(dex[at + 1:dex.index(b"\0", at + 1)])
    message = [i for i in range(count) if text(i) == b"Waiting 1000ms for FUSE start. Count "]
    if len(message) != 1 or message[0] > 0xFFFF:
        sys.exit(f"{path}: the message of the wait was found {len(message)} times, not once; has MediaProvider changed?")
    # const-string v0, TAG; new-instance v2, StringBuilder; <init>; const-string v3, the message; append; append(I) v2, v1;
    # toString; move-result-object v2; Log.i(v0, v2); const-wide/16 v2, #1000 (or what it is changed to); sleep(v2, v3)
    m = once(rb"(\x1a\x00..\x22\x02..\x70\x10..\x02\x00\x1a\x03" + re.escape(struct.pack("<H", message[0])) +
             rb"\x6e\x20..\x32\x00\x6e\x20..\x12\x00\x6e\x10..\x02\x00\x0c\x02\x71\x20..\x20\x00\x16\x02\xe8\x03|"
             rb"\0{32}\x16\x02\xa0\x0f\xe0\x04\x01\x01\xa4\x02\x02\x04)\x71\x20..\x32\x00", bytes(dex), path)
    # const-wide/16 v2, #4000; shl-int/lit8 v4, v1, #1; shr-long v2, v2, v4
    new = b"\x16\x02\xa0\x0f\xe0\x04\x01\x01\xa4\x02\x02\x04"
    if m[1].endswith(new):
        return {}
    dex[m.start(1):m.end(1)] = new.rjust(len(m[1]), b"\0")
    dex[12:32] = hashlib.sha1(dex[32:]).digest()
    struct.pack_into("<I", dex, 8, zlib.adler32(dex[12:]))
    # the sum of the file, in front of it and in the list at the APK's end
    listed = [m.start() for m in re.finditer(rb"PK\x01\x02", data) if struct.unpack_from("<I", data, m.start() + 42)[0] == local
              and struct.unpack_from("<I", data, m.start() + 16)[0] == crc]
    if len(listed) != 1:
        sys.exit(f"{path}: classes.dex is listed {len(listed)} times, not once")
    new_crc = struct.pack("<I", zlib.crc32(dex))
    return {start: bytes(dex), local + 14: new_crc, listed[0] + 16: new_crc}


def controller_keys(data, path):
    m = once(rb"(?m)^key BUTTON_MODE \{\n +base: +(fallback HOME|none {9})\n\}", data, path)
    return {m.start(1): b"none".ljust(13)}


root = Path(sys.argv[1])
vndk = "system/apex/com.android.vndk.current"
FILES = {f"{d}/libhidlbase.so": hidl for d in ("system/lib", "system/lib64", f"{vndk}/lib", f"{vndk}/lib64")}
FILES |= {"system/lib64/libbinder.so": binder, "system/bin/init": init,
          "system/etc/init/hw/init.rc": init_rc,
          "system/usr/keychars/Generic.kcm": controller_keys, "system/usr/keychars/Virtual.kcm": controller_keys}
media = root / "system/apex/com.android.mediaprovider/priv-app"
FILES |= {str(f.relative_to(root)): media_provider for f in media.glob("*/MediaProvider.apk")}
if not any(fix is media_provider for fix in FILES.values()):
    sys.exit(f"{media}: no MediaProvider.apk; has Waydroid moved it?")

for name, fix in FILES.items():
    path = root / name
    data = path.read_bytes()
    if path.suffix not in (".rc", ".kcm", ".apk") and data[:4] != b"\x7fELF":
        sys.exit(f"{path}: not a program")
    changes = {at: new for at, new in fix(data, path).items() if data[at:at + len(new)] != new}
    with open(path, "r+b") as f:
        for at, new in changes.items():
            f.seek(at)
            f.write(new)
    print(f"{name}: {'fixed' if changes else 'already fixed'}")
