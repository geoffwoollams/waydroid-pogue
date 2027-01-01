#!/bin/bash
# Build everything a waydroid-pogue release publishes into dist/<tag>/, and write
# downloads_waydroid.txt for it. Needs root (image mounts), erofs-utils, patch, zip, unzip, xz, zstd, curl, gcc, cargo,
# and docker for the ARM64 runtime and Android's side of NVIDIA's driver.
# usage: scripts/release.sh <tag> <x86_64 system.img> <x86_64 vendor.img> <arm64 system.img> [arm64 vendor.img]
#   without the last, nothing for ARM64 computers is built (the ARM64 system image has the libraries that ARM games need)
#   the images: Waydroid's official LineageOS 20 (Android 13) ones, unzipped: VANILLA system and MAINLINE vendor for both
#   kinds of computer, all of the same build date.
#   every release has all the files, unchanged ones too, and is called waydroid-pogue<N>
#   KEEP_SYSTEM=FILE: the last release's system.img.xz, where nothing in it changed: the same file again, so players needn't download it anew (its delta is a tiny one)
# Then publish dist/<tag>/* as the GitHub release <tag>, and commit downloads_waydroid.txt here and the same file in pogue-data, where
# `waydroid-pogue download` reads it.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
[[ $1 =~ ^waydroid-pogue[0-9]+$ ]] || { echo "the tag is waydroid-pogue<N>" >&2; exit 2; }
tag=$1 system=$2 vendor=$3 arm_system=$4 arm_vendor=${5:-}
out="$repo/dist/$tag"
deltas="$repo/upstream/pogue-overlay/update/release_deltas.py"
[ -x "$deltas" ] || { echo "upstream/pogue-overlay is too old: it has no update/release_deltas.py" >&2; exit 1; }
"$deltas" --check || exit 1
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# pasta (passt project, GPL-2.0-or-later, with patches/passt) and pogue-overlay (LGPL-3.0-or-later): built from upstream/, whose source of
# them the release carries too.
passt=$(awk '$1 == "passt" { print substr($3, 1, 7) }' "$repo/upstream.txt")
pack() { tar -C "${3:-$repo/upstream}" --owner=0 --group=0 --mtime=@0 --sort=name -cJf "$out/$2" "$1"; }
pack pogue-overlay pogue-overlay-source.tar.xz
"$repo/scripts/passt.sh" "$work/passt"
pack passt "passt-$passt-source.tar.xz" "$work" # (with our changes)
make -C "$work/passt" static VERSION="$passt-pogue" >/dev/null

"$repo/scripts/sources.sh" "$out"
[ -n "${NO_UNSTRIPPED:-}" ] || export UNSTRIPPED_ANDROID="$work/unstripped-android"
"$repo/image/nvidia/build.sh" "$system" "$vendor" "$work" "$work/nvidia-build"
"$repo/image/sound/build.sh" "$vendor" "$work/sound" "$work/nvidia-build/prolapse/build/android-work/ndk/android-ndk-r29"
rm -rf "$work/nvidia-build"
"$repo/image/build.sh" "$system" "$vendor" "$work/image" "$work/nvidia.zip" "$work/sound"
mv "$work/image/system.img.xz" "$work/image/vendor.img.xz" "$out/"
[ -z "${KEEP_SYSTEM:-}" ] || cp "$KEEP_SYSTEM" "$out/system.img.xz"
if [ -n "$arm_vendor" ]; then
  "$repo/image/build.sh" "$arm_system" "$arm_vendor" "$work/image-arm64"
  for i in system vendor; do mv "$work/image-arm64/$i.img.xz" "$out/$i-arm64.img.xz"; done
