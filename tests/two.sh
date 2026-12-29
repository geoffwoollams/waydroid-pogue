#!/bin/bash
# Two real Androids at once, each with a home of its own, on an invisible desktop (scripts/hidden-display.sh): each has its own games,
# data and network, and goes on while the other is frozen, crashes or stops. Needs 6 GB of free memory and the internet.
# usage: WAYDROID_POGUE_IMAGES=<a folder with system.img and vendor.img> tests/two.sh <an empty folder> [waydroid-pogue] [an older one, up to version 6]
#   The older one starts an Android first, which the new one has to find and stop. WAYDROID_POGUE_LIBEXEC: where pasta is.
#   Both homes are made in the folder, and deleted again.
set -uo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
[ $# -gt 0 ] && [ -n "${WAYDROID_POGUE_IMAGES:-}" ] || { sed -n 's/^# //p' "$0" >&2; exit 2; }
[ -n "${HIDDEN_DISPLAY:-}" ] || exec "$repo/scripts/hidden-display.sh" "$0" "$@"
mkdir -p "$1"; folder=$(realpath "$1")
[ -z "$(ls -A "$folder")" ] || { echo "$folder isn't empty" >&2; exit 2; }
bin=${2:-$repo/target/x86_64-unknown-linux-gnu/release/waydroid-pogue} old=${3:-}
files=$repo/tests/open/files game=io.pogue.opentest bad=0
in_home() { local home=$1; shift; WAYDROID_POGUE_HOME=$home "$bin" "$@"; }
one() { in_home "$folder/one" "$@"; }
two() { in_home "$folder/two" "$@"; }
over() {
  for h in one two; do in_home "$folder/$h" stop --now; in_home "$folder/$h" purge; done 2>/dev/null
  if grep -qF " $folder" /proc/mounts; then echo "something is still mounted in $folder" >&2; else rm -rf "$folder"; fi
}
trap over EXIT
is() { if [ "$2" = "$3" ]; then echo "PASS $1: $2"; else echo "FAIL $1: \"$2\", not \"$3\""; bad=1; fi; }
room() { [ "$(awk '/MemAvailable/ { print int($2 / 1048576) }' /proc/meminfo)" -ge "$1" ] || { echo "not enough free memory" >&2; exit 1; }; }
pid() { "$1" status | grep -o '"pid":[0-9]*' | cut -d: -f2; }
# (a web server's answer, by its name: DNS and TCP. A new Android's network takes a moment, and its nc ends with what it is given)
online() {
  "$1" shell 'for i in 1 2 3 4 5; do
    a=$( (printf "HEAD / HTTP/1.0\r\nHost: example.com\r\n\r\n"; sleep 1) | nc -w 5 example.com 80 2>/dev/null | head -c 5)
    [ -z "$a" ] || break; sleep 1; done; echo "$a"'
}
version() { "$1" shell "dumpsys package $game | grep -m1 -o 'versionCode=[0-9]*'"; }
answers() { "$1" shell getprop sys.boot_completed; }

if [ -n "$old" ]; then
  room 3
  WAYDROID_POGUE_HOME=$folder/one "$old" start || exit 1
  was=$(ls "$XDG_RUNTIME_DIR")
  is "the older version's Android is found" "$(answers one)" 1
  is "but not by another home" "$(two status)" '{"pid":null,"ready":false,"running":false}'
  is "nothing new in the folder" "$(ls "$XDG_RUNTIME_DIR")" "$was"
  two stop; is "it goes on" "$(answers one)" 1
  one stop; is "it is stopped" "$(one status)" '{"pid":null,"ready":false,"running":false}'
fi

room 6
one start & first=$!; two start & second=$!
wait $first || { echo "FAIL the first does not start"; exit 1; }
wait $second || { echo "FAIL the second does not start"; exit 1; }
[ "$(pid one)" != "$(pid two)" ] || { echo "FAIL both are the same Android"; exit 1; }
ls "$XDG_RUNTIME_DIR"
one install "$files/v1.apk" > /dev/null || bad=1
is "a game in one only" "$(version one) $(version two)" "versionCode=1 "
two install "$files/v2.apk" > /dev/null || bad=1
is "another version of it in the other" "$(version one) $(version two)" "versionCode=1 versionCode=2"
one shell 'echo one > /data/local/tmp/mine'; two shell 'echo two > /data/local/tmp/mine'
is "each has data of its own" "$(one shell cat /data/local/tmp/mine) $(two shell cat /data/local/tmp/mine)" "one two"
is "each has a network" "$(online one) $(online two)" "HTTP/ HTTP/"
is "their networks are apart" "$(readlink /proc/"$(pid one)"/ns/net /proc/"$(pid two)"/ns/net | sort -u | wc -l)" 2

# a game in each, and one of them ends
says() { "$1" logcat -d -s OpenTest:I | grep -o 'version.*' | tail -1; }
one launch $game --keep-running & plays=$!
two launch $game --keep-running & others=$!
for _ in {1..60}; do [ -n "$(says one)" ] && [ -n "$(says two)" ] && break; sleep 0.5; done
is "each plays its own" "$(says one), $(says two)" "version 1, start 1, version 2, start 1"
sleep 2
one shell am force-stop $game; wait $plays
is "one game ends, the other plays on" "$(kill -0 $others && two shell pidof $game | wc -w)" 1

# frozen: Android's every process, by its cgroup
group() { sed -n 's|^0::|/sys/fs/cgroup|p' "/proc/$(pid "$1")/cgroup" | sed 's|\(\.scope\).*|\1|'; }
frozen=$(group one)
echo 1 > "$frozen/cgroup.freeze"; sleep 1
is "one is frozen, the other answers" "$(timeout 5 bash -c "WAYDROID_POGUE_HOME='$folder/one' '$bin' shell getprop sys.boot_completed" || echo no) $(answers two) $(online two)" "no 1 HTTP/"
echo 0 > "$frozen/cgroup.freeze"
is "it goes on" "$(answers one)" 1

# crashed: its first process ends, as at once as can be. It is there until the last of the others is, which a command run in
# there keeps up here for some seconds: one that ends isn't one that runs, and the next start waits for it
crashed=$(pid one)
WAYDROID_POGUE_HOME="$folder/one" "$bin" shell sleep 77 & asked=$!
sleep 1; kill -STOP $asked; kill -9 "$crashed"; sleep 1
is "it has yet to go" "$([ -e "/proc/$crashed" ] && echo yes)" yes
(sleep 6; kill -CONT $asked) &
is "one crashes" "$(one status)" '{"pid":null,"ready":false,"running":false}'
is "the other plays on" "$(kill -0 $others && two shell pidof $game | wc -w) $(online two)" "1 HTTP/"
one start || bad=1
is "it starts again beside it" "$(version one) $(online one) $(version two)" "versionCode=1 HTTP/ versionCode=2"
one stop
is "one is stopped, the other plays on" "$(answers two) $(kill -0 $others && two shell pidof $game | wc -w) $(online two)" "1 1 HTTP/"
two stop; wait $others
is "nothing is left" "$(one status | grep -c '"running":true') $(two status | grep -c '"running":true') $(pgrep -fc "$XDG_RUNTIME_DIR/.*pasta.pid")" "0 0 0"
[ $bad = 0 ] && echo "All as it should be"
exit $bad
