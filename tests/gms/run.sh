#!/bin/bash
# Run the test games on the installed image and show what Play services told them. Needs root
# (sudo). Fails unless every check passes in both. Runs on an invisible desktop
# (scripts/hidden-display.sh), never the one in use.
# usage: run.sh <folder with gmstest-v1.apk and gmstest-v2.apk> [waydroid-pogue binary]
#   WAYDROID_POGUE_HOME  use another folder than ~/.local/share/waydroid-pogue
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
case "${WAYLAND_DISPLAY:-}" in
  pogue-hidden-*) ;;
  *) exec "$repo/scripts/hidden-display.sh" "$0" "$@" ;;
esac
apks=$1 bin=${2:-$repo/target/x86_64-unknown-linux-gnu/release/waydroid-pogue}
wp() { sudo WAYLAND_DISPLAY="$WAYLAND_DISPLAY" ${WAYDROID_POGUE_HOME:+WAYDROID_POGUE_HOME="$WAYDROID_POGUE_HOME"} "$bin" "$@"; }
trap 'wp stop' EXIT
wp start
clean() { wp shell pm uninstall "io.pogue.gmstest.$1" >/dev/null 2>&1 || true; }
clean v1; clean v2
wp install "$apks/gmstest-v1.apk" "$apks/gmstest-v2.apk" >/dev/null
bad=0
for v in v1 v2; do
  echo "== $v"
  wp logcat -c
  wp launch "io.pogue.gmstest.$v" --keep-running &
  game=$!
  for _ in $(seq 60); do
    log=$(wp logcat -d -s GmsTest:I AndroidRuntime:E)
    if grep -qE 'DONE|FATAL' <<<"$log"; then break; fi
    sleep 1
  done
  grep -oE '(PASS|FAIL|DONE|FATAL).*' <<<"$log" || true
  if grep -qE 'FAIL|FATAL' <<<"$log"; then bad=1; fi
  if ! grep -q DONE <<<"$log"; then bad=1; wp stop; wp start; fi # crashed or stuck
  wait $game || bad=1
  clean "$v"
done
exit $bad
