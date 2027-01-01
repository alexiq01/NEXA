# NEXA Studio — Android

Kotlin WebView app (`iq.yassin.nexastudio`) bundling the full NEXA Studio IDE
offline: Monaco 0.52.2 + the real NEXA VM compiled to WebAssembly, served
from APK assets under `https://nexastudio.local/` via
`shouldInterceptRequest` with correct MIME types (`application/wasm` etc.).
No INTERNET permission. Files persist in DOM storage; import/export use
the Storage Access Framework through a `window.nexaDesktop` bridge with
the same shape as the desktop app.

Studio assets in `app/src/main/assets/studio/` are synced from
`apps/desktop/studio/` (already offline-patched: local Monaco, no CDN).
Re-sync after Studio changes:
`rsync -a --delete --exclude README.md --exclude manifest.webmanifest ../desktop/studio/ app/src/main/assets/studio/`

Build: `./build-manual.sh` (aapt2+kotlinc+d8+apksigner; Gradle files kept
for Android Studio). Signing: own keystore in `release-key/` +
`keystore.properties` (never commit/publish those).