fi
"$repo/image/icu.sh" "$arm_system" "$work/icu70-arm"
"$repo/agent/midi/build.sh" "$work/midi"
[ -n "$arm_vendor" ] || rm -f "$out"/*-arm64.*
pack nvidia/libelf libelf-0.8.13-source.tar.xz # (LGPL: a part of the driver for NVIDIA's cards)

base="https://github.com/geoffwoollams/waydroid-pogue/releases/download/$tag"
line() { [ ! -e "$out/$3" ] || echo "$1 $2 $(sha256sum "$out/$3" | cut -d' ' -f1) 0 $base/$3"; }
list() {
  {
    sed -n '1,/^# ---- entries/p' "$repo/downloads_waydroid.txt"
    echo
    line runtime "$tag" waydroid-pogue-x86_64.tar.xz
    line system "$tag" system.img.xz
    line vendor "$tag" vendor.img.xz
    line runtime/arm64 "$tag" waydroid-pogue-aarch64.tar.xz
    line system/arm64 "$tag" system-arm64.img.xz
    line vendor/arm64 "$tag" vendor-arm64.img.xz
    grep -E '^addon/(houdini|ndk) ' "$repo/downloads_waydroid.txt"
  } > "$work/downloads_waydroid.txt"
}
# The runtime holds the list, for its own `download`; its own lines, which can't be in there yet, come after.
rm -f "$out"/waydroid-pogue-*.tar.xz "$out"/waydroid-pogue "$out"/waydroid-pogue-aarch64
list
mv "$work/downloads_waydroid.txt" "$repo/downloads_waydroid.txt"

# cargo strips as it links: built once with the symbols first, to keep, which the released build then writes over
program="$repo/target/x86_64-unknown-linux-gnu/release/waydroid-pogue"
if [ -z "${NO_UNSTRIPPED:-}" ]; then
  (cd "$repo" && CARGO_PROFILE_RELEASE_STRIP=false cargo --offline --config "target.x86_64-unknown-linux-gnu.rustflags=[\"--remap-path-prefix=$HOME=/build\"]" build --release --quiet)
  cp "$program" "$work/waydroid-pogue-symbols"
fi
# (without this computer's folder names in it)
(cd "$repo" && cargo --offline --config "target.x86_64-unknown-linux-gnu.rustflags=[\"--remap-path-prefix=$HOME=/build\"]" build --release --quiet)
[ -z "$arm_vendor" ] || "$repo/scripts/build-arm64.sh" "$work/arm64"
# for resolving crash reports later: the runtime, pasta, and the libraries of Android's side of NVIDIA's driver
"$repo/scripts/keep-unstripped.sh" "$tag" "$work/waydroid-pogue-symbols=waydroid-pogue=$program" "$work/passt/passt=pasta" \
  ${UNSTRIPPED_ANDROID:+"$UNSTRIPPED_ANDROID=android"}

bundle() { # ARCHITECTURE RUNTIME PASTA ONE-FILE
  local d="$work/runtime-$1"
  mkdir "$d"
  cp "$2" "$d/waydroid-pogue"
  cp "$3" "$d/pasta"   # pasta mode by its name
  cp "$repo/LICENSE" "$repo/NOTICE" "$repo/THIRD-PARTY.md" "$d/"
  cp -r "$repo/licenses" "$d/"
  cp "$work/passt/LICENSES/GPL-2.0-or-later.txt" "$d/licenses/pasta-GPL-2.0-or-later.txt"
  python3 "$repo/scripts/crate-licenses.py" "$d/licenses/rust" "$1-unknown-linux-gnu"
  # (with the licences of the images' display driver too, which is built with it)
  if [ "$1" = x86_64 ]; then unzip -q "$work/nvidia.zip" -d "$d/nvidia"; cp -r "$work/icu70-arm" "$d/"; fi
  cp -r "$work/midi" "$d/"
  mkdir "$d/licenses/pogue-overlay"
  cp "$repo"/upstream/pogue-overlay/{NOTICE,COPYING.LIB,COPYING,THIRD-PARTY.md,core/fonts/OFL.txt} "$d/licenses/pogue-overlay/"
  printf '\npasta: https://passt.top (GPL-2.0-or-later), source: passt-%s-source.tar.xz in this release\n' "$passt" >> "$d/NOTICE"
  tar -C "$d" --owner=0 --group=0 --mtime=@0 --sort=name -cJf "$out/waydroid-pogue-$1.tar.xz" .
  # the same in one file, for playing without Pogue
  "$repo/target/x86_64-unknown-linux-gnu/release/waydroid-pogue" __one "$d" "$out/$4"
  if [ "$1" = "$(uname -m)" ]; then
    mkdir "$work/unpacked"
    "$out/$4" __unpack "$work/unpacked"
    diff -r "$d" "$work/unpacked"
    # (`update` makes it again from an installed copy)
    "$out/$4" __one "$work/unpacked" "$work/again"
    cmp "$out/$4" "$work/again"
    rm "$work/again"
    "$out/$4" help 2> "$work/help.txt"
    grep -q '^usage: waydroid-pogue' "$work/help.txt"
    "$out/$4" licenses > "$work/licenses.txt"
    grep -q 'pasta-GPL-2.0-or-later.txt ====$' "$work/licenses.txt"
  fi
}
bundle x86_64 "$repo/target/x86_64-unknown-linux-gnu/release/waydroid-pogue" "$work/passt/passt" waydroid-pogue
[ -z "$arm_vendor" ] || bundle aarch64 "$work/arm64/waydroid-pogue" "$work/arm64/pasta" waydroid-pogue-aarch64
list
# SHA256SUMS, and what changed since the last release (dist/ has its files, or they are downloaded), for `update` and Pogue. The list gets a
# line about what is in each .xz of these
"$deltas" waydroid-pogue "$tag" "$out" waydroid-pogue-x86_64.tar.xz waydroid-pogue system.img.xz vendor.img.xz --list "$work/downloads_waydroid.txt"
mv "$work/downloads_waydroid.txt" "$repo/downloads_waydroid.txt"
ls -la "$out"
