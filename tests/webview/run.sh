#!/bin/bash
# Open the test app's web page in a real Android, as a 64-bit and a 32-bit app, and look at what the page finds.
# Runs on an invisible desktop (scripts/hidden-display.sh), never the one in use.
# usage: WAYDROID_POGUE_HOME=<a folder for the test, with Android's images> run.sh [waydroid-pogue binary]
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
[ -n "${WAYDROID_POGUE_HOME:-}" ] || { sed -n '4p' "$0" >&2; exit 2; }
[ -n "${HIDDEN_DISPLAY:-}" ] || exec "$repo/scripts/hidden-display.sh" "$0" "$@"
bin=${1:-$repo/target/x86_64-unknown-linux-gnu/release/waydroid-pogue}
app=io.pogue.webtest bad=0
work=$(mktemp -d)
trap '"$bin" stop --now 2>/dev/null; rm -rf "$work"' EXIT
"$repo/tests/webview/build.sh" "$work/64.apk"
TARGET=28 "$repo/tests/webview/build.sh" "$work/32.apk" # (as older games are)
said() { "$bin" logcat -d -s WebTest:I 2>/dev/null | sed -n 's/.*WebTest *: //p'; }
opens() { # <what> <bits> <words of the page's own that have to be there>...
  local what=$1 exe=app_process$2 all; shift 2
  "$bin" shell "logcat -c; am force-stop $app; am start -W -n $app/.MainActivity" >/dev/null
  for _ in $(seq 60); do said | grep -q '^all in' && break; sleep 1; done
  all=$(said)
  echo "$what:"; sed 's/^/  /' <<< "$all"
  for w in "$@"; do grep -q "^$w" <<< "$all" || { echo "FAIL $what: not \"$w\""; bad=1; }; done
  "$bin" shell "readlink /proc/\$(pidof $app)/exe" | grep -q "$exe" || { echo "FAIL $what: not in $exe"; bad=1; }
}
fine=("canvas: ok" "webgl: ok" "wasm: ok" "sound: ok" "all in")
"$bin" uninstall $app 2>/dev/null || true
"$bin" stop --now 2>/dev/null || true
"$bin" install "$work/64.apk" >/dev/null
opens "64-bit" 64 "start: 1" "internet: ok" "${fine[@]}"
"$bin" stop
"$bin" start --no-network
opens "after a new start, without a network" 64 "start: 2" "internet: TypeError" "${fine[@]}"
"$bin" uninstall $app
"$bin" shell "cat > /data/local/tmp/webtest.apk; pm install --abi x86 /data/local/tmp/webtest.apk; rm /data/local/tmp/webtest.apk" < "$work/32.apk" >/dev/null
"$bin" stop
"$bin" start
opens "32-bit" 32 "start: 1" "internet: ok" "${fine[@]}"
"$bin" uninstall $app
[ $bad = 0 ] && echo "All as it should be."
exit $bad
