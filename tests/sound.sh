#!/bin/bash
# Android's sound driver has to sleep while there is no room: ALSA's PulseAudio plugin, with our changes, built for this computer and
# played many times into a PipeWire of its own that plays into nothing.
# usage: tests/sound.sh [ROUNDS]   Needs gcc, patch, pipewire, pipewire-pulse and wireplumber.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
rounds=${1:-8}
dir=$(mktemp -d)
trap 'kill $(jobs -p) 2>/dev/null || true; wait 2>/dev/null || true; rm -rf "$dir"' EXIT
"$repo/image/sound/source.sh" "$dir/source"
libs=$(ldconfig -p | awk '/x86-64/ && $1 ~ /^lib(asound.so.2|pulse.so.0)$/ { print $NF }')
# shellcheck disable=SC2086
gcc -shared -fPIC -DPIC -w -O2 -D_GNU_SOURCE -I"$dir/source/include" -o "$dir/plugin.so" "$dir"/source/pulse/{pcm_pulse,pulse}.c $libs
# shellcheck disable=SC2086
gcc -w -O2 -D_GNU_SOURCE -I"$dir/source/include" -o "$dir/play" "$repo/tests/sound.c" $libs
printf 'pcm_type.pulse { lib "%s" }\npcm.test { type pulse }\n' "$dir/plugin.so" > "$dir/asound.conf"
export ALSA_CONFIG_PATH=$dir/asound.conf DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent
unset PULSE_SERVER PIPEWIRE_REMOTE DISPLAY WAYLAND_DISPLAY
# (the fault came when nothing else played, so each of these has a sound server for itself)
one() {
  local d=$dir/$1 i s
  mkdir -p -m 700 "$d/run"; mkdir -p "$d/etc/pipewire.conf.d"
  cp /usr/share/pipewire/pipewire.conf /usr/share/pipewire/pipewire-pulse.conf "$d/etc/"
  echo 'context.objects = [ { factory = adapter args = { factory.name = support.null-audio-sink node.name = nothing media.class = Audio/Sink audio.position = [ FL FR ] } } ]' > "$d/etc/pipewire.conf.d/nothing.conf"
  export XDG_RUNTIME_DIR=$d/run PIPEWIRE_CONFIG_DIR=$d/etc XDG_STATE_HOME=$d
  trap 'kill $(jobs -p) 2>/dev/null' EXIT
  pipewire > "$d/log" 2>&1 & sleep 0.5
  pipewire-pulse >> "$d/log" 2>&1 & sleep 0.5
  wireplumber -p policy >> "$d/log" 2>&1 & sleep 0.8
  for i in $(seq "$rounds"); do for s in 0 0 40; do echo "$s $("$dir/play" $s || echo failed)"; done; done > "$d/result"
}
for n in {1..8}; do (one "$n") & done
for j in $(jobs -p); do wait "$j" 2>/dev/null || true; done
cat "$dir"/*/result | awk -v want=$((rounds * 24)) '
  $2 !~ /^[0-9]+$/ { print "could not play"; bad++; next }
  { n++; if ($2 > most) most = $2; if ($2 > 100) loops++; if ($1 == 0 && ($3 < 38000 || $3 > 58000)) { print "wrong speed:", $3; bad++ } }
  END { printf "%d starts, %d without a pause, at most %.1f %% of a processor core\n", n, loops, most / 10; exit (n != want || loops || bad) }' \
  && echo "ok   Android's sound driver sleeps while there is no room" || { echo "FAIL Android's sound driver"; exit 1; }
