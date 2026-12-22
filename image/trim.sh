#!/bin/bash
# Make a trimmed, compressed (EROFS) copy of a Waydroid system or vendor image. Needs root.
# usage: trim.sh <image in> <image out> [compression, default lz4hc; none for none]
#   REMOVE    paths to delete, one per line (default: remove.txt; /dev/null for none)
#   PROP_ADD  lines appended to system/build.prop when the image has one (default: build.prop.add)
#   OVERLAY   folder copied over the image's root (default: overlay/, built by agent/build.sh)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
in=$1 out=$2 comp=${3:-lz4hc}
remove=${REMOVE:-$here/remove.txt}
prop_add=${PROP_ADD:-$here/build.prop.add}
overlay=${OVERLAY:-$here/overlay}
work=$(mktemp -d)
mkdir "$work/in" "$work/root"
cleanup() { sudo umount "$work/in" 2>/dev/null || true; sudo rm -rf "$work"; }
trap cleanup EXIT
sudo mount -o loop,ro "$in" "$work/in"
# Waydroid's ext4 images share blocks between files, so they mount read-only: copy out.
sudo cp -a "$work/in/." "$work/root/"
sudo umount "$work/in"
grep -vE '^\s*(#|$)' "$remove" | while read -r p; do
  if [ -e "$work/root/$p" ]; then sudo rm -rf "$work/root/$p"; else echo "absent: $p" >&2; fi
done || true
if [ -s "$prop_add" ] && [ -f "$work/root/system/build.prop" ]; then
  sudo sh -c "cat '$prop_add' >> '$work/root/system/build.prop'"
fi
if [ -d "$overlay" ]; then
  sudo cp -r --preserve=mode "$overlay/." "$work/root/"
fi
if [ -f "$work/root/system/bin/init" ]; then # the system image
  sudo cp -r --preserve=mode "$here/files/." "$work/root/"
  sudo python3 -I "$here/patch.py" "$work/root"
  if sudo grep -rl --include='*.rc' '^ *keycodes ' "$work/root"; then
    echo "a service waits for a key combination, which would stop init (see remove.txt)" >&2; exit 1
  fi
fi
sudo python3 -I "$here/phone.py" "$work/root"
sudo du -sh "$work/root"
rm -f "$out"
# -T0: fixed timestamps, so the same input gives the same image.
sudo mkfs.erofs $([ "$comp" = none ] || echo "-z$comp") -T0 "$out" "$work/root" >/dev/null
sudo chown "$(id -u):$(id -g)" "$out"
ls -la "$out"
