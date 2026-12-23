#!/usr/bin/env python3
"""Copy the licence texts of the Rust libraries in the runtime into <out dir>/<name>-<version>/.
usage: crate-licenses.py <out dir> [target]"""
import json, pathlib, shutil, subprocess, sys

repo = pathlib.Path(__file__).resolve().parent.parent
out = pathlib.Path(sys.argv[1])
target = sys.argv[2] if len(sys.argv) > 2 else "x86_64-unknown-linux-gnu"
tree = subprocess.run(["cargo", "tree", "-e", "normal", "--target", target, "--prefix", "none", "--format", "{p}"],
                      cwd=repo, check=True, capture_output=True, text=True).stdout
used = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
meta = json.loads(subprocess.run(["cargo", "metadata", "--format-version", "1"], cwd=repo, check=True, capture_output=True, text=True).stdout)
for p in meta["packages"]:
    if (p["name"], "v" + p["version"]) not in used or p["name"] == "waydroid-pogue":
        continue
    d = out / f"{p['name']}-{p['version']}"
    d.mkdir(parents=True)
    (d / "license.txt").write_text(f"{p['name']} {p['version']}: {p['license']}\n{p['repository'] or ''}\n")
    texts = [f for f in pathlib.Path(p["manifest_path"]).parent.iterdir() if f.is_file() and f.name.upper().startswith(("LICEN", "COPYING", "NOTICE", "UNLICENSE"))]
    for f in texts:
        shutil.copyfile(f, d / f.name)
    if not texts:
        print(f"no licence text in {p['name']} ({p['license']})", file=sys.stderr)
