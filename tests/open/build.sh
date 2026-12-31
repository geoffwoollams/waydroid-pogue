#!/bin/bash
# Build the test game in several versions and signatures: for src/apk.rs (tests/open/files, which are in the repository) and run.sh.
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

for k in first second; do
  keytool -genkeypair -keystore "$b/$k.p12" -storetype pkcs12 -storepass open-test -alias test -keyalg EC \
    -groupname secp256r1 -validity 36500 -dname "CN=Open test $k" 2>/dev/null
done
"$bt/apksigner" rotate --out "$b/lineage" --old-signer --ks "$b/first.p12" --ks-pass pass:open-test \
  --new-signer --ks "$b/second.p12" --ks-pass pass:open-test
mkdir "$b/classes" "$b/dex"
javac -source 11 -target 11 -nowarn -Xlint:-options -classpath "$jar" -d "$b/classes" $(find "$here/src" -name '*.java')
"$bt/d8" --min-api 21 --lib "$jar" --output "$b/dex" $(find "$b/classes" -name '*.class')

plain() { # <version> <lowest Android> <out>
  sed "s/VERSION/$1/g; s/MINIMUM/$2/" "$here/AndroidManifest.xml" > "$b/AndroidManifest.xml"
  "$bt/aapt2" link -I "$jar" --manifest "$b/AndroidManifest.xml" -o "$b/plain.apk"
  (cd "$b/dex" && zip -q "$b/plain.apk" classes.dex)
  "$bt/zipalign" -f 4 "$b/plain.apk" "$3"
}
sign() { # <in> <out> <key> [options...]
  local from=$1 to=$2 key=$3; shift 3
  "$bt/apksigner" sign --v4-signing-enabled false --ks "$b/$key.p12" --ks-pass pass:open-test "$@" --out "$to" "$from"
}
for v in 1 2 3; do
  plain $v 26 "$b/$v.apk"
  sign "$b/$v.apk" "$out/v$v.apk" first
done
sign "$b/2.apk" "$out/v2-other.apk" second
cp "$b/2.apk" "$out/v2-unsigned.apk"
sign "$b/2.apk" "$out/v2-scheme2.apk" first --v3-signing-enabled false
plain 2 21 "$b/old.apk"
sign "$b/old.apk" "$out/v2-jar.apk" first --v1-signing-enabled true --v2-signing-enabled false --v3-signing-enabled false
"$bt/apksigner" sign --v4-signing-enabled false --lineage "$b/lineage" --rotation-min-sdk-version 28 \
  --ks "$b/first.p12" --ks-pass pass:open-test --next-signer --ks "$b/second.p12" --ks-pass pass:open-test \
  --out "$out/v3-rotated.apk" "$b/3.apk"
# One with a picture made of layers and drawings
sed 's/VERSION/2/g; s/MINIMUM/26/; s/<application/<application android:icon="@mipmap\/game"/' "$here/AndroidManifest.xml" > "$b/AndroidManifest.xml"
"$bt/aapt2" compile --dir "$here/icon" -o "$b/icon.zip"
"$bt/aapt2" link -I "$jar" --manifest "$b/AndroidManifest.xml" -o "$out/icon.apk" "$b/icon.zip"
# A bundle: the game, and a part with nothing in it
sed 's/VERSION/2/g' "$here/split.xml" > "$b/AndroidManifest.xml"
"$bt/aapt2" link -I "$jar" --manifest "$b/AndroidManifest.xml" -o "$b/split.apk"
sign "$b/split.apk" "$b/config.extra.apk" first --min-sdk-version 26
cp "$out/v2.apk" "$b/base.apk"
(cd "$b" && rm -f "$out/v2.apks" && zip -q "$out/v2.apks" base.apk config.extra.apk)
ls -la "$out"
