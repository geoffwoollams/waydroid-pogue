#!/bin/bash
# Build Android's side of NVIDIA's own driver, from upstream/nvidia: the runtime's nvidia/ folder.
# usage: image/nvidia/build.sh <x86_64 system.img> <x86_64 vendor.img> <out dir> [work dir]
#   (Waydroid's official images, as for image/build.sh: some of their libraries are linked against)
# Writes <out dir>/nvidia.zip. A work dir given is kept, so that the next build only does what changed.
# Needs docker, zip and about 15 GB. The compiler for Android, its headers and Mesa's build tools are downloaded, each at
# a fixed version. KITS=FOLDER keeps them there for the next build (each is checked against its checksum as a new one is).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
system=$(realpath "$1") vendor=$(realpath "$2") out=$(realpath -m "$3")
if [ $# -gt 3 ]; then work=$(realpath -m "$4"); else work=$(mktemp -d); trap 'rm -rf "$work"' EXIT; fi
mkdir -p "$out" "$work/images"
touch "$work/images/system.img" "$work/images/vendor.img" # (docker would make them as root)
ndk=$work/prolapse/build/android-work small=$work/hwcomposer/deps/dl
if [ -n "${KITS:-}" ]; then
  mkdir -p "$KITS/hwcomposer-dl" "$ndk" "$small"
  cp -n "$KITS"/dl-ndk-*.zip "$ndk/" 2> /dev/null || true
  cp -n "$KITS"/hwcomposer-dl/* "$small/" 2> /dev/null || true
fi
image=waydroid-pogue-nvidia-build
docker build -q -t "$image" - < "$here/Dockerfile" > /dev/null
# Always at /build, so that no folder of this computer gets into the libraries.
docker run --rm --init --cap-drop ALL --security-opt no-new-privileges -u "$(id -u):$(id -g)" -e JOBS="${JOBS:-$(nproc)}" \
  -v "$work:/build" -v "$system:/build/images/system.img:ro" -v "$vendor:/build/images/vendor.img:ro" \
  -v "$repo/upstream/nvidia:/source:ro" -v "$here:/recipe:ro" "$image" bash /recipe/inside.sh
if [ -n "${KITS:-}" ]; then
  cp -n "$ndk"/dl-ndk-*.zip "$KITS/"
  find "$small" -maxdepth 1 -type f -exec cp -n -t "$KITS/hwcomposer-dl" {} +
fi

d=$work/folder
rm -rf "$d"
b=$work/prolapse
for abi in lib64:android:x86_64-linux-android:out lib:android32:i686-linux-android:out32; do
  IFS=: read -r lib target triple drm <<< "$abi"
  own=$d/root/vendor_extra/$lib
  install -Dm755 "$b/build/source-native-integration/$target/vulkan.nvidia.so" "$own/hw/vulkan.nvidia.so"
  install -m755 "$b/build/nvk-$target/src/nouveau/vulkan/libvulkan_nouveau.so" \
    "$b/build/nv-rm-rust/$triple/release/libnv_bionic_native.so" "$b/libdrm/$drm/libdrm.so.2" "$own/"
  install -Dm755 -t "$d/vendor/$lib" "$b/build/source-native-integration/$target/libgbm_mesa_wrapper.so" \
    "$b/gralloc/out/$target/libminigbm_gralloc_gbm_mesa.so"
done
install -Dm755 "$work/hwcomposer/out/hwcomposer.waydroid.stripped.so" "$d/vendor/lib64/hw/hwcomposer.waydroid.so"
strip=$b/build/android-work/ndk/android-ndk-r29/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-strip
# (as they are now, for release.sh to keep)
[ -z "${UNSTRIPPED_ANDROID:-}" ] || { mkdir -p "$UNSTRIPPED_ANDROID" && cp -a "$d/." "$UNSTRIPPED_ANDROID/" &&
    cp "$work/hwcomposer/out/hwcomposer.waydroid.so" "$UNSTRIPPED_ANDROID/vendor/lib64/hw/"; }   # (that one is stripped already in $d)
find "$d" -name '*.so*' -exec "$strip" --strip-unneeded {} +
# the versions of NVIDIA's driver it knows, by their first part
sed -n '/MAJOR_BRANCHES/,/^\];/s/^(\([0-9]*\),.*/\1/p' "$repo/upstream/nvidia/prolapse/rm/src/compat_data.rs" > "$d/drivers"
[ -s "$d/drivers" ]
"$here/licenses.sh" "$d/licenses"
if grep -rlF "$HOME" "$d"; then echo "these name a folder of this computer" >&2; exit 1; fi
find "$d" -exec touch -h -d @0 {} +
rm -f "$out/nvidia.zip"
(cd "$d" && find . -type f | LC_ALL=C sort | zip -qX9@ "$out/nvidia.zip")
ls -la "$out/nvidia.zip"
