#!/bin/bash
# Build the APKs that go into the image, with the Android SDK's command-line tools (no Gradle):
#   <out>/system/app/PogueHome/PogueHome.apk               blank home + stand-in lock screen
#   <out>/system/product/overlay/PogueFramework.apk        framework settings overlay
#   <out>/system/priv-app/PogueGms/PogueGms.apk            offline stand-in for Google Play services
#   <out>/system/priv-app/PogueVending/PogueVending.apk    offline stand-in for the Play Store
# usage: build.sh <out dir>
# env (optional): ANDROID_SDK, JAVA_HOME, POGUE_KEYSTORE, POGUE_GMS_KEYSTORE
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
# sign <in.apk> <out.apk> [keystore]
sign() {
  "$bt/zipalign" -f -p 4 "$1" "$1.al"
  "$bt/apksigner" sign --v4-signing-enabled false --ks "${3:-$ks}" --ks-pass pass:pogue-home --out "$2" "$1.al"
}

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

# PogueGms and PogueVending, with a key of their own. The image is told to trust this key's
# certificate (image/trust-gms.py), which takes the place of microG's in a string inside
# services.jar and so must be exactly as long as that: 753 bytes, which this recipe gives.
gks=${POGUE_GMS_KEYSTORE:-$here/../work/keys/pogue-gms.p12}
if [ ! -f "$gks" ]; then
  mkdir -p "$(dirname "$gks")"
  cat > "$b/gms.cnf" <<'CNF'
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
C = ZZ
O = Pogue stand-ins
[ext]
subjectKeyIdentifier = hash
CNF
  openssl req -x509 -newkey rsa:2048 -noenc -sha256 -config "$b/gms.cnf" -set_serial 0x26ffa009 -days 8000 \
    -keyout "$b/gms.key" -out "$b/gms.pem" 2>/dev/null
  openssl pkcs12 -export -inkey "$b/gms.key" -in "$b/gms.pem" -name pogue -passout pass:pogue-home -out "$gks"
fi
mkdir -p "$b/gms-classes" "$b/gms-dex" "$b/gms-res/values"
javac -source 11 -target 11 -nowarn -Xlint:-options -classpath "$jar" -d "$b/gms-classes" $(find "$here/gms/src" -name '*.java')
"$bt/d8" --min-api 33 --lib "$jar" --output "$b/gms-dex" $(find "$b/gms-classes" -name '*.class')
printf '<resources><string name="google_certificate" translatable="false">%s</string></resources>' \
  "$(tr -d '\n' < "$here/gms/google-certificate.hex")" > "$b/gms-res/values/strings.xml"
"$bt/aapt2" compile --dir "$b/gms-res" -o "$b/gms-res.zip"
for a in PogueGms:gms PogueVending:vending; do
  name=${a%:*}
  mkdir -p "$out/system/priv-app/$name"
  "$bt/aapt2" link -I "$jar" --manifest "$here/${a#*:}/AndroidManifest.xml" -o "$b/$name.apk" "$b/gms-res.zip"
  (cd "$b/gms-dex" && zip -q -0 "$b/$name.apk" classes.dex)
  sign "$b/$name.apk" "$out/system/priv-app/$name/$name.apk" "$gks"
done

find "$out" -name '*.apk' -exec ls -la {} \;
