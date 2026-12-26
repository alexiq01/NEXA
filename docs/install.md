# Installing NEXA

## ملخص سريع (Arabic summary)

- **لينكس وماك:** نفّذ أمر واحد: `curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh` وبعدها أضف `~/.local/bin` إلى PATH إذا طلب منك.
- **ويندوز:** افتح PowerShell ونفّذ: `irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex`
- **من المصدر (أي نظام):** ثبّت Rust من rustup، ثم `git clone https://github.com/alexiq01/NEXA.git && cd NEXA && cargo install --path cli`
- التحقق: `nexac version` ثم `nexac init hello && cd hello && nexac run`
- تشغيل برامج VM ما يحتاج شي إضافي؛ الترجمة native تحتاج `clang` مثبّت على جهازك.

## Status — read this first

NEXA v0.1.0 is the first release. Prebuilt binaries are produced by the
release workflow (`.github/workflows/release.yml`) and attached to the
GitHub Release. **Until the repository owner adds the workflow files
through the GitHub web UI and publishes the v0.1.0 release, the download
links below will not resolve yet** — building from source (further down)
works today on every platform. The Linux x86_64 package and the Unix
installer are tested; Windows and macOS packages are built and
smoke-tested by CI once the workflow is active.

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

## Build from source (works today, every platform)

Prerequisites:

| System | Needed |
|---|---|
| All | Rust stable via [rustup](https://rustup.rs), Git |
| Linux | a C compiler; `clang` for the native target |
| macOS | Xcode Command Line Tools (`xcode-select --install`, provides clang) |
| Windows | Visual Studio Build Tools (MSVC) for Rust; LLVM/clang for the native target |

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
| Extra software | none | `clang` on PATH (links the executable) |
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
2. `.github/workflows/release.yml` — on a `v*` tag, builds all five
   platform assets, smoke-tests each, and attaches them plus
   `SHA256SUMS` to the GitHub Release

Then publish the release (tag `v0.1.0`); the workflow fills in the
downloadable assets automatically, and the one-line installers start
working against them.
