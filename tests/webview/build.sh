#!/bin/bash
# Build the app with the web page, for run.sh.
# usage: build.sh <out.apk>    env (optional): ANDROID_SDK, JAVA_HOME, TARGET (the Android version it is made for: 33)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=$(realpath -m "$1")
sdk=${ANDROID_SDK:-$(ls -d ~/Unity/Hub/Editor/*/Editor/Data/PlaybackEngines/AndroidPlayer/SDK 2>/dev/null | tail -1)}
jdk=${JAVA_HOME:-$(dirname "$sdk")/OpenJDK}
export JAVA_HOME=$jdk PATH=$jdk/bin:$PATH
bt=$(ls -d "$sdk"/build-tools/* | sort -V | tail -1)
jar=$(ls -d "$sdk"/platforms/android-3[3-6] | sort -V | head -1)/android.jar
b=$(mktemp -d); trap 'rm -rf "$b"' EXIT
mkdir "$b/classes" "$b/dex"
keytool -genkeypair -keystore "$b/key.p12" -storetype pkcs12 -storepass web-test -alias test -keyalg EC \
  -groupname secp256r1 -validity 36500 -dname "CN=Web test" 2>/dev/null
javac -source 11 -target 11 -nowarn -Xlint:-options -classpath "$jar" -d "$b/classes" $(find "$here/src" -name '*.java')
"$bt/d8" --min-api 26 --lib "$jar" --output "$b/dex" $(find "$b/classes" -name '*.class')
sed "s/TARGET/${TARGET:-33}/" "$here/AndroidManifest.xml" > "$b/AndroidManifest.xml"
"$bt/aapt2" link -I "$jar" -A "$here/assets" --manifest "$b/AndroidManifest.xml" -o "$b/plain.apk"
(cd "$b/dex" && zip -q "$b/plain.apk" classes.dex)
"$bt/zipalign" -f 4 "$b/plain.apk" "$b/aligned.apk"
"$bt/apksigner" sign --v4-signing-enabled false --ks "$b/key.p12" --ks-pass pass:web-test --out "$out" "$b/aligned.apk"
