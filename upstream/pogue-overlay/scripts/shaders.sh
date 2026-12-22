#!/bin/sh
# Compiles the Vulkan example's shaders into examples/layer_spirv.h, which is kept in git so that hosts need no compiler.
set -eu
cd "$(dirname "$0")/../examples"
{
  echo "/* Made by scripts/shaders.sh from layer.vert and layer.frag. */"
  echo "#include <stdint.h>"
  for stage in vert frag; do
    out=$(mktemp)
    glslangValidator -V --quiet "layer.$stage" -o "$out" >&2
    echo "static const uint32_t layer_$stage[] = {"
    od -An -v -tx4 "$out" | sed 's/ \([0-9a-f]\{8\}\)/ 0x\1,/g'
    echo "};"
    rm -f "$out"
  done
} > layer_spirv.h.new
mv layer_spirv.h.new layer_spirv.h
