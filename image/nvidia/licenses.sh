#!/bin/bash
# Gather the licences of what is in the driver for NVIDIA's cards. usage: image/nvidia/licenses.sh <out dir>
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
from=$repo/upstream/nvidia out=$1
mkdir -p "$out"
cp "$repo/NOTICE" "$out/"
cp -r "$from/mesa/licenses" "$out/mesa"
for f in prolapse/LICENSE recipes/LICENSE minigbm/LICENSE libffi/LICENSE wayland/COPYING wayland-protocols/COPYING \
         xkbcommon/LICENSE libelf/COPYING.LIB; do
  cp "$from/$f" "$out/${f%%/*}.txt"
done
sed -n '/^ \* Copyright/,/^ \*\/$/p' "$from/libdrm/xf86drm.c" > "$out/libdrm.txt"
sed -n '1,/^ \*\/$/p' "$from/hwcomposer/hwcomposer/hwcomposer.cpp" > "$out/hwcomposer.txt" # (Apache-2.0: its text is in mesa/)
grep -q 'Permission is hereby granted' "$out/libdrm.txt"
for c in log thiserror zerocopy; do
  for f in "$from/prolapse/vendor/$c"-[0-9]*/LICENSE*; do cp "$f" "$out/$c-${f##*/}.txt"; done
done
for f in "$from"/crates/rustc-hash-*/LICENSE*; do cp "$f" "$out/rustc-hash-${f##*/}.txt"; done
cat > "$out/README.txt" << 'END'
What is in the driver for NVIDIA's cards:
- the Vulkan driver, NVK, from Mesa 26.2.5 (MIT and others): mesa/
- nvidia-prolapse (MIT), which lets NVK work on NVIDIA's own kernel driver: prolapse.txt
- libdrm 2.4.134 (MIT): libdrm.txt
- libelf 0.8.13 (LGPL-2.0-or-later), linked into the Vulkan driver: libelf.txt
- minigbm (BSD-3-Clause), with nvidia-prolapse's changes: minigbm.txt
- Waydroid's display driver (Apache-2.0), with changes from waydroid-nvidia (MIT) and waydroid-pogue: hwcomposer.txt,
  recipes.txt, NOTICE. In it: wayland, wayland-protocols, xkbcommon and libffi (MIT)
- the Rust libraries log, thiserror, zerocopy and rustc-hash (MIT or Apache-2.0)
Its whole source is in upstream/nvidia and image/nvidia of https://github.com/geoffwoollams/waydroid-pogue
END
