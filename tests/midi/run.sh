#!/bin/bash
# Checks that games get MIDI keyboards: with one made up here, whose every note comes back, that is plugged in and pulled out.
# usage: WAYDROID_POGUE_HOME=<an empty folder> run.sh <folder with miditest.apk (build.sh)>
#   needs an up-to-date release build. REAL=1: with a real one instead, which has to send something by itself (many do, all the time).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); repo=$here/../..
if [ -z "${HIDDEN_DISPLAY:-}" ]; then
  [ -n "${WAYDROID_POGUE_HOME:-}" ] || { echo "WAYDROID_POGUE_HOME: a folder for the test" >&2; exit 2; }
  HIDDEN_X11=1 exec "$repo/scripts/hidden-display.sh" "$0" "$@"
fi
bin=$repo/target/x86_64-unknown-linux-gnu/release/waydroid-pogue
t=$(mktemp -d); failed=0
trap '[ -z "${KEEP_LOG:-}" ] || "$bin" logcat -d > "$KEEP_LOG" 2>&1; "$bin" stop --now 2>/dev/null; kill $(jobs -p) 2>/dev/null; rm -rf "$t"' EXIT
"$here/../../agent/midi/build.sh" "$t/libexec/midi" 2>/dev/null
export WAYDROID_POGUE_LIBEXEC=$t/libexec
ok() { echo "PASS $1"; }
no() { echo "FAIL $1"; failed=1; }
log() { "$bin" logcat -d -s MidiTest:I 2>/dev/null; }
# wait for a line of the test game's
sees() { for _ in $(seq "${3:-50}"); do log | grep -qE "$2" && { ok "$1"; return; }; sleep .2; done; no "$1"; log | tail -5; }
plug() { mkdir -p "$t/dev/snd" "$t/dev/asound/card9"; printf '%s\n\nType: Legacy\nOutput 0\n  Tx bytes     : 0\nInput 0\n  Rx bytes     : 0\n' "$1" > "$t/dev/asound/card9/midi0"; mkfifo "$t/dev/snd/midiC9D0"; }
send() { "$bin" shell "am broadcast -a io.pogue.miditest.SEND --es hex $1 --ei ms ${2:-0}" >/dev/null 2>&1; }
helper() { "$bin" shell 'pidof pogue-midi' 2>/dev/null; }

[ -n "${REAL:-}" ] || { mkdir -p "$t/dev"; export WAYDROID_POGUE_MIDI=$t/dev; }
"$bin" start --no-network 2>&1 | tail -1
"$bin" uninstall io.pogue.miditest >/dev/null 2>&1
"$bin" install "$1/miditest.apk" 2>&1 | grep -iE 'error|fail'
"$bin" launch io.pogue.miditest --no-network --keep-running > "$t/launch.log" 2>&1 &
sees "Android has MIDI" 'ready feature=true' 150
if [ -n "${REAL:-}" ]; then
  sees "the keyboard is there" 'device ".+" type=1' 100
  sees "it is heard" 'played [0-9A-F]+' 100
  log; "$bin" logcat -d -s PogueMidi:I; echo "memory: $("$bin" shell 'dumpsys meminfo $(pidof pogue-midi) | grep -m1 "TOTAL PSS"')"
  d=$(ls /dev/snd/midiC*D* | head -1); n=${d#*midiC}
  # (it ends by itself only when it can't have it)
  listen() { env -u ALSA_CONFIG_PATH timeout 2 amidi -p "hw:${n%D*},${n#*D}" -d >/dev/null 2>"$t/busy"; }
  listen; grep -qi busy "$t/busy" && ok "others are kept from it while it is open" || no "others are kept from it while it is open"
  sleep 4 # (sooner, launch would start it again)
  "$bin" shell 'am force-stop io.pogue.miditest'; sleep 1
  listen; r=$?; [ $r = 124 ] || { echo "$r $(cat "$t/busy")"; "$bin" shell 'ls -l /proc/$(pidof pogue-midi)/fd' | grep snd; "$bin" logcat -d -s PogueMidi:I | tail -4; }; [ $r = 124 ] && ok "and not when the game has ended" || no "and not when the game has ended"
  "$bin" shell 'ls /dev/snd /dev/pads'
  exit $failed
fi
sleep 2; [ -z "$(helper)" ] && ok "nothing runs without a keyboard" || no "nothing runs without a keyboard"
plug "Test Piano 88"
sees "one that is plugged in later is told of" 'device "Test Piano 88" type=1 in=1 out=1' 100
sees "it is opened" opened
sleep 1; send 903C40; sees "a note reaches it, and one of its the game" 'played 903C40'
send 903E41 1500; send 803C00
sees "a note for later waits" 'played 903E41'
[ "$(log | grep -oE 'played (903E41|803C00)' | head -1)" = "played 803C00" ] && ok "in their order" || no "in their order"
"$bin" shell 'am broadcast -a io.pogue.miditest.CLOSE' >/dev/null 2>&1; sees "the game closes it" closed; sleep 1
h=$(helper); left=$("$bin" shell "ls -l /proc/$h/fd" | grep -c midiC9D0)
[ -n "$h" ] && [ "$left" = 0 ] && ok "it is closed then" || no "it is closed then ($h, $left)"
rm "$t/dev/snd/midiC9D0"; sees "one that is pulled out is gone" 'removed Test Piano 88'
for _ in {1..25}; do [ -z "$(helper)" ] && break; sleep .2; done
[ -z "$(helper)" ] && ok "nothing runs without it" || no "nothing runs without it"
plug "Another Piano"; sees "another is told of" 'device "Another Piano"' 100
sleep 2; send 904242; sees "it plays" 'played 904242'
"$bin" shell 'run-as io.pogue.miditest true; su 10100 ls /dev/pads' 2>&1 | grep -q midi && no "games can't get at the socket" || ok "games can't get at the socket"
rm "$t/dev/snd/midiC9D0"; sees "and gone while it is open" 'removed Another Piano'
exit $failed
