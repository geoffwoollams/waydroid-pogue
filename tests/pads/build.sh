#!/bin/bash
# Build the test game that writes down what the controllers do, for run.sh, or the one in another folder (tests/lan for two.sh, tests/block for block.sh).
# usage: build.sh <the APK to make> [folder]    env (optional): ANDROID_SDK, JAVA_HOME
set -euo pipefail
here=$(cd "${2:-$(dirname "$0")}" && pwd)
out=$(realpath -m "$1")
sdk=${ANDROID_SDK:-$(ls -d ~/Unity/Hub/Editor/*/Editor/Data/PlaybackEngines/AndroidPlayer/SDK 2>/dev/null | tail -1)}
jdk=${JAVA_HOME:-$(dirname "$sdk")/OpenJDK}
export JAVA_HOME=$jdk PATH=$jdk/bin:$PATH
bt=$(ls -d "$sdk"/build-tools/* | sort -V | tail -1)
jar=$(ls -d "$sdk"/platforms/android-3[3-6] | sort -V | head -1)/android.jar
b=$(mktemp -d); trap 'rm -rf "$b"' EXIT

keytool -genkeypair -keystore "$b/key.p12" -storetype pkcs12 -storepass pads-test -alias test -keyalg EC \
  -groupname secp256r1 -validity 36500 -dname "CN=Pads test" 2>/dev/null
mkdir "$b/classes" "$b/dex"
javac -source 11 -target 11 -nowarn -Xlint:-options -classpath "$jar" -d "$b/classes" $(find "$here/src" -name '*.java')
"$bt/d8" --min-api 26 --lib "$jar" --output "$b/dex" $(find "$b/classes" -name '*.class')
"$bt/aapt2" link -I "$jar" --manifest "$here/AndroidManifest.xml" -o "$b/plain.apk"
(cd "$b/dex" && zip -q "$b/plain.apk" classes.dex)
# (a program in C goes along as if it were a library: Android puts those where the game can run them)
if [ -e "$here/try.c" ]; then
  cc=("${ANDROID_NDK:-$(dirname "$sdk")/NDK}"/toolchains/llvm/prebuilt/linux-x86_64/bin/clang --target=x86_64-linux-android26 -O1)
  mkdir -p "$b/lib/x86_64"; "${cc[@]}" -o "$b/lib/x86_64/libtry.so" "$here/try.c"
  "${cc[@]}" -shared -o "$b/lib/x86_64/libtie.so" "$here/tie.c"
  (cd "$b" && zip -q plain.apk lib/x86_64/*.so)
fi
"$bt/zipalign" -f 4 "$b/plain.apk" "$b/aligned.apk"
"$bt/apksigner" sign --v4-signing-enabled false --ks "$b/key.p12" --ks-pass pass:pads-test --out "$out" "$b/aligned.apk"
