#!/bin/bash
# Runs a command on an invisible desktop, cut off from the real one: a runtime folder of its own, no D-Bus, no speakers, no
# controllers and no network. Never with a nested KWin, which can end the real session.
# usage: tests/hidden-desktop.sh x11|wayland|windows COMMAND...
#   x11      Xvfb, with openbox if that is there
#   wayland  headless gamescope: one window, which fills the screen
#   windows  headless sway: Wayland with windows that move. Only in the container of scripts/build.sh
# SCREEN is its size (1280x800), SCREEN_SCALE the scale of windows.
set -u
contained() { [ -e /.dockerenv ] || [ -e /run/.containerenv ]; }
case ${1:-} in
  x11 | wayland | --alone) ;;
  windows) contained || { echo "windows only runs in a container, where it can't reach your desktop: use scripts/build.sh" >&2; exit 2; } ;;
  *) echo "usage: tests/hidden-desktop.sh x11|wayland|windows COMMAND..." >&2; exit 2 ;;
esac
# Namespaces of its own, which a container has already. gamescope wants a folder of its own for X11's sockets there
if [ "$1" = --alone ]; then
  shift; ip link set lo up
  mount -t tmpfs -o mode=1777 none /tmp/.X11-unix && mount -t tmpfs none /dev/input || exit 125
  for each in /dev/hidraw*; do [ ! -e "$each" ] || { mount --bind /dev/null "$each" && mount -o remount,bind,nodev "$each"; } || exit 125; done
elif ! contained; then
  mkdir -p -m 1777 /tmp/.X11-unix
  unshare --map-current-user --keep-caps -m -n true || { echo "no namespace of its own for the hidden desktop" >&2; exit 125; }
  exec unshare --map-current-user --keep-caps -m -n "$0" --alone "$@"
fi
kind=$1; shift
size=${SCREEN:-1280x800}
dir=$(mktemp -d)
mkdir -m 700 "$dir/run"
# Clearing WAYLAND_DISPLAY isn't enough: libwayland then takes wayland-0
export XDG_RUNTIME_DIR=$dir/run WAYLAND_DISPLAY=/nonexistent DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent
export PIPEWIRE_REMOTE=none PULSE_SERVER=unix:/nonexistent ALSA_CONFIG_PATH=/nonexistent
unset DISPLAY XAUTHORITY SWAYSOCK
child=
over() {
  if [ -n "$child" ] && kill -- -"$child" 2> /dev/null; then
    for _ in {1..40}; do kill -0 -- -"$child" 2> /dev/null || break; sleep 0.1; done
    kill -9 -- -"$child" 2> /dev/null
  fi
  rm -rf "$dir"
}
trap over EXIT
trap 'exit 143' TERM INT
run() { # in a process group of its own, so that nothing is left when this is cut short
  setsid "$@" & child=$!
  wait $child; status=$?
}
# xvfb-run, gamescope and sway have statuses and messages of their own, so the command's are kept apart
printf '#!/bin/bash\n"$@" >> /proc/%s/fd/3 2>> /proc/%s/fd/4\necho $? > "%s/status"\n' $$ $$ "$dir" > "$dir/run-it"
chmod +x "$dir/run-it"
exec 3>&1 4>&2
finished() {
  status=$(cat "$dir/status" 2> /dev/null) || { echo "the hidden desktop did not start:" >&2; tail -5 "$dir/log" >&2; status=125; }
}
case $kind in
  x11)
    run xvfb-run -a -s "-screen 0 ${size}x24" "$dir/run-it" env SDL_VIDEO_DRIVER=x11 \
      "$(dirname "$0")/with-window-manager.sh" "$@" > "$dir/log" 2>&1
    finished ;;
  wayland)
    run env -u WAYLAND_DISPLAY gamescope --backend headless -W "${size%x*}" -H "${size#*x}" -w "${size%x*}" -h "${size#*x}" \
      --expose-wayland -- "$dir/run-it" env -u DISPLAY SDL_VIDEO_DRIVER=wayland "$@" > "$dir/log" 2>&1
    finished ;;
  windows)
    { echo "output * resolution $size position 0 0 scale ${SCREEN_SCALE:-1}"
      echo 'xwayland disable'
      echo 'for_window [app_id=".*"] floating enable, border none'
      echo "exec '$dir/start'"; } > "$dir/sway"
    { echo '#!/bin/bash'; printf '%q ' "$dir/run-it" env SDL_VIDEO_DRIVER=wayland "$@"; printf '\nswaymsg exit\n'; } > "$dir/start"
    chmod +x "$dir/start"
    run env -u WAYLAND_DISPLAY WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman \
      sway --unsupported-gpu --config "$dir/sway" > "$dir/log" 2>&1
    finished ;;
esac
exit "$status"
