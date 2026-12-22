#!/bin/bash
# Build waydroid-pogue's Android image from Waydroid's official LineageOS 20 (Android 13) one.
# usage: image/build.sh <system.img> <vendor.img> <out dir>
#   (the official images unzipped: Waydroid's x86_64 VANILLA system and MAINLINE vendor)
# Writes <out>/system.img and vendor.img (EROFS), their .xz downloads and SHA256SUMS.
# Needs root (mounts, and keeping file owners) and erofs-utils.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$here")
system=$1 vendor=$2 out=$3
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

"$repo/agent/build.sh" "$work/overlay" >/dev/null
OVERLAY="$work/overlay" "$here/trim.sh" "$system" "$out/system.img" none
REMOVE="$here/remove-vendor.txt" OVERLAY=/nonexistent "$here/trim.sh" "$vendor" "$out/vendor.img" none

cd "$out"
# The images hold plain files: xz then makes a much smaller download than from ones already
# compressed with lz4, and Android runs from an unpacked copy anyway.
pids=()
for f in system.img vendor.img; do xz -k -f --x86 --lzma2=preset=9,dict=128MiB "$f" & pids+=($!); done
for p in "${pids[@]}"; do wait "$p"; done
sha256sum system.img vendor.img system.img.xz vendor.img.xz > SHA256SUMS
ls -la
