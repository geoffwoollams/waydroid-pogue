#!/bin/bash
# Build everything a waydroid-pogue release publishes into dist/<tag>/, and write
# downloads_waydroid.txt for it. Needs root (image mounts), erofs-utils, zip, xz, gcc, cargo.
# usage: scripts/release.sh <tag> <x86_64 system.img> <vendor.img> <arm64 system.img>
#   the images: Waydroid's official LineageOS 20 (Android 13) ones, unzipped: x86_64 VANILLA
#   system, x86_64 MAINLINE vendor, and arm64 VANILLA system of the same build date (only
#   its ICU libraries are used).
# Then publish dist/<tag>/* as the GitHub release <tag> and commit downloads_waydroid.txt.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
tag=$1 system=$2 vendor=$3 arm=$4
out="$repo/dist/$tag"
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# pasta (passt project, GPL-2.0-or-later): built static from this exact source, which the
# release carries too.
PASST_COMMIT=f8df3f1
PASST_SHA256=c2597d90b583f8a3b773fde31e2c0428596e24f07e2cadaa6dd54e096f7ecfbb
curl -fsSL -o "$work/passt-$PASST_COMMIT.tar.gz" "https://passt.top/passt/snapshot/passt-$PASST_COMMIT.tar.gz"
echo "$PASST_SHA256  $work/passt-$PASST_COMMIT.tar.gz" | sha256sum -c --quiet
tar -C "$work" -xf "$work/passt-$PASST_COMMIT.tar.gz"
make -C "$work/passt-$PASST_COMMIT" static VERSION="$PASST_COMMIT" >/dev/null
cp "$work/passt-$PASST_COMMIT.tar.gz" "$out/"

# (without this computer's folder names in it)
(cd "$repo" && cargo --config "target.x86_64-unknown-linux-gnu.rustflags=[\"--remap-path-prefix=$HOME=/build\"]" build --release --quiet)
mkdir "$work/runtime"
cp "$repo/target/x86_64-unknown-linux-gnu/release/waydroid-pogue" "$work/runtime/"
cp "$work/passt-$PASST_COMMIT/passt" "$work/runtime/pasta"   # pasta mode by its name
cp "$repo/LICENSE" "$repo/NOTICE" "$repo/THIRD-PARTY.md" "$work/runtime/"
cp -r "$repo/licenses" "$work/runtime/"
cp "$work/passt-$PASST_COMMIT/LICENSES/GPL-2.0-or-later.txt" "$work/runtime/licenses/pasta-GPL-2.0-or-later.txt"
python3 "$repo/scripts/crate-licenses.py" "$work/runtime/licenses/rust"
overlay=$(realpath "$repo/../pogue-overlay")
mkdir "$work/runtime/licenses/pogue-overlay"
cp "$overlay"/{COPYING.LIB,THIRD-PARTY.md} "$overlay/core/fonts/OFL.txt" "$work/runtime/licenses/pogue-overlay/"
tar -C "$(dirname "$overlay")" --exclude=.git --exclude=build --exclude=target --owner=0 --group=0 --mtime=@0 --sort=name -cJf "$out/pogue-overlay-source.tar.xz" pogue-overlay
printf '\npasta: https://passt.top (GPL-2.0-or-later), source: passt-%s.tar.gz in this release\n' "$PASST_COMMIT" >> "$work/runtime/NOTICE"
tar -C "$work/runtime" --owner=0 --group=0 --mtime=@0 --sort=name -cJf "$out/waydroid-pogue-x86_64.tar.xz" .

"$repo/scripts/sources.sh" "$out"
"$repo/image/build.sh" "$system" "$vendor" "$work/image"
mv "$work/image/system.img.xz" "$work/image/vendor.img.xz" "$out/"
"$repo/image/addons.sh" "$system" "$arm" "$out"

base="https://github.com/geoffwoollams/waydroid-pogue/releases/download/$tag"
line() { echo "$1 $2 $(sha256sum "$out/$3" | cut -d' ' -f1) 0 $base/$3"; }
{
  sed -n '1,/^# ---- entries/p' "$repo/downloads_waydroid.txt"
  echo
  line runtime "$tag" waydroid-pogue-x86_64.tar.xz
  line system "$tag" system.img.xz
  line vendor "$tag" vendor.img.xz
  line addon/icu70-arm "$tag" icu70-arm.zip
  line addon/webview "$tag" webview.zip
  grep -E '^addon/(houdini|ndk) ' "$repo/downloads_waydroid.txt"
} > "$work/downloads_waydroid.txt"
mv "$work/downloads_waydroid.txt" "$repo/downloads_waydroid.txt"
(cd "$out" && rm -f SHA256SUMS && sha256sum -- * > SHA256SUMS)
ls -la "$out"
