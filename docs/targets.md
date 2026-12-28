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

## Runtime dependencies (v1.0.0)

TLS and SQLite are the two features with platform runtime
dependencies on the **native** target. The VM bundles both, so
`nexac run` (VM) needs nothing extra anywhere.

| Feature | VM target | Native target | Browser (Studio/WASM) |
|---|---|---|---|
| HTTPS client (`std::http`, `tls_connect`) | rustls + WebPKI roots, bundled | system OpenSSL, dlopen at first use | stub: clear error |
| TLS server (`web::serve_tls`, WSS) | rustls, bundled | system OpenSSL, dlopen at first use | stub: clear error |
| SQLite (`std::db`) | rusqlite, bundled | system `libsqlite3`, dlopen at first use | stub: "database is not available in the browser" |
| Child processes (`std::process`) | host process spawn | `execvp` / `CreateProcess`, argv, no shell | stub: clear error |

- Native binaries do **not** link OpenSSL or `libsqlite3` at
  build time; they are loaded at runtime only when a program
  actually uses TLS/SQLite. A program that never touches them
  runs on a machine without either library. When one is missing,
  the call fails with an error naming what to install — never a
  silent fallback to plaintext or a fake database.
- Typical package names: `libssl3`/`openssl-libs` and
  `libsqlite3-0`/`sqlite-libs` on Linux; macOS ships both with
  the OS; on Windows the OpenSSL/SQLite DLLs must be present
  (CI-verified only, not yet device-verified — see matrix).
- Certificate verification is real on both targets (WebPKI
  roots on the VM, the OS trust store natively). Insecure and
  CA-PEM modes exist only as explicitly named opt-ins
  (`tls_connect_insecure`, `tls_connect_ca`) for local testing.
  Verification evidence: certificate-rejection tests plus
  CA-PEM mode against a local CA; a public-CA positive test
  could not run in the development sandbox (its proxy
  intercepts TLS), so that exact path is unproven there and is
  reported as such, not claimed.

## Verification matrix (v1.0.0 features)

| Feature | VM | Native | Notes |
|---|---|---|---|
| `&dyn Trait` / `&mut dyn Trait` | tested | tested | bytecode v7; `NX0231` object-safety |
| `async fn` + nested `await` | tested | tested | eager spawn, returns `Task<T>` |
| Recursive closures | tested | tested | VM environment cycle not reclaimed |
| HTTPS client + redirects/chunked | tested* | tested* | *public-CA positive test blocked by sandbox proxy; rejection + CA-PEM proven |
| TLS server / WSS | tested | tested | PEM cert/key files; native needs system OpenSSL |
| Concurrent web server + keep-alive | tested | tested | worker pool, router factory per worker |
| WebSocket broadcast | tested | tested | `web::broadcast` |
| `std::db` SQLite | tested (bundled) | tested (dlopen) | parameters bound as TEXT |
| `std::zip` | tested | tested | cross-verified with Python `zipfile`; write is stored-only |
| `std::env` / `std::process` / `std::test` | tested | tested | process: argv, no shell |
| `nexac fmt` / `test` / `doc`, NPMX publish/search | tested | — | duplicate publish is `NX0912` |
| Studio debugger panel | browser | — | replay-based; Studio apps not device-tested |
| Apple app template | — | — | **unverified**: needs macOS + Xcode |
| Windows native runtime | CI | CI | not yet run on a real Windows machine |
