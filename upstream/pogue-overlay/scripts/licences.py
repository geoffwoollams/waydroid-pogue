#!/usr/bin/env python3
"""Checks that every crate the core uses may be linked into GPL-2.0-only programs, and writes THIRD-PARTY.md with the
licences a program that has the overlay in it must pass on. With --check it only says whether that file is current."""
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
# Apache-2.0 alone isn't here: it can't be combined with GPL-2.0-only.
FINE = {'MIT', '0BSD', 'Zlib', 'Unicode-3.0', 'BSD-2-Clause', 'BSD-3-Clause', 'ISC', 'CC0-1.0', 'Unlicense'}
PREFERRED = ['MIT', '0BSD', 'Zlib', 'Unicode-3.0']


def choose(expression):
    """The licences used of an SPDX expression: all of its ANDs, the first fine one of its ORs."""
    chosen = []
    for part in re.split(r'\s+AND\s+', expression.replace('/', ' OR ')):
        options = [o for o in re.split(r'\s+OR\s+', part.strip(' ()')) if o in FINE]
        if not options:
            return None
        chosen.append(min(options, key=lambda o: PREFERRED.index(o) if o in PREFERRED else 99))
    return chosen


metadata = json.loads(subprocess.run(
    ['cargo', 'metadata', '--locked', '--format-version', '1', '--filter-platform', 'x86_64-unknown-linux-gnu',
     '--manifest-path', ROOT / 'core/Cargo.toml'], check=True, capture_output=True, text=True).stdout)
crates = sorted((p for p in metadata['packages'] if p['name'] != 'pogue-overlay'), key=lambda p: p['name'])
used = {node['id'] for node in metadata['resolve']['nodes']}
bad, rows, texts = [], [], {}
for crate in (c for c in crates if c['id'] in used):
    licence = choose(crate['license'] or '')
    if not licence:
        bad.append(f"{crate['name']} {crate['version']}: {crate['license']}")
        continue
    macro = any('proc-macro' in t['kind'] for t in crate['targets'])
    rows.append(f"| {crate['name']} | {crate['version']} | {crate['license']} | {' and '.join(licence)} |"
                f"{' only while building |' if macro else ' |'}")
    folder = pathlib.Path(crate['manifest_path']).parent
    files = sorted(f for f in folder.iterdir() if re.match(r'(licen[cs]e|copying|unicode)', f.name, re.I) and f.is_file())
    # the texts of the licences chosen, not of the others on offer
    files = [f for f in files if not re.search(r'apache|unlicense', f.name, re.I) or len(files) == 1]
    for f in files:
        texts.setdefault(f.read_text().strip(), []).append(crate['name'])
if bad:
    sys.exit('not compatible with GPL-2.0-only programs:\n  ' + '\n  '.join(bad))

out = ['# What is in pogue-overlay that others made', '',
       'Made by `scripts/licences.py`. pogue-overlay itself is under LGPL-3.0-or-later (COPYING.LIB) with the term in NOTICE. Everything here may be',
       'combined with GPL-2.0-only programs. A program that has the overlay in it passes these notices on.', '',
       '| Crate | Version | Its licence | Used under | |', '|---|---|---|---|---|', *rows, '',
       "The Rust standard library is in it too: MIT or Apache-2.0, used under MIT. Copyright (c) The Rust Project Contributors.", '',
       '**Fonts**, in `core/fonts`, cut down to the characters needed: Noto Sans (Copyright 2015 Google LLC),',
       'Noto Sans Devanagari (Copyright 2015 Google Inc.), Noto Sans Thai (Copyright 2016 Google Inc.), Noto Sans Arabic',
       '(Copyright 2015-2020 Google LLC) and Noto Sans CJK (Copyright 2014-2021 Adobe). SIL Open Font License 1.1: `core/fonts/OFL.txt`. It lets any program',
       'include them; the fonts themselves stay under it.', '',
       '**Zstandard** 1.5.7, its decoder only, in `update/zstddeclib.c`: Copyright (c) Meta Platforms, Inc. and affiliates. BSD-3-Clause OR GPL-2.0-only,',
       'used under BSD-3-Clause. Its functions have other names here. A runner that has its `update` command from here has it in it.', '',
       '**TweetNaCl** 20140427, in `update/tweetnacl.c` and `update/tweetnacl.h`: by Daniel J. Bernstein, Bernard van Gastel, Wesley Janssen, Tanja Lange,',
       'Peter Schwabe and Sjaak Smetsers. Public domain. A runner that has its `update` command from here has it in it.', '',
       '**SDL3** is not in it: the helper uses the host\'s. The demo has it built in (Zlib licence).', '', '## The texts', '']
for text, names in sorted(texts.items(), key=lambda t: t[1]):
    out += [f"### {', '.join(names)}", '', '```', text.replace('```', "'''"), '```', '']
out += ['### Zstandard', '', '```', (ROOT / 'update/zstd-LICENSE').read_text().strip(), '```', '']
out = '\n'.join(out)
target = ROOT / 'THIRD-PARTY.md'
if '--check' in sys.argv:
    if not target.exists() or target.read_text() != out:
        sys.exit('THIRD-PARTY.md is not current: run scripts/licences.py')
else:
    target.write_text(out)
print(f'{len(rows)} crates, all compatible with GPL-2.0-only programs')
