# Installing NEXA

## ملخص سريع (Arabic summary)

- **لينكس وماك:** نفّذ أمر واحد: `curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh` وبعدها أضف `~/.local/bin` إلى PATH إذا طلب منك.
- **ويندوز:** افتح PowerShell ونفّذ: `irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex`
- **أندرويد (Termux):** ثبّت Termux من F-Droid (نسخة Play قديمة)، ثم داخل Termux: `pkg update && pkg install rust clang git` وبعدها ابنِ من المصدر مثل ما موضح بقسم Termux جوّه. ملاحظة: ملفات Linux الجاهزة ما تشتغل على أندرويد.
- **من المصدر (أي نظام):** ثبّت Rust من rustup، ثم `git clone https://github.com/alexiq01/NEXA.git && cd NEXA && cargo install --path cli`
- التحقق: `nexac version` ثم `nexac init hello && cd hello && nexac run`
- تشغيل برامج VM ما يحتاج شي إضافي؛ الترجمة native تحتاج `clang` مثبّت على جهازك.

## Status — read this first

NEXA v0.1.0 is the first release. Prebuilt binaries are produced by the
release workflow (`.github/workflows/release.yml`) and attached to the
GitHub Release. The Linux x86_64 package and the Unix installer are
tested locally; Windows and macOS packages are built and smoke-tested
by CI. The Android/Termux asset (`aarch64-linux-android`) is added by
the updated release workflow and appears from the next release after
that workflow update is in place — until then, Termux users build from
source (see the Termux section below), which works today. Note that
the prebuilt Linux-gnu binaries do **not** run on Android/Termux
(glibc vs Android's bionic libc); do not download those for a phone.

## One-line installers

Linux / macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex
```

The installers detect your OS/architecture, download the matching asset
from GitHub Releases, verify its SHA-256 checksum against the published
`SHA256SUMS`, and install `nexac` + `nexa` without sudo/admin:

- Linux/macOS: `~/.local/bin` (override with `NEXA_INSTALL_DIR`)
- Android/Termux: `$PREFIX/bin` — already on `PATH` in Termux (the
  installer detects Termux and picks the `aarch64-linux-android` asset)
- Windows: `%LOCALAPPDATA%\NEXA\bin` (override with `$env:NEXA_INSTALL_DIR`)

Pin a version with `NEXA_VERSION=v0.1.0`. If the install directory is not
on your `PATH`, the installer prints the exact line to add.

## Prebuilt binaries (manual download)

From the [Releases page](https://github.com/alexiq01/NEXA/releases):

| System | Asset |
|---|---|
| Linux x86_64 | `nexa-v0.1.0-x86_64-unknown-linux-gnu.tar.gz` |
| Linux ARM64 | `nexa-v0.1.0-aarch64-unknown-linux-gnu.tar.gz` |
| Windows x86_64 | `nexa-v0.1.0-x86_64-pc-windows-msvc.zip` |
| macOS Intel | `nexa-v0.1.0-x86_64-apple-darwin.tar.gz` |
| macOS Apple Silicon | `nexa-v0.1.0-aarch64-apple-darwin.tar.gz` |
| Android/Termux ARM64 | `nexa-v0.1.0-aarch64-linux-android.tar.gz` (from the next release; see Termux section) |
| Checksums | `SHA256SUMS` |

Each archive contains `nexac`, `nexa`, `README.md`, `LICENSE`, and
`examples/hello.nx`. Extract it and put the binaries somewhere on `PATH`:

```sh
# Linux / macOS
tar -xzf nexa-v0.1.0-x86_64-unknown-linux-gnu.tar.gz
mkdir -p ~/.local/bin && cp nexac nexa ~/.local/bin/
```

```powershell
# Windows
Expand-Archive nexa-v0.1.0-x86_64-pc-windows-msvc.zip -DestinationPath $env:LOCALAPPDATA\NEXA\bin
```

Verify the download before extracting:

```sh
# Linux
sha256sum -c SHA256SUMS --ignore-missing
# macOS
shasum -a 256 -c SHA256SUMS
```

```powershell
# Windows: compare with the line for your asset in SHA256SUMS
Get-FileHash nexa-v0.1.0-x86_64-pc-windows-msvc.zip -Algorithm SHA256
```

## Android (Termux)

> **بالعربي:** على التلفون استخدم Termux من F-Droid. الطريقة المضمونة
> اليوم هي البناء من المصدر بالأوامر جوّه (تاخذ وقت أول مرة). ملفات
> Linux الجاهزة ما تشتغل على أندرويد، فلا تنزّلها للتلفون. حزمة
> أندرويد جاهزة (`aarch64-linux-android`) تنضاف بالإصدار الجاي،
> وبعدها نفس أمر التثبيت بسطر واحد يشتغل داخل Termux.

Install Termux from [F-Droid](https://f-droid.org/packages/com.termux/)
— the Google Play build is outdated and its package repositories are
broken. Then pick one route:

### Route 1: build from source in Termux (works today)

```sh
pkg update && pkg install rust clang git
git clone https://github.com/alexiq01/NEXA.git
cd NEXA
cargo install --path cli
nexac version
```

`cargo install` puts `nexac` and `nexa` in `~/.cargo/bin`; Termux
usually has that on `PATH` already — if `nexac` is not found, run
`export PATH="$HOME/.cargo/bin:$PATH"`. First build on a phone takes a
while and uses a few hundred MB of storage; keep the phone plugged in
and Termux in the foreground. Optional: `termux-setup-storage` gives
Termux access to shared storage (`~/storage`) if you want your `.nx`
files there.

First program:

```sh
nexac init hello
cd hello
nexac run                 # VM target: works as-is
nexac run --target native # native executable, linked with Termux clang
nexa                      # interactive REPL
```

The VM target needs nothing extra. The native target uses the Termux
`clang` you installed above and produces an Android (bionic) executable
that runs in Termux.

### Route 2: prebuilt Android asset (from the next release)

The release workflow cross-compiles `nexa-v<version>-aarch64-linux-android.tar.gz`
with the Android NDK. Once a release containing it is published, the
one-line installer works inside Termux — it detects Termux, downloads
the Android asset (not the Linux-gnu one), verifies the checksum, and
installs into `$PREFIX/bin`:

```sh
pkg install curl
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
nexac version
```

CI can only build-verify this asset (the runner has no Android
runtime), so it is device-verified by the owner in Termux instead.

### Termux troubleshooting

- **`nexac: not found` after `cargo install`** — add Cargo's bin dir:
  `export PATH="$HOME/.cargo/bin:$PATH"` (append to `~/.bashrc`).
- **`cannot execute: required file not found` / linker errors when
  running a downloaded binary** — you downloaded a Linux-gnu asset;
  those need glibc and cannot run on Android's bionic. Use route 1,
  or the `aarch64-linux-android` asset when available.
- **`pkg` fails or packages are ancient** — you have the Play Store
  Termux. Uninstall it and install Termux from F-Droid, then retry.
- **Check your architecture** — `uname -m` should print `aarch64`
  (most modern phones). The prebuilt Android asset is aarch64-only;
  other architectures must use route 1.
- **Build killed / out of memory** — close other apps, plug in the
  charger, and retry; `cargo install --path cli -j 2` limits parallel
  jobs if RAM is tight.

## Build from source (works today, every platform)

Prerequisites:

| System | Needed |
|---|---|
| All | Rust stable via [rustup](https://rustup.rs), Git |
| Linux | a C compiler; `clang` for the native target |
| macOS | Xcode Command Line Tools (`xcode-select --install`, provides clang) |
| Windows | Visual Studio Build Tools (MSVC) for Rust. VM target only: the native target is not supported on Windows yet (POSIX/pthread runtime; `NX0501`) |
| Android/Termux | `pkg install rust clang git` (Termux from F-Droid) — see Termux section |

```sh
git clone https://github.com/alexiq01/NEXA.git
cd NEXA
cargo install --path cli
nexac version
```

`cargo install` places `nexac` and `nexa` in `~/.cargo/bin`
(`%USERPROFILE%\.cargo\bin` on Windows), which rustup already adds to
`PATH` on most setups.

## Requirements by target

| | VM target (default) | Native target |
|---|---|---|
| Extra software | none | `clang` on PATH (links the executable); not supported on Windows yet |
| FFI (C/C++/Rust libraries) | refused with a clear diagnostic | supported; link libraries via `#[link]` / manifest |
| Startup | in-process | standalone executable |

## First program

```sh
nexac init hello
cd hello
nexac run                 # VM target
nexac run --target native # native executable (needs clang)
nexac check src/main.nx
nexa                      # interactive REPL
```

## Update and uninstall

- **Update:** re-run the one-line installer, or `git pull && cargo install --path cli` from source.
- **Uninstall:** delete `nexac` and `nexa` from the install directory
  (`~/.local/bin`, `%LOCALAPPDATA%\NEXA\bin`, or `~/.cargo/bin`). NEXA
  installs nothing else and writes no registry/config entries.

## For the repository owner: enabling release downloads

The Muse GitHub App cannot push `.github/workflows/*.yml` (no
`workflows` permission), so add these two files once via the GitHub web
UI (**Add file → Create new file**):

1. `.github/workflows/ci.yml` — build/test/clippy on Linux/Windows/macOS
2. `.github/workflows/release.yml` — on a `v*` tag, builds all six
   platform assets (including `aarch64-linux-android` for Termux,
   cross-compiled with the Android NDK; build-verified in CI,
   device-verified in Termux since the runner cannot execute Android
   binaries), smoke-tests the others, and attaches them plus
   `SHA256SUMS` to the GitHub Release

Then publish the release (tag `v0.1.0`); the workflow fills in the
downloadable assets automatically, and the one-line installers start
working against them. When `release.yml` itself changes (e.g. the
Android asset), update it through the web UI the same way and cut a
new tag so the new asset is built.
