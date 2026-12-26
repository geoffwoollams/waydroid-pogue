#!/bin/bash
# Build the ARM64 runtime (waydroid-pogue and pasta) on an x86_64 computer, in a container (docker/arm64) without network.
# usage: scripts/build-arm64.sh <out dir>
#   JOBS=N changes how many files are compiled at once; IMAGE names another container image to build in.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
out=$(realpath -m "$1")
passt=$(awk '$1 == "passt" { print substr($3, 1, 7) }' "$repo/upstream.txt")
if [ -z "${IMAGE:-}" ]; then
  IMAGE=waydroid-pogue-build-arm64
  docker build -q -t "$IMAGE" "$repo/docker/arm64" >/dev/null
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
"$repo/scripts/passt.sh" "$work/passt"
mkdir -p "$out" "$repo/target"
# (/build: without this computer's folder names in it)
docker run --rm --init --network none -u "$(id -u):$(id -g)" -e HOME=/tmp -e CARGO_HOME=/tmp/cargo \
  -e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
  -v "$repo:/build:ro" -v "$repo/target:/build/target" -v "$work/passt:/passt" -w /build "$IMAGE" bash -euo pipefail -c "
    export PATH=/opt/cargo/bin:\$PATH
    nice cargo build --offline --locked --release --quiet ${JOBS:+-j $JOBS} --target aarch64-unknown-linux-gnu
    nice make -C /passt static CC=aarch64-linux-gnu-gcc VERSION=$passt-pogue >/dev/null"
cp "$repo/target/aarch64-unknown-linux-gnu/release/waydroid-pogue" "$out/waydroid-pogue"
cp "$work/passt/passt" "$out/pasta"
for f in waydroid-pogue pasta; do
  [ "$(od -An -tx1 -j18 -N1 "$out/$f")" = " b7" ] || { echo "$f is not an ARM64 program" >&2; exit 1; }
done
