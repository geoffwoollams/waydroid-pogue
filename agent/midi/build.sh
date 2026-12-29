#!/bin/bash
# Build Android's side of MIDI keyboards: a folder laid over the system image, which goes beside waydroid-pogue as midi/.
# usage: build.sh <out dir>    env (optional): ANDROID_SDK, JAVA_HOME
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=$(realpath -m "$1")
sdk=${ANDROID_SDK:-$(ls -d ~/Unity/Hub/Editor/*/Editor/Data/PlaybackEngines/AndroidPlayer/SDK 2>/dev/null | tail -1)}
jdk=${JAVA_HOME:-$(dirname "$sdk")/OpenJDK}
export JAVA_HOME=$jdk PATH=$jdk/bin:$PATH
bt=$(ls -d "$sdk"/build-tools/* | sort -V | tail -1)
jar=$(ls -d "$sdk"/platforms/android-3[3-6] | sort -V | head -1)/android.jar
b=$(mktemp -d); trap 'rm -rf "$b"' EXIT
mkdir -p "$b/classes" "$b/dex" "$out/root/system/framework"
javac -source 11 -target 11 -nowarn -Xlint:-options -classpath "$jar" -d "$b/classes" $(find "$here/src" -name '*.java')
"$bt/d8" --min-api 33 --lib "$jar" --output "$b/dex" $(find "$b/classes" -name '*.class')
touch -d @315532800 "$b/dex/classes.dex"
rm -f "$out/root/system/framework/pogue-midi.jar"
(cd "$b/dex" && zip -q -X "$out/root/system/framework/pogue-midi.jar" classes.dex)
cp -r "$here/files/system" "$out/root/"
chmod -R a+rX,u+w "$out"
