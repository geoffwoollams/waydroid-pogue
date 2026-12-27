#!/bin/bash
# Lay out ALSA's PulseAudio plugin with our changes, and the headers it needs. usage: image/sound/source.sh <new dir>
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
from=$repo/upstream/sound to=$1
mkdir -p "$to/include/alsa"
cp -r "$from/alsa-plugins/pulse" "$to/"
for p in "$repo"/patches/alsa-plugins/*.patch; do patch -s -d "$to" -p1 < "$p"; done
cp -r "$from/pulseaudio/src/pulse" "$to/include/"
cp "$from"/alsa-lib/include/*.h "$to/include/alsa/"
# (alsa-lib's configure puts this one together)
{
  cat "$from/alsa-lib/include/asoundlib-head.h"
  for h in asoundef global input output error conf pcm rawmidi timer hwdep control mixer seq_event seq seqmid seq_midi_event; do echo "#include <alsa/$h.h>"; done
  cat "$from/alsa-lib/include/asoundlib-tail.h"
} > "$to/include/alsa/asoundlib.h"
echo '#define SND_LIB_SUBMINOR 0' > "$to/include/alsa/version.h"
