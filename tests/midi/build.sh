#!/bin/bash
# Build the test game that listens to MIDI keyboards.
# usage: build.sh <out dir>    env (optional): ANDROID_SDK, JAVA_HOME
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1"; out=$(realpath "$1")
sdk=${ANDROID_SDK:-$(ls -d ~/Unity/Hub/Editor/*/Editor/Data/PlaybackEngines/AndroidPlayer/SDK 2>/dev/null | tail -1)}
jdk=${JAVA_HOME:-$(dirname "$sdk")/OpenJDK}
export JAVA_HOME=$jdk PATH=$jdk/bin:$PATH
bt=$(ls -d "$sdk"/build-tools/* | sort -V | tail -1)
jar=$(ls -d "$sdk"/platforms/android-3[3-6] | sort -V | head -1)/android.jar
b=$(mktemp -d); trap 'rm -rf "$b"' EXIT
keytool -genkeypair -keystore "$b/key.p12" -storetype pkcs12 -storepass midi-test -alias test -keyalg EC \
  -groupname secp256r1 -validity 36500 -dname "CN=MIDI test" 2>/dev/null
mkdir "$b/classes" "$b/dex"
javac -source 11 -target 11 -nowarn -Xlint:-options -classpath "$jar" -d "$b/classes" $(find "$here/src" -name '*.java')
"$bt/d8" --min-api 21 --lib "$jar" --output "$b/dex" $(find "$b/classes" -name '*.class')
"$bt/aapt2" link -I "$jar" --manifest "$here/AndroidManifest.xml" -o "$b/plain.apk"
(cd "$b/dex" && zip -q "$b/plain.apk" classes.dex)
"$bt/zipalign" -f 4 "$b/plain.apk" "$b/aligned.apk"
"$bt/apksigner" sign --v4-signing-enabled false --ks "$b/key.p12" --ks-pass pass:midi-test --out "$out/miditest.apk" "$b/aligned.apk"
