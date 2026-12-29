#!/bin/bash
# What the test games hear and find in the clipboard, in a real Android with a microphone that hears noise and an X11 desktop where something was copied.
# Runs on an invisible desktop (scripts/hidden-display.sh), never the one in use.
# usage: WAYDROID_POGUE_HOME=<a folder for the test, with Android's images> run.sh <build.sh's out dir> [waydroid-pogue binary]
#   Needs pipewire, pipewire-pulse, wireplumber, pactl, pacat, and GTK 3 for Python.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); repo=$(cd "$here/../.." && pwd)
[ -n "${WAYDROID_POGUE_HOME:-}" ] && [ $# -gt 0 ] || { sed -n '4p' "$0" >&2; exit 2; }
[ -n "${HIDDEN_DISPLAY:-}" ] || HIDDEN_X11=1 exec "$repo/scripts/hidden-display.sh" "$0" "$@"
apks=$1 bin=${2:-$repo/target/x86_64-unknown-linux-gnu/release/waydroid-pogue} bad=0 n=0 run=$XDG_RUNTIME_DIR
trap '"$bin" stop --now 2>/dev/null || true; kill $(jobs -p) 2>/dev/null || true' EXIT
result() { if [ "$2" = "$3" ]; then echo "PASS $1: $2"; else echo "FAIL $1: $2, not $3"; bad=1; fi; }

# A sound server of its own
mkdir -p "$run/etc/pipewire.conf.d"
cp /usr/share/pipewire/pipewire.conf /usr/share/pipewire/pipewire-pulse.conf "$run/etc/"
echo 'context.objects = [ { factory = adapter args = { factory.name = support.null-audio-sink node.name = nothing media.class = Audio/Sink audio.position = [ FL FR ] object.linger = true } } ]' > "$run/etc/pipewire.conf.d/nothing.conf"
unset PIPEWIRE_REMOTE
export PULSE_SERVER=unix:$run/pulse/native
for p in pipewire pipewire-pulse "wireplumber -p policy"; do
  # shellcheck disable=SC2086
  PIPEWIRE_CONFIG_DIR=$run/etc XDG_STATE_HOME=$run/state $p >> "$run/sound.log" 2>&1 & sleep 1
done
pactl set-default-sink nothing; pactl set-default-source nothing.monitor
pacat --raw < /dev/urandom > /dev/null 2>&1 &

copy() { python3 "$here/clip.py" set "$1" 2>/dev/null & sleep 1; }
said() { "$bin" logcat -d -s PrivateTest:I 2>/dev/null | sed -n "s/.*: $1 \?//p" | tail -1; }
ask() { # <game> <HEAR|READ|WRITE> [text]: the first word of the answer, or all of it for READ
  n=$((n + 1)); local id=q$RANDOM-$n s=
  "$bin" shell "am broadcast -a io.pogue.private$1.$2 --es id $id --es text '${3:-}'" > /dev/null 2>&1 || true
  for _ in {1..50}; do s=$(said "$id"); [ -z "$s" ] || break; sleep 0.2; done
  if [ "$2" = READ ]; then echo "${s:-no answer}"; else s=${s:-no answer}; echo "${s%% p*}"; fi
}
game=
quit() { [ -z "$game" ] || { "$bin" shell "am force-stop io.pogue.private$game"; wait "$played" || true; game=; }; }
play() { # <game>
  quit; "$bin" shell "logcat -c" || true
  "$bin" launch "io.pogue.private$1" --no-network --keep-running 2>> "$run/launch.log" & played=$! game=$1
  for _ in {1..80}; do "$bin" logcat -d -s PrivateTest:I 2>/dev/null | grep -q "ready io.pogue.private$1" && break; sleep 0.25; done
  sleep 1.5
}
cmd() { "$bin" "$@" 2>> "$run/cmd.log"; }

copy secret
cmd start --no-network
cmd install "$apks"/{one,two,old}.apk > /dev/null
play one
result "a new game hears" "$(ask one HEAR)" silence
result "and reads" "$(ask one READ)" nothing
ask one WRITE mine > /dev/null
result "the desktop's clipboard after it copied" "$(python3 "$here/clip.py" get 2>/dev/null)" secret
cmd enablemic io.pogue.privateone
result "allowed while it runs, it hears" "$(ask one HEAR)" sound
cmd enableclipboard io.pogue.privateone
play one
result "allowed the clipboard, it reads" "$(ask one READ)" "text secret"
ask one WRITE mine > /dev/null; sleep 1
result "the desktop's clipboard after it copied" "$(python3 "$here/clip.py" get 2>/dev/null)" mine
quit; copy @600000; play one
result "something long" "$(ask one READ)" "long 600000"
play two
result "another game hears" "$(ask two HEAR)" silence
result "and reads" "$(ask two READ)" nothing
play old
result "a game for Android 5 hears" "$(ask old HEAR)" silence
quit; cmd install "$apks/two.apk" > /dev/null; play two
result "updated, it hears" "$(ask two HEAR)" silence
quit
# as an older version left them
"$bin" shell "pm clear-permission-flags io.pogue.privatetwo android.permission.RECORD_AUDIO revoked-compat; appops set io.pogue.privatetwo READ_CLIPBOARD default; appops write-settings" > /dev/null; sleep 2
cmd stop; cmd start --no-network
ops() { "$bin" shell "appops get io.pogue.private$1 RECORD_AUDIO; appops get io.pogue.private$1 READ_CLIPBOARD" | sed -n 's/^Uid mode: RECORD_AUDIO: //p; s/^READ_CLIPBOARD: \([a-z]*\).*/\1/p' | xargs; }
result "one that was not kept from it, after a start" "$(ops two)" "ignore ignore"
result "one that was, after a start" "$(ops old)" "ignore ignore"
play one
result "allowed, after a start, it hears" "$(ask one HEAR)" sound
cmd disablemic io.pogue.privateone; cmd disableclipboard io.pogue.privateone; sleep 0.5
result "no longer allowed, it hears" "$(ask one HEAR)" silence
result "and reads" "$(ask one READ)" nothing
quit
cmd enablemic io.pogue.privateold
cmd packages
cmd uninstall io.pogue.privateold; cmd install "$apks/old.apk" > /dev/null; play old
result "allowed, removed and installed again, it hears" "$(ask old HEAR)" silence
quit
if cmd enablemic io.pogue.nothing; then echo "FAIL a game that is not there was allowed"; bad=1; fi
[ $bad = 0 ] || { tail -n 5 "$run/launch.log" "$run/cmd.log"; "$bin" logcat -d 2>/dev/null | grep -iE 'clipboard' | tail; }
exit $bad
