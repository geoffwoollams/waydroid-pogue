#!/bin/bash
# Two real Androids at once, each with a home of its own, on an invisible desktop (scripts/hidden-display.sh): each has its own games,
# data and network, and goes on while the other is frozen, crashes or stops. The second runs from the first's unpacked system, which
# stays as it is meanwhile, takes a game from it, and has a cable to it. Needs 6 GB of free memory and the internet.
# usage: WAYDROID_POGUE_IMAGES=<a folder with system.img and vendor.img> tests/two.sh <an empty folder> [waydroid-pogue] [an older one, up to version 6]
#   The older one starts an Android first, which the new one has to find and stop. WAYDROID_POGUE_LIBEXEC: where pasta is.
#   LAN_TEST=<the APK that `tests/pads/build.sh <APK> tests/lan` made>: the cable is tried too.
#   Both homes are made in the folder, and deleted again.
set -uo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
[ $# -gt 0 ] && [ -n "${WAYDROID_POGUE_IMAGES:-}" ] || { sed -n 's/^# //p' "$0" >&2; exit 2; }
[ -n "${HIDDEN_DISPLAY:-}" ] || exec "$repo/scripts/hidden-display.sh" "$0" "$@"
mkdir -p "$1"; folder=$(realpath "$1")
[ -z "$(ls -A "$folder")" ] || { echo "$folder isn't empty" >&2; exit 2; }
bin=${2:-$repo/target/x86_64-unknown-linux-gnu/release/waydroid-pogue} old=${3:-}
files=$repo/tests/open/files game=io.pogue.opentest bad=0 lan=io.pogue.lantest
in_home() { local home=$1; shift; WAYDROID_POGUE_HOME=$home "$bin" "$@"; }
one() { in_home "$folder/one" "$@"; }
two() { WAYDROID_POGUE_SYSTEM=$folder/one in_home "$folder/two" "$@"; }
over() {
  for h in two one; do $h stop --now; $h purge; done 2>/dev/null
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

# (what a command says that has to fail)
refused() { local said; said=$("$@" 2>&1) && { echo "it did not fail"; return; }; grep -o "$words" <<< "$said" | head -1; }
room 6
is "it says that it can" "$(two version --json | grep -o '"can":.*]')" '"can":["second-home","with","install-from","internet-only"]'
if [ -z "$old" ]; then words='start that one first'; is "no second without a first" "$(refused two start)" "$words"; fi
one start || { echo "FAIL the first does not start"; exit 1; }
two start || { echo "FAIL the second does not start"; exit 1; }
is "one system for both" "$(ls "$folder/one/rootfs" | tr '\n' ' ')$(ls -d "$folder/two/rootfs" 2>/dev/null)" "system system.stamp vendor vendor.stamp "
words='do that there'
is "the second downloads nothing" "$(refused two download), $(refused two addon remove ndk)" "$words, $words"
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
words='is in use by'
is "the first's Android stays while the second runs" "$(refused one purge), $(refused one addon remove ndk)" "$words, $words"
cp -p "$folder/one/rootfs/system.stamp" "$folder/stamp"; echo old > "$folder/one/rootfs/system.stamp"
is "no newer one is unpacked under it" "$(refused one start)" "$words"
cp -p "$folder/stamp" "$folder/one/rootfs/system.stamp"
is "one is stopped, the other plays on" "$(answers two) $(kill -0 $others && two shell pidof $game | wc -w) $(online two)" "1 1 HTTP/"
two stop; wait $others
echo old > "$folder/one/rootfs/system.stamp"; words='of another version'
is "the second waits for the first to unpack a newer one" "$(refused two start)" "$words"
cp -p "$folder/stamp" "$folder/one/rootfs/system.stamp"

# the first's game in the second
[ -z "${LAN_TEST:-}" ] || {
  has() { "$1" shell "ls /data/data/$lan/files/save" 2>/dev/null | grep -c save; }
  end() { "$1" shell ip addr show dev lan0 2>/dev/null | grep -c 'inet '; }
  # (until it is so, or for 20 s)
  soon() { local n; for n in {1..40}; do [ "$("${@:2}")" = "$1" ] && break; sleep 0.5; done; "${@:2}"; }
  ends() { echo "$(end one) $(end two)"; }
  heard() { "$1" logcat -d -s LanTest:I | grep -oE 'heard (all|group|subnet)|talked' | sort -u | tr '\n' ' '; }
  all='heard all heard group heard subnet talked '
  play() { "$1" shell logcat -c; "$1" launch $lan --keep-running "${@:2}" 2> "$folder/$1.said" & playing=$!; }
  one install "$LAN_TEST" > /dev/null || bad=1
  one shell mkdir -p /sdcard/Android/obb/$lan; one shell "echo big > /sdcard/Android/obb/$lan/main.1.$lan.obb"
  one disablemic $lan 2>/dev/null; one enableclipboard $lan 2>/dev/null
  two install --from "$folder/one" $lan > "$folder/said" || bad=1
  is "the first's game is in the second" "$(grep -c "\"package\": \"$lan\"" "$folder/said") $(two shell cat /sdcard/Android/obb/$lan/main.1.$lan.obb)" "1 big"
  is "with what it may do" "$(tr -d ' \n' < "$folder/two/network.json" | grep -oE '"(microphone|clipboard)":[^]]*]' | tr '\n' ' ')" "\"microphone\":[] \"clipboard\":[\"$lan\"] "
  words='not installed in'; is "only one that is there" "$(refused two install --from "$folder/one" a.b)" "$words"

  # (a launch that sees its game end closes it, the one that comes right after it too: so that one waits)
  launched() { cat "$folder/one.said" "$folder/two.said" | grep -c ' launched '; }
  quit() { soon 2 launched > /dev/null; two shell am force-stop $lan; one shell am force-stop $lan; wait; }
  play two --with "$folder/one"; sleep 3; play one
  is "a game finds itself in the other" "$(soon "$all" heard one), $(soon "$all" heard two)" "$all, $all"
  is "and the internet is where it was" "$(online one) $(online two)" "HTTP/ HTTP/"
  # one forwards all it gets, and two sends there what isn't for it
  net=$(one shell ip -o -4 addr show dev lan0 | grep -oE 'inet [0-9]+\.[0-9]+\.[0-9]+' | cut -c6-)
  peer=$net.$(($(one shell ip -o -4 addr show dev lan0 | grep -oE "inet $net\.[12]" | tail -c 2)))
  one shell 'echo 1 > /proc/sys/net/ipv4/ip_forward; echo 1 > /proc/sys/net/ipv4/conf/all/forwarding'
  two shell "ip route add 198.51.100.7 via $peer dev lan0; ip rule add pref 9 to 198.51.100.7 lookup main"
  count() { one shell cat /sys/class/net/lan0/statistics/rx_packets; }
  arrives() { local was; was=$(count); two shell "ping -c 50 -i 0.02 -W 1 $1" > /dev/null 2>&1; [ $(($(count) - was)) -ge 50 ] && echo yes || echo no; }
  quit
  is "the cable leads to the other, and no further" "$(arrives "$peer") $(arrives 198.51.100.7)" "yes no"

  play one; first=$playing; play two --with "$folder/one"; soon "1 1" ends > /dev/null
  one disablenet $lan 2>/dev/null
  is "none for a game that may not use the network" "$(soon "0 0" ends) $(sleep 3; ends)" "0 0 0 0"
  one enablenet $lan 2>/dev/null
  is "there again when it may" "$(soon "1 1" ends)" "1 1"
  one limitnet $lan 2>/dev/null
  is "nor for one that may use only the internet" "$(soon "0 0" ends)" "0 0"
  one enablenet $lan 2>/dev/null; soon "1 1" ends > /dev/null
  one stop; is "the first ends" "$(soon 0 end two)" 0
  wait $first
  play one; is "and comes again" "$(soon "1 1" ends), $(soon "$all" heard one), $(soon "$all" heard two)" "1 1, $all, $all"
  quit; play one; play two; is "none without --with" "$(soon "0 0" ends)" "0 0"
  words="don't go together"; is "not without a network" "$(refused two launch $lan --with "$folder/one" --no-network)" "$words"
  is "nor with only the internet" "$(refused two launch $lan --with "$folder/one" --internet-only)" "$words"
  quit; two disablenet $lan 2>/dev/null; play two --with "$folder/one"; sleep 5
  is "none in the second either" "$(ends) $(grep -c 'gets no cable' "$folder/two.said")" "0 0 1"
  two enablenet $lan 2>/dev/null
  two stop; one stop; wait
  two install --from "$folder/one" $lan > /dev/null; is "nothing starts for what is there" "$(two status)" '{"pid":null,"ready":false,"running":false}'
  play two --local-network --with "$folder/one"; play one
  is "a cable beside the local network only" "$(soon "$all" heard two), $(online two)" "$all, "
  saves=$(has two); is "its saves are its own" "$saves" 1
  [ $bad = 0 ] || grep -ahi cable "$XDG_RUNTIME_DIR"/waydroid-pogue*/container.log
  two stop; is "the second ends" "$(soon 0 end one)" 0
  one stop; wait
}
is "nothing is left" "$(one status | grep -c '"running":true') $(two status | grep -c '"running":true') $(pgrep -fc "$XDG_RUNTIME_DIR/.*pasta.pid") $(pgrep -fc "__cable $folder")" "0 0 0 0"
two purge; is "only the first is left" "$(ls "$folder/two" | grep -cx data) $(ls "$folder/one/rootfs" | wc -l)" "0 4"
[ $bad = 0 ] && echo "All as it should be"
exit $bad
