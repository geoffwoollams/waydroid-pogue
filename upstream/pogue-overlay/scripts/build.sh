#!/bin/sh
# Builds everything and runs the tests, in a container with all it needs. The result is in build/:
#   libpogue_overlay.a, pogue-overlay-demo, minimal
# With --here it builds on this computer: that needs cargo, cmake, ninja, SDL3 and the headers of OpenGL and Vulkan.
set -eu
cd "$(dirname "$0")/.."
if [ "${1:-}" != --here ]; then
  docker build -q -t pogue-overlay-build docker > /dev/null
  mkdir -p build/cargo-home
  exec docker run --rm --init -u "$(id -u):$(id -g)" -v "$PWD:$PWD" -w "$PWD" \
    -e HOME=/tmp -e CARGO_HOME="$PWD/build/cargo-home" -e CARGO_TARGET_DIR="$PWD/build/cargo-test" \
    pogue-overlay-build scripts/build.sh --here
fi
scripts/licences.py --check
python3 - <<'CHECK'
import sys
if open('examples/minimal.c').read() not in open('README.md').read():
    sys.exit("README.md's example is not examples/minimal.c")
CHECK
(cd core && nice cargo test --locked --quiet)
cmake -G Ninja -S . -B build/cmake > build/cmake.log || { cat build/cmake.log; exit 1; }
nice cmake --build build/cmake
strip -g -o build/libpogue_overlay.a build/cmake/cargo/release/libpogue_overlay.a
cp build/cmake/pogue-overlay-demo build/cmake/minimal build/
if command -v Xvfb > /dev/null; then tests/run.sh; fi
echo "Built: build/pogue-overlay-demo, build/minimal, build/libpogue_overlay.a"
