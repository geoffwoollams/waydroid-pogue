#!/bin/bash
# Build the APKs that go into the image, with the Android SDK's command-line tools (no Gradle):
#   <out>/system/app/PogueHome/PogueHome.apk               blank home + stand-in lock screen
#   <out>/system/product/overlay/PogueFramework.apk        framework settings overlay
# usage: build.sh <out dir>    env: ANDROID_SDK, JAVA_HOME, POGUE_KEYSTORE (optional)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=$(realpath -m "$1")
sdk=${ANDROID_SDK:-$(ls -d ~/Unity/Hub/Editor/*/Editor/Data/PlaybackEngines/AndroidPlayer/SDK 2>/dev/null | tail -1)}
jdk=${JAVA_HOME:-$(dirname "$sdk")/OpenJDK}
export JAVA_HOME=$jdk PATH=$jdk/bin:$PATH
bt=$(ls -d "$sdk"/build-tools/* | sort -V | tail -1)
jar=$(ls -d "$sdk"/platforms/android-3[3-6] | sort -V | head -1)/android.jar
ks=${POGUE_KEYSTORE:-$here/../work/keys/pogue-home.p12}
b=$(mktemp -d); trap 'rm -rf "$b"' EXIT

if [ ! -f "$ks" ]; then
  mkdir -p "$(dirname "$ks")"
  keytool -genkeypair -keystore "$ks" -storetype pkcs12 -storepass pogue-home -keypass pogue-home \
    -alias pogue -keyalg RSA -keysize 3072 -validity 36500 -dname "CN=Pogue Home" >/dev/null 2>&1
fi
sign() { "$bt/zipalign" -f -p 4 "$1" "$1.al" && "$bt/apksigner" sign --v4-signing-enabled false --ks "$ks" --ks-pass pass:pogue-home --out "$2" "$1.al"; }

# PogueHome
mkdir -p "$b/classes" "$b/dex" "$out/system/app/PogueHome"
javac -source 11 -target 11 -nowarn -Xlint:-options -classpath "$jar" -d "$b/classes" $(find "$here/src" -name '*.java') 2>&1 | grep -v '^Note:' || true
"$bt/d8" --min-api 33 --lib "$jar" --output "$b/dex" $(find "$b/classes" -name '*.class')
"$bt/aapt2" link -I "$jar" --manifest "$here/AndroidManifest.xml" -o "$b/home.apk"
(cd "$b/dex" && zip -q -0 "$b/home.apk" classes.dex)
sign "$b/home.apk" "$out/system/app/PogueHome/PogueHome.apk"

# Framework overlay
mkdir -p "$b/ov" "$out/system/product/overlay"
"$bt/aapt2" compile --dir "$here/overlay-framework/res" -o "$b/ov/res.zip"
"$bt/aapt2" link -I "$jar" --manifest "$here/overlay-framework/AndroidManifest.xml" -o "$b/ov.apk" "$b/ov/res.zip"
sign "$b/ov.apk" "$out/system/product/overlay/PogueFramework.apk"

find "$out" -name '*.apk' -exec ls -la {} \;
