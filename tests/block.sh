#!/bin/bash
# What a game that may not use the internet gets out of an Android that has a network for others, on an invisible desktop
# (scripts/hidden-display.sh). The game (tests/block) tries every kind of socket and way to choose an interface, and asks Android's
# services; what leaves is read off Android's interfaces. All goes to addresses that nobody has.
# usage: WAYDROID_POGUE_IMAGES=<a folder with system.img and vendor.img> tests/block.sh <an empty folder> <the APK that
#        `tests/pads/build.sh <APK> tests/block` made> [waydroid-pogue]
#   WAYDROID_POGUE_LIBEXEC: where pasta is. The home is made in the folder, and deleted again; what was said stays in it.
set -uo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
[ $# -gt 1 ] && [ -n "${WAYDROID_POGUE_IMAGES:-}" ] || { sed -n 's/^# //p' "$0" >&2; exit 2; }
[ -n "${HIDDEN_DISPLAY:-}" ] || exec "$repo/scripts/hidden-display.sh" "$0" "$@"
mkdir -p "$1"; folder=$(realpath "$1") apk=$(realpath "$2") bin=${3:-$repo/target/x86_64-unknown-linux-gnu/release/waydroid-pogue}
[ -z "$(ls -A "$folder")" ] || { echo "$folder isn't empty" >&2; exit 2; }
export WAYDROID_POGUE_HOME=$folder/home
game=io.pogue.blocktest bad=0
over() { "$bin" stop --now; "$bin" purge; rm -rf "$folder/home"; }
trap 'over 2>/dev/null' EXIT
is() { if [ "$2" = "$3" ]; then echo "PASS $1: ${2:-nothing}"; else echo "FAIL $1: \"$2\", not \"$3\""; bad=1; fi; }
in_android() { "$bin" shell "$@"; }
"$bin" install "$apk" > /dev/null || exit 1
uid=$(in_android cat /data/system/packages.list | awk -v g=$game '$1 == g { print $2 }')
in_android "cp /data/app/*/$game*/lib/x86_64/libtry.so /data/local/tmp/try; chmod 755 /data/local/tmp/try"
in_android appops set $game ACTIVATE_VPN allow
# (an address and a way for IPv6, also where the computer has none)
in_android 'ip -6 addr add 2001:db8:5::2/64 dev eth0 nodad; ip -6 neigh add 2001:db8:5::1 lladdr 02:00:00:00:00:01 dev eth0
  for t in main eth0; do ip -6 route replace default via 2001:db8:5::1 dev eth0 metric 1 table $t; done' 2> /dev/null

# what gets out while the game runs: $1 names the try
leaves() {
  in_android logcat -c
  in_android /data/local/tmp/try sniff 34 > "$folder/$1.out" & local sniffer=$!
  sleep 1; "$bin" launch $game --keep-running 2> /dev/null & local launch=$!
  wait $sniffer; in_android am force-stop $game; wait $launch
  "$bin" logcat -d -s BlockTest:I | sed 's/.*BlockTest: //' > "$folder/$1.said"
  # (what is still under way isn't the next one's: Android tries to connect to where a download is for 20 s, and again after a while)
  in_android cmd package clear com.android.providers.downloads > /dev/null; sleep 25
}
out() { sed -n 's/^OUT //p' "$folder/$1.out" | sort | tr '\n' ';'; }
"$bin" enablenet $game 2> /dev/null; leaves allowed
is "allowed, it gets out by its own sockets" "$(grep -cE 'OUT (udp|tcp)[46] (plain|device|source) eth0' "$folder/allowed.out")" 12
is "and through Android" "$(grep -oE 'service 3000[0-6]|name.*' "$folder/allowed.out" | sort | tr '\n' ';')" \
  "name pogue-name;name pogue-network;$(printf 'service 3000%d;' {0..6})"
"$bin" disablenet $game 2> /dev/null; leaves blocked
is "blocked, it gets nothing out" "$(out blocked)" ""
for as in $((uid + 10000)) 90001; do
  in_android /data/local/tmp/try sniff 12 > "$folder/$as.out" & sleep 1
  in_android /data/local/tmp/try as $as > "$folder/$as.said"; wait $!
  is "nor as its user $as" "$(out $as)$(grep -c probed "$folder/$as.said")" 1
done
"$bin" enablenet $game 2> /dev/null; leaves again
# (names that weren't there are remembered)
is "allowed again, all is as it was" "$(out again)" "$(out allowed | sed 's/name [^;]*;//g')"
# another game may not: this one goes on as before, but for what the media server and the system would send themselves
"$bin" install "$repo/tests/open/files/v1.apk" > /dev/null; "$bin" disablenet io.pogue.opentest 2> /dev/null; leaves beside
is "allowed beside one that is blocked" "$(out beside)" "$(out again | sed 's/service 3000[256];//g')"
"$bin" enablenet io.pogue.opentest 2> /dev/null
# what is already coming when that changes, by the game's own connection and by Android's download service
in_android "$(cat "$repo/tests/block/far.sh")" > /dev/null
coming() { in_android ss -tnie | grep -A1 ':30007 ' | grep -oE 'uid:[0-9]+|bytes_received:[0-9]+' | tr '\n' ' '; }
for how in disablenet limitnet; do
  in_android am start -n $game/.MainActivity --es fetch http://198.51.100.7:30007 > /dev/null; sleep 6
  one=$(coming); sleep 1; two=$(coming)
  is "before $how, both come" "$(grep -o uid <<< "$one" | wc -l) $([ "$one" = "$two" ] || echo more)" "2 more"
  "$bin" $how $game 2> /dev/null; sleep 1; one=$(coming); sleep 5; two=$(coming)
  # (Android's service gives up a download that may not be, the game's connection only hangs)
  is "after it nothing comes" "$(grep -c "uid:$uid" <<< "$one") $([ "$one" = "$two" ] || echo more)" "1 "
  in_android "am force-stop $game; cmd package clear com.android.providers.downloads" > /dev/null; "$bin" enablenet $game 2> /dev/null
done
# changed while Android is stopped, and with the local network only
address='ip -6 addr add 2001:db8:5::2/64 dev eth0 nodad; ip -6 neigh add 2001:db8:5::1 lladdr 02:00:00:00:00:01 dev eth0'
"$bin" stop; "$bin" disablenet $game 2> /dev/null; "$bin" start --local-network; in_android "$address" 2> /dev/null; leaves local
is "blocked with the local network only" "$(out local)$(grep -c '^probed' "$folder/local.said")" 1
"$bin" stop; "$bin" enablenet $game 2> /dev/null; "$bin" start; leaves later
is "allowed while Android was stopped" "$(grep -oE 'service 3000[0-6]' "$folder/later.out" | sort | tr '\n' ';')" "$(printf 'service 3000%d;' {0..6})"
# only the internet: all that leaves (nothing to everyone does) is marked, by its source, for pasta, which knows what that is (tests/reach.sh)
marked() { sed -E 's/;/ marked;/g' <<< "$1" | sed -E 's/(name [^;]*) marked/\1/g'; }
"$bin" limitnet $game 2> /dev/null; leaves limited
is "only the internet: all is marked" "$(out limited | sed 's/name [^;]*;//g')" "$(marked "$(out again | sed 's/[a-z]*4 broadcast eth0;//g')")"
reach() { in_android /data/local/tmp/try as "$1" "$2"; }
is "and pasta refuses what is near" "$(reach $uid 10.255.1.1) $(reach $((uid + 10000)) 192.168.255.9) $(reach 90001 100.64.1.1) $(reach $uid 198.51.100.7)" \
  "refused refused refused let through"
other=$(in_android cat /data/system/packages.list | awk '$1 == "io.pogue.opentest" { print $2 }')
is "not another game's" "$(reach "$other" 10.255.1.1)" "let through"
connected() { for _ in {1..50}; do in_android ip route show table eth0 2> /dev/null | grep -q default && break; sleep 0.2; done; }
"$bin" stop; "$bin" start --internet-only; connected
is "an Android that has only the internet" "$(reach "$other" 10.255.1.1) $(reach "$other" 198.51.100.7)" "refused let through"
"$bin" stop; "$bin" disablenet io.pogue.opentest 2> /dev/null; "$bin" disablenet 2> /dev/null; "$bin" start; connected
is "started for the game that may use only that" "$(reach $uid 10.255.1.1) $(reach $uid 198.51.100.7) $(reach "$other" 198.51.100.7)" "refused let through refused"
[ $bad = 0 ] && echo "All as it should be"
exit $bad
