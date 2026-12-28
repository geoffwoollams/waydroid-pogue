#!/bin/bash
# Open the test game's files one after another in a real Android, and look at which version starts and whether its save is still there.
# Runs on an invisible desktop (scripts/hidden-display.sh), never the one in use.
# usage: WAYDROID_POGUE_HOME=<a folder for the test, with Android's images> run.sh [waydroid-pogue binary]
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
[ -n "${WAYDROID_POGUE_HOME:-}" ] || { sed -n '4p' "$0" >&2; exit 2; }
[ -n "${HIDDEN_DISPLAY:-}" ] || exec "$repo/scripts/hidden-display.sh" "$0" "$@"
bin=${1:-$repo/target/x86_64-unknown-linux-gnu/release/waydroid-pogue}
files=$repo/tests/open/files game=io.pogue.opentest
out=$(mktemp) bad=0
trap '"$bin" stop --now 2>/dev/null; rm -f "$out"' EXIT
result() { if [ "$2" = "$3" ]; then echo "PASS $1: $2"; else echo "FAIL $1: $2, not $3"; bad=1; fi; }
opens() { # <file> <what the game shall say> <a word of the program's own>
  "$bin" open "$files/$1" --no-network 2> >(cat > "$out") & local o=$! said=
  for _ in $(seq 120); do
    said=$("$bin" logcat -d -s OpenTest:I 2>/dev/null | grep -o 'version.*' | tail -1) || true
    [ -z "$said" ] || break
    kill -0 $o 2>/dev/null || break
    sleep 0.5
  done
  sleep 1
  "$bin" stop 2>/dev/null || true
  kill $o 2>/dev/null || true # (one that shows why it did not work)
  wait $o || true
  result "$1" "$said" "$2"
  grep -q "$3" "$out" || { echo "FAIL $1: nothing of \"$3\" in:"; cat "$out"; bad=1; }
  result "$1, Android afterwards" "$("$bin" status | grep -o '"running":[a-z]*')" '"running":false'
}
refuses() { # <file> <why>
  # (the window with the reason waits to be closed)
  env -u DISPLAY "$bin" open "$files/$1" 2> "$out" && { echo "FAIL $1: opened"; bad=1; }
  if grep -q "$2" "$out"; then echo "PASS $1: refused"; else echo "FAIL $1:"; cat "$out"; bad=1; fi
}
"$bin" uninstall $game 2>/dev/null || true
"$bin" stop --now 2>/dev/null || true
opens v1.apk "version 1, start 1" "installed .*v1.apk"
opens v1.apk "version 1, start 2" "this version is installed"
opens v2.apk "version 2, start 3" "installed .*v2.apk"
opens v1.apk "version 2, start 4" "a newer version is installed"
refuses v2-other.apk "different signature"
refuses v2-unsigned.apk "isn't signed"
opens v2.apks "version 2, start 5" "this version is installed"
opens v2-jar.apk "version 2, start 6" "this version is installed"
opens v3-rotated.apk "version 3, start 7" "installed .*v3-rotated.apk"
"$bin" uninstall $game; "$bin" stop --now
opens v2.apks "version 2, start 1" "installed .*v2.apks"
opens v3.apk "version 3, start 2" "installed .*v3.apk"
"$bin" uninstall $game
exit $bad
