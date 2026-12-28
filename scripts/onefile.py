#!/usr/bin/env python3
"""Make the release's one file from the folder of its archive: the program, then a ZIP with the rest, then a checksum of it all.
The same folder always gives the same file. src/onefile.rs reads it.
usage: onefile.py FOLDER FILE"""
import hashlib, os, sys, zipfile

folder, out = sys.argv[1:]
name, mark = "waydroid-pogue", b"waydroid-pogue sha256 "
with open(os.path.join(folder, name), "rb") as f, open(out, "wb") as to:
    to.write(f.read())
files = sorted(os.path.relpath(os.path.join(d, f), folder) for d, _, fs in os.walk(folder) for f in fs)
with zipfile.ZipFile(out, "a", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for file in files:
        path = os.path.join(folder, file)
        if file == name:
            continue
        if os.path.islink(path):
            sys.exit(f"{file} is a link")
        info = zipfile.ZipInfo(file)
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = (0o100755 if os.access(path, os.X_OK) else 0o100644) << 16
        with open(path, "rb") as f:
            z.writestr(info, f.read())
    z.comment = mark + b"0" * 64
with open(out, "rb+") as f:
    whole = f.read()
    f.seek(-64, os.SEEK_END)
    f.write(hashlib.sha256(whole[:-64]).hexdigest().encode())
os.chmod(out, 0o755)
