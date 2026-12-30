#!/bin/bash
# Runs the demo on invisible desktops and compares what the game and the host are told with the scripts beside this.
# usage: tests/run.sh   (after scripts/build.sh; it calls this)
set -u
here=$(cd "$(dirname "$0")" && pwd)
demo=$here/../build/pogue-overlay-demo
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT

run() {   # name of the script, then the demo's options
  local script=$1 name=$1$2; shift
  local size=1280x800; [ "$script" = touch ] && size=1280x720
  # (no Steam is looked for: a container can't tell, and it may be running)
  SCREEN=$size LC_ALL=C.UTF-8 TZ=UTC POGUE_OVERLAY_HOME_WITH_STEAM=1 LIBGL_ALWAYS_SOFTWARE=1 timeout 60 "$here/hidden-desktop.sh" x11 \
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

if cc -O2 -Wall -Wextra -Wno-format-truncation -o "$out/controllers" "$here/controllers.c" -lpthread && mkdir "$out/pads" && "$out/controllers" "$out/pads"; then :
else echo "FAILED  controllers"; touch "$out/failed"; fi

if python3 "$here/update.py" > "$out/update.log" 2>&1; then echo "ok      update ($(tail -1 "$out/update.log"))"
else echo "FAILED  update"; cat "$out/update.log"; touch "$out/failed"; fi &

validate=
[ -e /usr/share/vulkan/explicit_layer.d/VkLayer_khronos_validation.json ] && validate=--validate
for script in keyboard controller mouse; do run $script --gl & done
wait
for script in keyboard controller mouse; do run $script --vulkan $validate & done
wait
run touch --gl --fullscreen &
run touch --vulkan --fullscreen $validate &
# examples/minimal.c runs, and draws a bar
LIBGL_ALWAYS_SOFTWARE=1 "$here/hidden-desktop.sh" x11 timeout 3 "$here/../build/minimal"
[ $? = 124 ] && echo "ok      minimal" || { echo "FAILED  minimal"; touch "$out/failed"; }
wait

desktop() {   # x11 or windows, then the demo's options
  LC_ALL=C.UTF-8 LIBGL_ALWAYS_SOFTWARE=1 timeout 60 "$here/hidden-desktop.sh" "$1" "$here/desktop.py" "${@:2}" > "$out/desktop$*.log" 2>&1
  if [ $? = 0 ]; then echo "ok      desktop $* ($(grep -c '^ok' "$out/desktop$*.log") checks)"
  else echo "FAILED  desktop $*"; cat "$out/desktop$*.log"; touch "$out/failed"; fi
}
# these need a window manager, and sway only runs in a container
if command -v openbox > /dev/null; then for how in --gl "--vulkan $validate"; do desktop x11 $how & done; wait; fi
if command -v sway > /dev/null && [ -e /.dockerenv ]; then for how in --gl "--vulkan $validate"; do desktop windows $how & done; wait
else echo "skipped desktop windows: only in the container of scripts/build.sh"; fi
[ ! -e "$out/failed" ]
