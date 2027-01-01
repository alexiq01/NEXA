#!/usr/bin/env bash
# Manual release build (aapt2 + kotlinc + d8 + zipalign + apksigner).
# Gradle files are kept for a normal Android Studio build; this script is
# the proven path in this sandbox (Gradle daemon socket is blocked here).
# Studio assets (Monaco + WASM) live in app/src/main/assets/studio and are
# synced from apps/desktop/studio (offline-patched) — see README.md.
set -euo pipefail
cd "$(dirname "$0")"
export JAVA_HOME="${JAVA_HOME:-$HOME/workspace/tools/jdk17}"
export PATH="$JAVA_HOME/bin:$PATH"
SDK="${ANDROID_HOME:-$HOME/workspace/tools/android-sdk}"
BT="$SDK/build-tools/37.0.0"
ANDROID_JAR="$SDK/platforms/android-35/android.jar"
KOTLIN_LIB="$HOME/workspace/tools/gradle-9.4.1/lib"
OUT=build/manual
rm -rf "$OUT" && mkdir -p "$OUT/gen" "$OUT/classes" "$OUT/dex"

"$BT/aapt2" compile --dir app/src/main/res -o "$OUT/compiled.zip"
sed 's|<manifest |<manifest package="iq.yassin.nexastudio" |' \
  app/src/main/AndroidManifest.xml > "$OUT/AndroidManifest.xml"
"$BT/aapt2" link -o "$OUT/base.apk" -I "$ANDROID_JAR" \
  --manifest "$OUT/AndroidManifest.xml" \
  --java "$OUT/gen" \
  -A app/src/main/assets \
  --min-sdk-version 26 --target-sdk-version 35 \
  --version-code 8 --version-name 1.6.1 \
  "$OUT/compiled.zip"

"$JAVA_HOME/bin/javac" -source 17 -target 17 -cp "$ANDROID_JAR" -d "$OUT/classes" \
  $(find "$OUT/gen" -name '*.java')

"$JAVA_HOME/bin/java" -cp "$KOTLIN_LIB/*" \
  org.jetbrains.kotlin.cli.jvm.K2JVMCompiler \
  -cp "$ANDROID_JAR:$OUT/classes:$KOTLIN_LIB/kotlin-stdlib-2.3.0.jar" \
  -jvm-target 17 -d "$OUT/classes" \
  app/src/main/java/iq/yassin/nexastudio/MainActivity.kt

"$BT/d8" --release --min-api 26 --lib "$ANDROID_JAR" --output "$OUT/dex" \
  $(find "$OUT/classes" -name '*.class') "$KOTLIN_LIB/kotlin-stdlib-2.3.0.jar"

cp "$OUT/base.apk" "$OUT/unsigned.apk"
(cd "$OUT/dex" && zip -q ../unsigned.apk classes.dex)
"$BT/zipalign" -f 4 "$OUT/unsigned.apk" "$OUT/aligned.apk"

# Signing passwords are read from keystore.properties, never printed.
PASS=$(grep '^storePassword=' keystore.properties | cut -d= -f2-)
"$BT/apksigner" sign \
  --ks release-key/nexastudio-release.jks \
  --ks-key-alias nexastudio \
  --ks-pass "pass:$PASS" --key-pass "pass:$PASS" \
  --out "$OUT/NEXA-Studio-Android.apk" "$OUT/aligned.apk"
"$BT/apksigner" verify --verbose "$OUT/NEXA-Studio-Android.apk" | head -5
ls -lh "$OUT/NEXA-Studio-Android.apk"
sha256sum "$OUT/NEXA-Studio-Android.apk"
