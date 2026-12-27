# NEXA targets and app platforms

Honest matrix: what is verified, what is CI-only, and what is not
verified. `nexac new <name> --template cli|web|android|desktop|apple`
scaffolds each app kind.

| Platform | Route | Status |
|---|---|---|
| Linux x86_64 / ARM64 | native (`nexac build --target native`) + VM | Verified locally and in CI; release assets published |
| Windows x86_64 | native (Win32 runtime shim) + VM | CI-verified; not yet verified on a real Windows machine by the author |
| macOS Intel / Apple Silicon | native + VM | CI-built release assets; Intel asset cross-compiled, archive-checked |
| Android (Termux) | `aarch64-linux-android` asset, install.sh | CI-built; device test by author pending |
| Android app | `nexac new --template android`: Kotlin WebView shell + NEXA core (`src/main.nx`, std::web) | Template generated, NEXA core compiles (`nexac check`); APK build/signing needs Android SDK, not done by nexac |
| Desktop app | `nexac new --template desktop`: Electron shell + std::gui core, or native binary | Template generated, core compiles; Electron packaging/signing on your machine |
| Apple (iOS/macOS app) | `nexac new --template apple`: SwiftUI/WKWebView shell + NEXA core | **Unverified**: needs macOS + Xcode + Apple Developer signing; cannot be built on Linux/Windows |
| Web browser | VM compiled to WebAssembly (NEXA Studio) | Verified live; networking/filesystem are honest stubs in browser |

## Commands

```sh
nexac new myapp --template web
cd myapp && nexac run            # http://127.0.0.1:8080
nexac build --target native      # native executable (host OS)
nexac build --target vm          # portable .nxbc bytecode
nexac target                     # list targets and capabilities
```

Cross-compiling the Rust toolchain side (for building `nexac`
itself): `rustup target add aarch64-linux-android aarch64-apple-ios
aarch64-apple-darwin x86_64-pc-windows-msvc`. Release assets for
Linux/Windows/macOS/Android are built by the GitHub release
workflow; see docs/install.md.

## Signing

- Android: your keystore, via Android Studio/Gradle.
- Windows: unsigned by default (SmartScreen warning); sign with
  your code-signing certificate.
- Apple: Apple Developer account + Xcode signing is mandatory for
  distribution; there is no way around it.
