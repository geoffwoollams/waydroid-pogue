#!/bin/bash
# Two real Androids and a made-up controller (pad.py): only the one in front has it, the menu too, and nothing on it stays held
# in the other. The whole computer sees that controller, so this is for a virtual machine with KDE Plasma, as its player, who
# may write to /dev/uinput. Needs 6 GB of free memory.
# usage: WAYDROID_POGUE_IMAGES=<a folder with system.img and vendor.img> tests/pads/run.sh <an empty folder> <the APK build.sh made> [waydroid-pogue]
#   WAYDROID_POGUE_X11=1: by X11.
#   Both homes are made in the folder, and deleted again.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
[ $# -gt 1 ] && [ -n "${WAYDROID_POGUE_IMAGES:-}" ] || { sed -n 's/^# //p' "$0" >&2; exit 2; }
systemd-detect-virt -q --vm || { echo "not a virtual machine: the desktop would get what the controller does" >&2; exit 2; }
mkdir -p "$1"; folder=$(realpath "$1") apk=$2
[ -z "$(ls -A "$folder")" ] || { echo "$folder isn't empty" >&2; exit 2; }
bin=${3:-$here/../../target/x86_64-unknown-linux-gnu/release/waydroid-pogue} game=io.pogue.padtest bad=0
export POGUE_OVERLAY_PAUSE=0 # a paused game says nothing: only at the end
in_home() { local home=$1; shift; WAYDROID_POGUE_HOME=$folder/$home "$bin" "$@" < /dev/null; }
over() {
  # (it has the end that is written to, too: it wouldn't hear that this is over)
  [ -z "${controller:-}" ] || kill "$controller"
  for h in one two; do in_home $h stop --now; in_home $h purge; done > /dev/null 2>&1
  if grep -qF " $folder" /proc/mounts; then echo "something is still mounted in $folder" >&2; else rm -rf "$folder"; fi
}
trap over EXIT
is() { if [ "$2" = "$3" ]; then echo "PASS $1"; else printf 'FAIL %s:\n%s\nnot\n%s\n' "$1" "$2" "$3"; bad=1; fi; }
# What the game heard of since it was last asked, one after the other
heard() { sleep 0.7; in_home "$1" logcat -d -s PadTest:I | sed -n 's/.*PadTest *: \(.*\), held \(.*\), x \(.*\), pads \(.*\)/\1 \2 \3 \4/p' | paste -sd '|'; in_home "$1" logcat -c; }
pad() { local what; for what; do echo "$what" >&9; sleep 0.15; done; }
# The window of this one comes to the front, as by a click on it
front() {
  local pid script
  pid=$(in_home "$1" status | grep -o '"pid":[0-9]*' | cut -d: -f2)
  script=$folder/front.js
  echo "for (const w of workspace.windowList()) if (w.pid == $(pgrep -f "__bar $pid ")) workspace.activeWindow = w;" > "$script"
  local kwin=(busctl --user call org.kde.KWin)
  "${kwin[@]}" /Scripting org.kde.kwin.Scripting unloadScript s front > /dev/null
  "${kwin[@]}" /Scripting org.kde.kwin.Scripting loadScript ss "$script" front > /dev/null
  "${kwin[@]}" /Scripting org.kde.kwin.Scripting start > /dev/null
  sleep 1
}
play() { in_home "$1" launch $game --keep-running --windowed --menu 2> /dev/null & sleep 6; }

mkfifo "$folder.pad"; exec 9<> "$folder.pad"; rm "$folder.pad"
[ -w /dev/uinput ] || { echo "/dev/uinput is not for this player" >&2; exit 2; }
"$here/pad.py" <&9 9>&- & controller=$!
sleep 1
for h in one two; do
  in_home $h start 2> /dev/null && in_home $h install "$apk" > /dev/null || { echo "FAIL $h does not start"; exit 1; }
done
play one
is "one alone has it from the start" "$(heard one)" "start 1 [] 0 1"
pad "down a" "x 32767" "x 0" "up a"
is "and hears all" "$(heard one)" "down BUTTON_A [BUTTON_A] 0 1|stick [BUTTON_A] 100 1|stick [BUTTON_A] 0 1|up BUTTON_A [] 0 1"
play two
is "the second has it from the start, and keeps it" "$(heard two)" "start 1 [] 0 1"
is "the first no longer" "$(heard one | grep -o '[[][^|]*$')" "[] 0 0"
pad "down a" "up a"
is "a button, for the one in front" "$(heard two)" "down BUTTON_A [BUTTON_A] 0 1|up BUTTON_A [] 0 1"
is "and not for the other" "$(heard one)" ""
pad "down b" "x 32767"
front one
said=$(heard two)
is "what is held is let go of in the one that goes to the back" "$(grep -o 'cancelled BUTTON_B' <<< "$said") $(grep -o '[[][^|]*$' <<< "$said")" "cancelled BUTTON_B [] 0 0"
is "the other has the controller, with nothing held" "$(heard one)" "added [] 0 1"
pad "up b" "x 0" "down a" "up a"
is "and its buttons" "$(heard one | grep -o 'down.*')" "down BUTTON_A [BUTTON_A] 0 1|up BUTTON_A [] 0 1"
is "which the one at the back doesn't hear" "$(heard two)" ""

# the menu, opened by the controller
pad "down view" "down b" "up b" "up view"
heard one > /dev/null
pad "down a" "up a" # Resume
is "the menu has the controller to itself" "$(heard one)$(heard two)" ""
pad "down view" "down b" "up b" "up view"
heard one > /dev/null
front two
is "a menu left open doesn't keep the other from it" "$(heard two)" "added [] 0 1"
pad "down a" "up a"
is "there it is the game's" "$(heard two)" "down BUTTON_A [BUTTON_A] 0 1|up BUTTON_A [] 0 1"
front one
heard one > /dev/null
pad "down b" "up b"; sleep 1 # closes the menu
heard one > /dev/null
pad "down a" "up a"
is "back in front, its menu closes by it and the game goes on" "$(heard one)" "down BUTTON_A [BUTTON_A] 0 1|up BUTTON_A [] 0 1"

front two
heard two > /dev/null
in_home two stop
is "the one in front ends: the one left has it" "$(heard one | grep -o '[^|]*$')" "added [] 0 1"
pad "down a" "up a"
is "and plays on" "$(heard one)" "down BUTTON_A [BUTTON_A] 0 1|up BUTTON_A [] 0 1"

# the menu pauses the game, once Android has given it all that the controller did: or it "isn't responding" 5 seconds later
in_home one stop
unset POGUE_OVERLAY_PAUSE
in_home two start 2> /dev/null
play two
state() { sed 's/.*) \(.\).*/\1/' "/proc/$(pgrep -f "^$game")/stat"; }
complaints() { in_home two logcat -d -b all | grep -c "ANR in"; }
heard two > /dev/null
pad "down view" "down b" "up b" "up view"; sleep 0.5
is "the menu pauses the game" "$(state)" T
sleep 7
is "which Android doesn't mind" "$(complaints)" 0
pad "down a" "up a"; sleep 0.5
is "it goes on, and nothing is held" "$(state) $(heard two | grep -o '[[][^|]*$')" "S [] 0 1"
pad "down view" "down b" "up view"; sleep 1.5
is "a button that stays held doesn't keep it from pausing" "$(state)" T
sleep 7; pad "up b"; sleep 7
is "nor does Android mind that" "$(state) $(complaints)" "T 0"
pad "down a" "up a"; sleep 0.5
is "it goes on, and nothing is held any more" "$(state) $(heard two | grep -o '[[][^|]*$')" "S [] 0 1"
[ $bad = 0 ] && echo "All as it should be"
exit $bad
