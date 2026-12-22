#!/bin/bash
# Build waydroid-pogue's Android image from Waydroid's official LineageOS 20 (Android 13) one.
# usage: image/build.sh <system.img> <vendor.img> <out dir>
#   (the official images unzipped: Waydroid's x86_64 VANILLA system and MAINLINE vendor)
# Writes <out>/system.img and vendor.img (EROFS, lz4hc), their .xz downloads and SHA256SUMS.
# Needs root (mounts, and keeping file owners), erofs-utils, e2fsprogs, openssl and python3.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$here")
system=$1 vendor=$2 out=$3
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

"$repo/agent/build.sh" "$work/overlay" >/dev/null

# services.jar, trusting our stand-in Play services as LineageOS's trusts microG.
keystore=${POGUE_GMS_KEYSTORE:-$repo/work/keys/pogue-gms.p12}
openssl pkcs12 -in "$keystore" -passin pass:pogue-home -nokeys 2>/dev/null | openssl x509 -outform der -out "$work/gms.der"
debugfs -R "dump /system/framework/services.jar $work/services.jar" "$system" 2>/dev/null
mkdir -p "$work/overlay/system/framework"
python3 "$here/trust-gms.py" "$work/services.jar" "$work/overlay/system/framework/services.jar" "$work/gms.der"
chmod 644 "$work/overlay/system/framework/services.jar"

OVERLAY="$work/overlay" "$here/trim.sh" "$system" "$out/system.img" lz4hc
# Vendor is mostly Mesa's 32- and 64-bit GPU drivers, which games need: only repacked.
REMOVE=/dev/null OVERLAY=/nonexistent "$here/trim.sh" "$vendor" "$out/vendor.img" lz4hc

cd "$out"
for f in system.img vendor.img; do xz -T0 -6 -k -f "$f"; done
sha256sum system.img vendor.img system.img.xz vendor.img.xz > SHA256SUMS
ls -la
