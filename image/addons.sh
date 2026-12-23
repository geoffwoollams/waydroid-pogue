#!/bin/bash
# Build waydroid-pogue's own add-on ZIPs (published with the image; installed with
# `waydroid-pogue addon add`). Needs root to mount the images (read-only).
# usage: image/addons.sh <x86_64 system.img> <arm64 system.img> <out dir>
#   (Waydroid's official LineageOS 20 VANILLA system images of the same build date)
# Writes:
#   webview.zip     the WebView taken out of our image (Pogue always adds it: some games
#                   show web pages, e.g. sign-in or news screens)
#   webview-arm64.zip  the same, for ARM64 computers
#   icu70-arm.zip   ARM builds of Android 13's ICU libraries. libhoudini's archive carries
#                   newer ones (ICU 72) that crash on Android 13; added after it:
#                   `addon add houdini houdini.zip icu70-arm.zip`
set -euo pipefail
x86=$1 arm=$2 out=$(realpath -m "$3")
mkdir -p "$out"
work=$(mktemp -d)
cleanup() { sudo umount "$work/x86" "$work/arm" 2>/dev/null || true; rm -rf "$work"; }
trap cleanup EXIT
mkdir "$work/x86" "$work/arm" "$work/icu"
sudo mount -o loop,ro "$x86" "$work/x86"
sudo mount -o loop,ro "$arm" "$work/arm"

for v in x86:webview arm:webview-arm64; do
  name=${v#*:}
  w="$work/$name/root/system/product/app/webview"
  mkdir -p "$w"
  cp "$work/${v%:*}/system/product/app/webview/webview.apk" "$w/"
  # zip -X: no extra file attributes; fixed times so the same input gives the same file.
  find "$work/$name" -exec touch -h -d @0 {} +
  (cd "$work/$name" && rm -f "$out/$name.zip" && zip -qrX9 "$out/$name.zip" root)
done

for lib in lib lib64; do
  arch=arm; [ $lib = lib64 ] && arch=arm64
  d="$work/icu/root/system/$lib/$arch"
  mkdir -p "$d"
  for f in libicuuc.so libicui18n.so libicu.so libandroidicu.so; do
    cp "$work/arm/system/apex/com.android.i18n/$lib/$f" "$d/"
  done
done
find "$work/icu" -exec touch -h -d @0 {} +
(cd "$work/icu" && rm -f "$out/icu70-arm.zip" && zip -qrX9 "$out/icu70-arm.zip" root)
ls -la "$out"/*.zip
