# Android template / `nexac build apk`

NEXA (by Yassin T. Ibrahim, inventor) packages an Android app with:

```sh
nexac build apk [file|dir] [-o out.apk] [--name "My App"]
                [--package iq.nexa.myapp] [--assets <web-ui-dir>]
                [--sdk <android-sdk>] [--version-code N]
# equivalent: nexac build --target apk ...
```

What lands in the APK:

- A generated **Kotlin WebView shell** (`MainActivity.kt`, generated at
  build time — there is no template directory to keep in sync). It is
  fully offline: no `INTERNET` permission, and it serves bundled assets
  under `https://nexa.local/`, blocking every other host.
- The **NEXA core**: `assets/app/main.nx` (plus every other project
  source and `nexa.toml`) and the compiled `assets/app/app.nxbc`
  bytecode, with `assets/app/app.json` metadata. The program is
  compiled first, so a program that does not check does not package.
- The **web UI** under `assets/www/`: the `--assets` directory when
  given (it must contain `index.html` — for example a Studio export or
  a `std::gui`/`std::web` front end), otherwise a generated page
  showing the bundled source.
- An adaptive launcher icon (vector "N" on dark), min SDK 26,
  target SDK 35.

Pipeline (no Gradle daemon): `aapt2 compile/link` → `javac` (R.java) →
Kotlin compiler (embeddable jar) → `d8` → append `classes.dex` →
`zipalign` → `apksigner sign` → `apksigner verify` + `aapt2 dump
badging`, whose output is printed as proof.

## Toolchain discovery

Nothing is downloaded. `nexac` looks for, in order:

- **Android SDK** (build-tools `aapt2`/`d8`/`zipalign`/`apksigner` +
  a platform `android.jar`): `--sdk` (authoritative when given),
  `$ANDROID_HOME`, `$ANDROID_SDK_ROOT`, `~/workspace/tools/android-sdk`,
  `~/Android/Sdk`, `~/Library/Android/sdk`, `/opt/android-sdk`,
  `/usr/lib/android-sdk`. Newest build-tools wins; the platform is the
  newest at or below API 35 when available.
- **JDK** (`java`/`javac`/`keytool`, 17+): `$JAVA_HOME`,
  `~/workspace/tools/jdk17`, `~/workspace/tools/jdk`, `/usr/lib/jvm/*`,
  `javac` on `PATH`.
- **Kotlin compiler** (`kotlin-compiler-embeddable` + `kotlin-stdlib`
  jars): `$NEXA_KOTLIN_LIB`, `kotlinc` on `PATH` (`../lib`),
  `~/workspace/tools/gradle-*/lib`, `/usr/share/kotlin/lib`,
  `/opt/kotlin/lib`.

If anything is missing, the error lists **every** missing piece and how
to point `nexac` at it, and exits 1 without producing an APK.

## Signing — honest limits

- Signing uses the standard Android **debug key**
  (`~/.android/debug.keystore`, alias `androiddebugkey`, created with
  `keytool` when absent). The APK installs on a device for testing
  (`adb install out.apk`); it is **not** a Play Store release build and
  there is no release-key option yet.
- The shell does **not execute the NEXA VM on-device yet**: the core
  source/bytecode is bundled and verified to compile, and the visible
  app is the `--assets` web UI (or the generated source page). Running
  `std::gui`/`std::web` programs on-device needs the VM/WASM engine in
  the shell, which is future work — not claimed here.
- `nexac new <name> --template android` still generates the Gradle
  project for the Android Studio route; `nexac build apk` is the
  no-Gradle route and needs no generated project.
