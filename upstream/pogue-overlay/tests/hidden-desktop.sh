#!/bin/bash
# Runs a command on an invisible KWin desktop of its own, never on the real one.
# usage: tests/hidden-desktop.sh wayland|x11 COMMAND...
# KWin looks after X11 windows too (x11), as on a Plasma desktop. SCREEN is its size (1280x800), SCREEN_SCALE its scale.
# POGUE_TEST_WAYLAND is its Wayland socket for tests/input.py, which types and points there as a person does.
set -u
kind=$1; shift
dir=$(mktemp -d)
size=${SCREEN:-1280x800}
name=pogue-overlay-test-$$
printf '#!/bin/sh\necho "$DISPLAY $XAUTHORITY" > "%s/x11.new" && mv "%s/x11.new" "%s/x11"\n' "$dir" "$dir" "$dir" > "$dir/tell"
chmod +x "$dir/tell"
mkdir "$dir/run" && chmod 700 "$dir/run"
# its own settings, D-Bus and process group; input from any program, as nothing real is there
setsid env -u DISPLAY -u WAYLAND_DISPLAY XDG_RUNTIME_DIR="$dir/run" XDG_CONFIG_HOME="$dir/config" XDG_CACHE_HOME="$dir/cache" \
  XDG_DATA_HOME="$dir/data" KWIN_WAYLAND_NO_PERMISSION_CHECKS=1 \
  dbus-run-session -- sh -c 'echo "$DBUS_SESSION_BUS_ADDRESS" > "$1/bus"; shift; exec "$@"' sh "$dir" kwin_wayland --virtual --width "${size%x*}" --height "${size#*x}" \
  --socket "$name" --no-lockscreen --no-global-shortcuts --xwayland "$dir/tell" > "$dir/kwin.log" 2>&1 &
kwin=$!
trap 'kill -- -$kwin 2> /dev/null; wait $kwin 2> /dev/null; rm -rf "$dir"' EXIT
for _ in $(seq 100); do [ -S "$dir/run/$name" ] && [ -s "$dir/x11" ] && break; sleep 0.1; done
if [ ! -s "$dir/x11" ]; then echo "the hidden desktop did not start:" >&2; tail -5 "$dir/kwin.log" >&2; exit 1; fi
[ -n "${SCREEN_SCALE:-}" ] && env -u DISPLAY XDG_RUNTIME_DIR="$dir/run" DBUS_SESSION_BUS_ADDRESS="$(cat "$dir/bus")" \
  WAYLAND_DISPLAY="$name" QT_QPA_PLATFORM=wayland kscreen-doctor "output.1.scale.$SCREEN_SCALE" > "$dir/scale.log" 2>&1
export POGUE_TEST_WAYLAND="$dir/run/$name"
if [ "$kind" = x11 ]; then
  read -r display authority < "$dir/x11"
  # naming no Wayland display would mean the real one
  env SDL_VIDEO_DRIVER=x11 DISPLAY="$display" XAUTHORITY="$authority" WAYLAND_DISPLAY=/nonexistent "$@"
else
  env -u DISPLAY SDL_VIDEO_DRIVER=wayland WAYLAND_DISPLAY="$POGUE_TEST_WAYLAND" "$@"
fi
