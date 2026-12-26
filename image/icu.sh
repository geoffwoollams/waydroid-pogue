#!/bin/bash
# Take ARM builds of Android 13's ICU libraries out of Waydroid's arm64 system image: the runtime's icu70-arm/ folder.
# libhoudini's archive carries newer ones (ICU 72), which crash on Android 13.
# usage: image/icu.sh <arm64 system.img> <out dir>   (needs debugfs, of e2fsprogs)
set -euo pipefail
arm=$1 out=$2
for lib in lib lib64; do
  arch=arm; [ $lib = lib64 ] && arch=arm64
  d=$out/root/system/$lib/$arch
  mkdir -p "$d"
  for f in libicuuc.so libicui18n.so libicu.so libandroidicu.so; do
    debugfs -R "dump /system/apex/com.android.i18n/$lib/$f $d/$f" "$arm" 2>/dev/null
    [ -s "$d/$f" ] || { echo "$arm has no $lib/$f" >&2; exit 1; }
    chmod 644 "$d/$f"
  done
done
