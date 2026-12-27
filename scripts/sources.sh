#!/bin/bash
# Pack the source of the images' GPL, LGPL and MPL parts (image/sources.txt) into <out dir>/third-party-sources.tar.xz.
# usage: scripts/sources.sh <out dir>
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
out=$(realpath -m "$1")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/sources"
fetch() { # name url commit: checked by git itself, as the commit names its content
  local d="$work/sources/$1"
  git init -q "$d"
  git -C "$d" fetch -q --depth 1 "$2" "$3"
  git -C "$d" -c advice.detachedHead=false checkout -q FETCH_HEAD
  [ "$(git -C "$d" rev-parse HEAD)" = "$3" ]
  rm -rf "$d/.git"
}
pids=()
while read -r name _ url commit; do fetch "$name" "$url" "$commit" & pids+=($!); done < <(grep -vE '^(#|$)' "$repo/image/sources.txt")
for p in "${pids[@]}"; do wait "$p"; done
cp "$repo/image/sources.txt" "$repo/image/phone.py" "$work/sources/" # (phone.py changes one name in alsa-plugins' library)
cp -r "$repo/patches/alsa-plugins" "$work/sources/alsa-plugins-patches" # (x86_64's is built with these, by image/sound)
cp -r "$repo/image/sound" "$work/sources/alsa-plugins-build"
tar -C "$work" --owner=0 --group=0 --mtime=@0 --sort=name -cf - sources | xz -T0 -6 > "$out/third-party-sources.tar.xz"
ls -la "$out/third-party-sources.tar.xz"
