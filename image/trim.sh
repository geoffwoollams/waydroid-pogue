#!/bin/bash
# Make a trimmed, compressed (EROFS) copy of a Waydroid system image. Needs root.
# usage: trim.sh <system.img in> <system.img out> [compression, default lz4hc]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
in=$1 out=$2 comp=${3:-lz4hc}
work=$(mktemp -d)
mkdir "$work/in" "$work/root"
cleanup() { sudo umount "$work/in" 2>/dev/null || true; sudo rm -rf "$work"; }
trap cleanup EXIT
sudo mount -o loop,ro "$in" "$work/in"
sudo cp -a "$work/in/." "$work/root/"
sudo umount "$work/in"
grep -vE '^\s*(#|$)' "$here/remove.txt" | while read -r p; do
  if [ -e "$work/root/$p" ]; then sudo rm -rf "$work/root/$p"; else echo "absent: $p" >&2; fi
done
if [ -f "$here/build.prop.add" ]; then
  sudo sh -c "cat '$here/build.prop.add' >> '$work/root/system/build.prop'"
fi
overlay=${OVERLAY:-$here/overlay}
if [ -d "$overlay" ]; then
  sudo cp -r --preserve=mode "$overlay/." "$work/root/"
fi
sudo du -sh "$work/root/system"
rm -f "$out"
sudo mkfs.erofs -z"$comp" -T0 "$out" "$work/root" >/dev/null
sudo chown "$(id -u):$(id -g)" "$out"
ls -la "$out"
