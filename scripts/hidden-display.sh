#!/bin/bash
# Run a command on an invisible desktop, cut off from the real one, its D-Bus and its sound. Never with a nested KWin, which
# can end the real session.
# usage: scripts/hidden-display.sh <command> [args...]
#   As it is: headless gamescope (Wayland, with the graphics card), where games run as in Steam's game mode.
#   HIDDEN_X11=1: Xvfb (X11, without the graphics card or a window manager).
# SCREEN is its size (1280x720). The command finds HIDDEN_DISPLAY=1 set.
# waydroid-pogue's one call to the player's systemd, for Android's cgroup, still gets through: it doesn't run without.
# The computer's controllers aren't hidden: one in use would work the in-game menu here too.
set -euo pipefail
[ $# -gt 0 ] || { sed -n 's/^# //p' "$0" >&2; exit 2; }
size=${SCREEN:-1280x720}
dir=$(mktemp -d)
mkdir -m 700 "$dir/run"
mkdir "$dir/bin"
busctl=$(command -v busctl)
printf '#!/bin/sh\nXDG_RUNTIME_DIR=%q DBUS_SESSION_BUS_ADDRESS=%q exec %q "$@"\n' "/run/user/$(id -u)" \
  "unix:path=/run/user/$(id -u)/bus" "$busctl" > "$dir/bin/busctl"
chmod +x "$dir/bin/busctl"
# (leaving WAYLAND_DISPLAY out would mean wayland-0: the real desktop)
export PATH="$dir/bin:$PATH" XDG_RUNTIME_DIR="$dir/run" WAYDROID_POGUE_RUNTIME_DIR="$dir/run" HIDDEN_DISPLAY=1
export WAYLAND_DISPLAY=/nonexistent DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent
export PIPEWIRE_REMOTE=none PULSE_SERVER=unix:/nonexistent ALSA_CONFIG_PATH=/nonexistent
unset DISPLAY XAUTHORITY
child=
over() {
  if [ -n "$child" ] && kill -- "-$child" 2>/dev/null; then
    for _ in {1..40}; do kill -0 -- "-$child" 2>/dev/null || break; sleep 0.1; done
    kill -9 -- "-$child" 2>/dev/null || true
  fi
  rm -rf "$dir"
}
trap over EXIT
trap 'exit 143' TERM INT
status=0
if [ -n "${HIDDEN_X11:-}" ]; then
  setsid xvfb-run -a -s "-screen 0 ${size}x24" env WAYDROID_POGUE_X11=1 SDL_VIDEO_DRIVER=x11 "$@" & child=$!
  wait "$child" || status=$?
else
  # gamescope has a status and messages of its own, so the command's are kept apart
  printf '#!/bin/bash\nexport WAYLAND_DISPLAY="$XDG_RUNTIME_DIR/$GAMESCOPE_WAYLAND_DISPLAY"\n"$@" >> /proc/%s/fd/3 2>> /proc/%s/fd/4\necho $? > "%s/status"\n' \
    $$ $$ "$dir" > "$dir/run-it"
  exec 3>&1 4>&2
  chmod +x "$dir/run-it"
  setsid env -u WAYLAND_DISPLAY gamescope --backend headless -W "${size%x*}" -H "${size#*x}" -w "${size%x*}" -h "${size#*x}" \
    --expose-wayland -- "$dir/run-it" env -u DISPLAY SDL_VIDEO_DRIVER=wayland "$@" > "$dir/gamescope.log" 2>&1 & child=$!
  wait "$child" || true
  status=$(cat "$dir/status" 2>/dev/null) || { echo "the hidden desktop did not start:" >&2; tail -5 "$dir/gamescope.log" >&2; status=125; }
fi
exit "$status"
