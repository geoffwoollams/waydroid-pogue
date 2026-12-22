#!/usr/bin/env python3
"""Download Android libraries and what they need, from Google's Maven repository and Maven Central.

usage: maven.py <out dir> <group:artifact:version>...
Where versions differ, the highest wins, as in Gradle.
"""
import os
import re
import sys
import urllib.error
import urllib.request
import xml.etree.ElementTree as ET
from concurrent.futures import ThreadPoolExecutor

REPOSITORIES = ["https://dl.google.com/dl/android/maven2", "https://repo1.maven.org/maven2"]

# AndroidX under its old names, still asked for by some libraries beside the new ones.
SUPERSEDED = ["com.android.support", "android.arch.core", "android.arch.lifecycle"]


def get(group, name, version, kind):
    for repo in REPOSITORIES:
        try:
            url = f"{repo}/{group.replace('.', '/')}/{name}/{version}/{name}-{version}.{kind}"
            return urllib.request.urlopen(url, timeout=30).read()
        except urllib.error.HTTPError as e:
            if e.code != 404:
                raise
    sys.exit(f"maven: {group}:{name}:{version}.{kind} not found")


def newness(version):
    return [int(p) if p.isdigit() else -1 for p in re.split(r"[.-]", version)]


def main(out, roots):
    os.makedirs(out, exist_ok=True)
    chosen, seen, todo = {}, set(), [tuple(r.split(":")) for r in roots]

    def needs(library):
        group, name, version = library
        pom = ET.fromstring(re.sub(rb'xmlns="[^"]+"', b"", get(group, name, version, "pom")))
        kind = "aar" if pom.findtext("packaging") == "aar" else "jar"
        found = []
        for d in pom.findall("dependencies/dependency"):
            wanted = (d.findtext("version") or "").strip("[]").split(",")[0]
            if d.findtext("groupId") in SUPERSEDED:
                continue
            if (d.findtext("scope") or "compile") in ("compile", "runtime") and wanted and "$" not in wanted:
                found.append((d.findtext("groupId"), d.findtext("artifactId"), wanted))
        return library, kind, found

    with ThreadPoolExecutor(16) as pool:
        while todo:
            batch = [x for x in dict.fromkeys(todo) if x not in seen]
            seen.update(batch)
            todo = []
            for (group, name, version), kind, found in pool.map(needs, batch):
                if (group, name) not in chosen or newness(version) > newness(chosen[group, name][0]):
                    chosen[group, name] = (version, kind)
                todo += found

        def fetch(item):
            (group, name), (version, kind) = item
            with open(f"{out}/{group}.{name}-{version}.{kind}", "wb") as f:
                f.write(get(group, name, version, kind))

        list(pool.map(fetch, chosen.items()))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2:])
