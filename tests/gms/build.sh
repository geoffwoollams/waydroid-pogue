#!/bin/bash
# Build the test games that use Play services: <out>/gmstest-v1.apk and gmstest-v2.apk.
# They hold Google's own client libraries, downloaded from its Maven repository (kept in
# work/maven/). Those are under Google's SDK licence: for testing here, not for publishing.
# usage: build.sh <out dir>    env (optional): ANDROID_SDK, JAVA_HOME
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1"; out=$(realpath "$1")
sdk=${ANDROID_SDK:-$(ls -d ~/Unity/Hub/Editor/*/Editor/Data/PlaybackEngines/AndroidPlayer/SDK 2>/dev/null | tail -1)}
jdk=${JAVA_HOME:-$(dirname "$sdk")/OpenJDK}
export JAVA_HOME=$jdk PATH=$jdk/bin:$PATH
bt=$(ls -d "$sdk"/build-tools/* | sort -V | tail -1)
jar=$(ls -d "$sdk"/platforms/android-3[4-6] | sort -V | tail -1)/android.jar
b=$(mktemp -d); trap 'rm -rf "$b"' EXIT
gms=com.google.android.gms

build() { # <variant> <libraries...>
  local v=$1 w="$b/$1" lib name packages=""; shift
  local libs="$here/../../work/maven/$v"
  [ "$(cat "$libs/list" 2>/dev/null)" = "$*" ] || {
    rm -rf "$libs.new"; python3 "$here/maven.py" "$libs.new" "$@"; echo "$*" > "$libs.new/list"; rm -rf "$libs"; mv "$libs.new" "$libs"
  }
  mkdir -p "$w/jars" "$w/res" "$w/gen" "$w/classes" "$w/dex"
  for lib in "$libs"/*.jar; do cp "$lib" "$w/jars/"; done
  for lib in "$libs"/*.aar; do
    name=$(basename "$lib" .aar)
    mkdir "$w/$name"; unzip -q "$lib" -d "$w/$name"
    [ ! -f "$w/$name/classes.jar" ] || cp "$w/$name/classes.jar" "$w/jars/$name.jar"
    [ -z "$(ls -A "$w/$name/res" 2>/dev/null)" ] || "$bt/aapt2" compile --dir "$w/$name/res" -o "$w/res/$name.zip"
    packages="$packages:$(grep -oE 'package="[^"]+"' "$w/$name/AndroidManifest.xml" | head -1 | cut -d'"' -f2)"
  done
  # v2 doesn't ask to see Play services: every app must, as on a phone.
  local queries=(); [ "$v" = v1 ] || queries=(-e '/<queries>/,/<\/queries>/d')
  sed -e "s/VARIANT/$v/" "${queries[@]}" "$here/AndroidManifest.xml" > "$w/AndroidManifest.xml"
  "$bt/aapt2" link -I "$jar" --manifest "$w/AndroidManifest.xml" --auto-add-overlay --java "$w/gen" \
    --extra-packages "${packages#:}" -o "$w/app.apk" $(printf -- '-R %s ' "$w"/res/*.zip)
  javac -source 11 -target 11 -nowarn -Xlint:-options -classpath "$jar:$w/jars/*" -d "$w/classes" \
    $(find "$here/common" "$here/$v" "$w/gen" -name '*.java') 2>"$w/javac.log" \
    || { cat "$w/javac.log" >&2; return 1; }
  jar cf "$w/jars/app.jar" -C "$w/classes" .
  java -cp "$bt/lib/d8.jar" com.android.tools.r8.D8 --min-api 26 --lib "$jar" --output "$w/dex" "$w"/jars/*.jar >"$w/d8.log" 2>&1 \
    || { cat "$w/d8.log" >&2; return 1; }
  (cd "$w/dex" && zip -q -0 "$w/app.apk" classes*.dex)
  "$bt/zipalign" -f -p 4 "$w/app.apk" "$w/aligned.apk"
  "$bt/apksigner" sign --ks "$b/test.p12" --ks-pass pass:pogue-test --out "$out/gmstest-$v.apk" "$w/aligned.apk"
  rm -f "$out/gmstest-$v.apk.idsig"
}

keytool -genkeypair -keystore "$b/test.p12" -storetype pkcs12 -storepass pogue-test -alias test -keyalg RSA \
  -keysize 2048 -validity 3650 -dname "CN=Pogue GMS test" 2>/dev/null
build v1 $gms:play-services-games:23.1.0 $gms:play-services-auth:20.7.0 $gms:play-services-ads-identifier:18.0.1 \
  $gms:play-services-location:21.0.1 com.android.billingclient:billing:4.0.0 & one=$!
build v2 $gms:play-services-games-v2:22.1.0 $gms:play-services-auth:21.3.0 $gms:play-services-ads-identifier:18.3.0 \
  $gms:play-services-location:21.3.0 com.android.billingclient:billing:9.2.1 com.google.android.play:integrity:1.4.0 \
  com.google.android.play:review:2.0.2 com.google.firebase:firebase-dynamic-links:22.1.0 \
  com.android.installreferrer:installreferrer:2.2 & two=$!
wait $one; wait $two
ls -la "$out"/gmstest-*.apk
