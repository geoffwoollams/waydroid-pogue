#!/bin/bash
# Runs the demo on invisible X11 displays and compares what the game and the host are told with the scripts beside this.
# usage: tests/run.sh   (after scripts/build.sh; it calls this)
set -u
here=$(cd "$(dirname "$0")" && pwd)
demo=$here/../build/pogue-overlay-demo
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT

run() {   # name of the script, then the demo's options
  local script=$1 name=$1$2; shift
  local size=1280x800; [ "$script" = touch ] && size=1280x720
  env -u WAYLAND_DISPLAY SDL_VIDEO_DRIVER=x11 LC_ALL=C.UTF-8 TZ=UTC LIBGL_ALWAYS_SOFTWARE=1 \
    timeout 60 xvfb-run -a -s "-screen 0 ${size}x24" "$here/with-window-manager.sh" \
    "$demo" "$@" --language en --folder "$out" --script "$here/$script.txt" > "$out/$name.log" 2>&1
  local code=$?
  grep '^>' "$here/$script.txt" | cut -c3- > "$out/$name.want"
  grep '^\(game\|action\|state\|script\|validation\):' "$out/$name.log" > "$out/$name.got"
  if [ $code = 0 ] && diff -u "$out/$name.want" "$out/$name.got" > "$out/$name.diff"; then
    echo "ok      $script $*"
  else
    echo "FAILED  $script $* (exit $code)"
    cat "$out/$name.diff"; grep -v '^\(game\|action\|state\|window\)' "$out/$name.log" | tail -20
    touch "$out/failed"
  fi
}

validate=
[ -e /usr/share/vulkan/explicit_layer.d/VkLayer_khronos_validation.json ] && validate=--validate
for script in keyboard controller mouse; do run $script --gl & done
wait
for script in keyboard controller mouse; do run $script --vulkan $validate & done
wait
run touch --gl --fullscreen &
run touch --vulkan --fullscreen $validate &
# the README's example runs, and draws a bar
env -u WAYLAND_DISPLAY SDL_VIDEO_DRIVER=x11 LIBGL_ALWAYS_SOFTWARE=1 xvfb-run -a timeout 3 "$here/../build/minimal"
[ $? = 124 ] && echo "ok      minimal" || { echo "FAILED  minimal"; touch "$out/failed"; }
wait
[ ! -e "$out/failed" ]
