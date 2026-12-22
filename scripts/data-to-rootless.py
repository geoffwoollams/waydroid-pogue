#!/usr/bin/env python3
"""Convert Android data made by waydroid-pogue running as root, so that it can run as the player.

usage: sudo scripts/data-to-rootless.py <player> <data folder>     (Android stopped)

It changes the owners of the files (and the ids in their ACLs) to the ones src/userns.rs
gives Android's users. It can be run again if interrupted.
"""
import os, pwd, stat, struct, sys

# As in src/userns.rs: (first Android id, how many), one after the other from the first spare id
RANGES = [(0, 10000), (10000, 5000), (20000, 5000), (30000, 5000), (40000, 5000), (50000, 5000),
          (60000, 5536), (90000, 10000)]
SYSTEM = 1000
ACLS = ("system.posix_acl_access", "system.posix_acl_default")


def first_spare(file, user):
    for line in open(file):
        who, first, count = line.strip().split(":")
        if who in (user.pw_name, str(user.pw_uid)) and int(count) > sum(n for _, n in RANGES):
            return int(first)
    sys.exit(f"{user.pw_name} has no spare ids in {file}: run `waydroid-pogue setup` first")


def mapper(spare, me):
    def to_host(i):
        if i >= spare or (i == me and me != SYSTEM):
            return i  # done already
        if i == SYSTEM:
            return me
        host = spare
        for first, count in RANGES:
            if first <= i < first + count:
                return host + i - first
            host += count
        sys.exit(f"no place for Android's id {i}")
    return to_host


def convert(path, uid, gid):
    st = os.lstat(path)
    new = uid(st.st_uid), gid(st.st_gid)
    link = stat.S_ISLNK(st.st_mode)
    acls = {}
    for name in () if link else ACLS:
        try:
            old = os.getxattr(path, name)
        except OSError:
            continue
        out = old[:4]
        for tag, perm, i in struct.iter_unpack("<HHI", old[4:]):
            out += struct.pack("<HHI", tag, perm, uid(i) if tag == 2 else gid(i) if tag == 8 else i)
        if out != old:
            acls[name] = out
    if new != (st.st_uid, st.st_gid):
        os.chown(path, *new, follow_symlinks=False)
        if not link:
            os.chmod(path, stat.S_IMODE(st.st_mode))  # chown takes setuid and setgid away
    for name, value in acls.items():
        os.setxattr(path, name, value)


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    user, data = pwd.getpwnam(sys.argv[1]), sys.argv[2]
    if os.path.islink(data) or not os.path.isdir(os.path.join(data, "app")):
        sys.exit(f"{data} is not Android's data folder")
    if os.path.exists("/run/waydroid-pogue/state.json"):
        sys.exit("stop Android first: sudo waydroid-pogue stop")
    spares = first_spare("/etc/subuid", user), first_spare("/etc/subgid", user)
    if min(spares) < 100000:
        sys.exit("spare ids below 100000 overlap Android's own; can't convert")
    uid, gid = mapper(spares[0], user.pw_uid), mapper(spares[1], user.pw_gid)
    n = 0
    for folder, folders, files in os.walk(data, onerror=lambda e: sys.exit(str(e))):
        for name in folders + files:
            convert(os.path.join(folder, name), uid, gid)
            n += 1
    convert(data, uid, gid)
    print(f"{n} files converted")


main()
