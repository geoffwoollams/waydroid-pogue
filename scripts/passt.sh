#!/bin/bash
# Lay a copy of upstream/passt with patches/passt/ over it into a new folder.
# usage: scripts/passt.sh <new dir>
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
mkdir "$1"
cp -r "$repo/upstream/passt/." "$1"
for p in "$repo"/patches/passt/*.patch; do patch -s -N -F0 --no-backup-if-mismatch -d "$1" -p1 < "$p"; done
