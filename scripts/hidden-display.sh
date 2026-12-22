#!/bin/bash
# Run a command with WAYLAND_DISPLAY set to an invisible KWin desktop, so tests never open
# windows on the real one. The command is not run if that desktop does not come up.
# usage: scripts/hidden-display.sh <command> [args...]
#   sudo drops the variable, so pass it on: sudo WAYLAND_DISPLAY="$WAYLAND_DISPLAY" waydroid-pogue ...
# Its KWin has its own settings and D-Bus session, apart from the player's.
set -euo pipefail
run=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
name=pogue-hidden-$$
conf=$(mktemp -d)
# In a process group of its own (setsid), so that ending it takes KWin along too.
setsid env -u DISPLAY -u WAYLAND_DISPLAY XDG_CONFIG_HOME="$conf" XDG_CACHE_HOME="$conf/cache" \
  dbus-run-session -- sh -c 'echo "$DBUS_SESSION_BUS_ADDRESS" > "$XDG_CONFIG_HOME/bus"; exec "$@"' sh \
  kwin_wayland --virtual --width 1280 --height 720 --socket "$name" \
  --no-lockscreen --no-global-shortcuts > "$conf/kwin.log" 2>&1 &
pid=$!
trap 'kill -- -$pid 2>/dev/null || true; wait $pid 2>/dev/null || true; rm -rf "$conf" "$run/$name" "$run/$name.lock"' EXIT
for _ in $(seq 100); do [ -S "$run/$name" ] && break; sleep 0.1; done
[ -S "$run/$name" ] || { echo "hidden display did not start:" >&2; tail -5 "$conf/kwin.log" >&2; exit 1; }
unset DISPLAY
WAYLAND_DISPLAY="$name" HIDDEN_DISPLAY_BUS=$(cat "$conf/bus") "$@"
