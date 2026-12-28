#!/bin/bash
# Build waydroid-pogue's Android image from Waydroid's official LineageOS 20 (Android 13) one.
# usage: image/build.sh <system.img> <vendor.img> <out dir> [nvidia.zip [sound dir]]
#   (the official images unzipped: Waydroid's VANILLA system and MAINLINE vendor, both x86_64 or both arm64; image/nvidia/build.sh's
#   file: its display driver, which every card can use, is put in the vendor image; image/sound/build.sh's folder:
#   the plugin that plays Android's sound, too. x86_64 only)
# Writes <out>/system.img and vendor.img (EROFS), their .xz downloads and SHA256SUMS.
# Needs root (mounts, and keeping file owners), erofs-utils, e2fsprogs, unzip, openssl, python3 and curl.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$here")
system=$1 vendor=$2 out=$3 driver=${4:-} sound=${5:-}
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# x86 programs pack smaller with xz's filter for them. The one for ARM64 needs xz 5.4 (Ubuntu 22.04 has 5.2) and
# saves only 4%, so it isn't used.
debugfs -R "dump /system/bin/init $work/init" "$system" 2>/dev/null
case $(od -An -tx1 -j18 -N1 "$work/init") in
  " 3e") filter=--x86 ;;
  " b7") filter= ;;
  *) echo "$system: neither x86_64 nor ARM64" >&2; exit 1 ;;
esac

"$repo/agent/build.sh" "$work/overlay" >/dev/null

# services.jar, trusting our stand-in Play services as LineageOS's trusts microG.
keystore=${POGUE_GMS_KEYSTORE:-$repo/work/keys/pogue-gms.p12}
openssl pkcs12 -in "$keystore" -passin pass:pogue-home -nokeys 2>/dev/null | openssl x509 -outform der -out "$work/gms.der"
debugfs -R "dump /system/framework/services.jar $work/services.jar" "$system" 2>/dev/null
mkdir -p "$work/overlay/system/framework"
python3 "$here/trust-gms.py" "$work/services.jar" "$work/overlay/system/framework/services.jar" "$work/gms.der"
chmod 644 "$work/overlay/system/framework/services.jar"

# A newer WebView than the official image has
if [ -n "$filter" ]; then
  mkdir -p "$work/overlay/system/product/app/webview"
  "$here/webview.sh" "$work/overlay/system/product/app/webview/webview.apk"
fi

OVERLAY="$work/overlay" "$here/trim.sh" "$system" "$out/system.img"
[ -z "$driver" ] || unzip -q "$driver" vendor/lib64/hw/hwcomposer.waydroid.so -d "$work/driver"
[ -z "$sound" ] || { mkdir -p "$work/driver"; cp -r "$sound/vendor" "$work/driver/"; }
REMOVE="$here/remove-vendor.txt" OVERLAY="$work/driver/vendor" "$here/trim.sh" "$vendor" "$out/vendor.img"

cd "$out"
# The images hold plain files: xz then makes a much smaller download than from ones already
# compressed with lz4, and Android runs from an unpacked copy anyway.
[ "${DOWNLOADS:-1}" = 1 ] || exit 0 # (DOWNLOADS=0: for a quick try, without the slow packing)
pids=()
for f in system.img vendor.img; do xz -k -f $filter --lzma2=preset=9,dict=128MiB "$f" & pids+=($!); done
for p in "${pids[@]}"; do wait "$p"; done
sha256sum system.img vendor.img system.img.xz vendor.img.xz > SHA256SUMS
ls -la
