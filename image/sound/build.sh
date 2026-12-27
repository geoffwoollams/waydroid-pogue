#!/bin/bash
# Build ALSA's PulseAudio plugin for the vendor image, from upstream/sound with patches/alsa-plugins.
# usage: image/sound/build.sh <x86_64 vendor.img> <out dir> <Android NDK>
#   (Waydroid's official image, two of whose libraries it is linked against. image/nvidia/build.sh's work dir has the NDK)
# Writes <out dir>/vendor/lib*/hw/libasound_module_pcm_pulse.so. Needs e2fsprogs and patch.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
vendor=$1 out=$2 bin=$3/toolchains/llvm/prebuilt/linux-x86_64/bin
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
"$repo/image/sound/source.sh" "$work/source"
cd "$work" # (so that no folder of this computer gets into the libraries)
for abi in lib:i686:-mstackrealign lib64:x86_64:; do
  IFS=: read -r lib cpu flags <<< "$abi"
  mkdir -p "$lib" "$out/vendor/$lib/hw"
  for l in libasound libpulse; do debugfs -R "dump /$lib/$l.so $lib/$l.so" "$vendor" 2>/dev/null; done
  # shellcheck disable=SC2086
  "$bin/$cpu-linux-android33-clang" -shared -fPIC -DPIC -DNDEBUG -O2 -fstack-protector-strong -D_FORTIFY_SOURCE=2 $flags \
    -Wno-incompatible-pointer-types -Wno-pointer-sign -Isource/include -Wl,-soname,libasound_module_pcm_pulse.so -Wl,-z,now,-z,relro -Wl,--no-undefined \
    -Wl,--build-id=none -s -o "$out/vendor/$lib/hw/libasound_module_pcm_pulse.so" source/pulse/pcm_pulse.c source/pulse/pulse.c "$lib/libpulse.so" "$lib/libasound.so"
  chmod 644 "$out/vendor/$lib/hw/libasound_module_pcm_pulse.so"
done
