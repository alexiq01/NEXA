#!/bin/sh
# NEXA installer for Linux, macOS, and Android (Termux).
#
#   curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
#
# Environment overrides:
#   NEXA_VERSION      release to install, e.g. v0.2.0 (default: latest)
#   NEXA_INSTALL_DIR  where nexac/nexa go (default: ~/.local/bin,
#                     or $PREFIX/bin inside Termux)
#   NEXA_DOWNLOAD_BASE  base URL or file:// dir containing the assets
#                       (used by tests and mirrors)
#   NEXA_OS/NEXA_ARCH   override platform detection (used by tests)
set -eu

REPO="alexiq01/NEXA"

os="${NEXA_OS:-$(uname -s)}"
arch="${NEXA_ARCH:-$(uname -m)}"
uname_o="$(uname -o 2>/dev/null || true)"

# Termux on Android: the prebuilt Linux-gnu binaries cannot run there
# (glibc vs Android's bionic), so select the Android (bionic) asset.
is_termux=0
case "${PREFIX:-}" in *com.termux*) is_termux=1 ;; esac
if [ "$os" = "Android" ] || [ "$uname_o" = "Android" ]; then
  is_termux=1
fi

if [ "$is_termux" = 1 ]; then
  case "$arch" in
    aarch64|arm64) target="aarch64-linux-android" ;;
    *)
      echo "error: unsupported Android architecture $arch (only aarch64 prebuilt)" >&2
      echo "Build from source in Termux instead: https://github.com/$REPO/blob/main/docs/install.md#android-termux" >&2
      exit 1
      ;;
  esac
  # $PREFIX/bin is already on PATH in Termux.
  INSTALL_DIR="${NEXA_INSTALL_DIR:-${PREFIX:-$HOME/.local}/bin}"
else
  INSTALL_DIR="${NEXA_INSTALL_DIR:-$HOME/.local/bin}"
  case "$os/$arch" in
    Linux/x86_64)            target="x86_64-unknown-linux-gnu" ;;
    Linux/aarch64|Linux/arm64) target="aarch64-unknown-linux-gnu" ;;
    Darwin/x86_64)           target="x86_64-apple-darwin" ;;
    Darwin/arm64)            target="aarch64-apple-darwin" ;;
    *)
      echo "error: unsupported platform $os/$arch" >&2
      echo "Build from source instead: https://github.com/$REPO/blob/main/docs/install.md" >&2
      exit 1
      ;;
  esac
fi

version="${NEXA_VERSION:-}"
if [ -z "$version" ] && [ -z "${NEXA_DOWNLOAD_BASE:-}" ]; then
  version="$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" \
    | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
  if [ -z "$version" ]; then
    echo "error: could not determine the latest release; set NEXA_VERSION=v0.2.0" >&2
    exit 1
  fi
fi
version="${version:-v0.2.0}"
case "$version" in v*) ;; *) version="v$version" ;; esac

asset="nexa-$version-$target.tar.gz"
base="${NEXA_DOWNLOAD_BASE:-https://github.com/$REPO/releases/download/$version}"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT INT TERM

echo "Downloading $asset ..."
curl -fsSL "$base/$asset" -o "$tmp/$asset"

# Verify checksum when a SHA256SUMS file is published alongside the asset.
if curl -fsSL "$base/SHA256SUMS" -o "$tmp/SHA256SUMS" 2>/dev/null; then
  expected="$(awk -v a="$asset" '$2 == a || $2 == "*" a {print $1}' "$tmp/SHA256SUMS" | head -n 1)"
  if [ -n "$expected" ]; then
    if command -v sha256sum >/dev/null 2>&1; then
      actual="$(sha256sum "$tmp/$asset" | awk '{print $1}')"
    else
      actual="$(shasum -a 256 "$tmp/$asset" | awk '{print $1}')"
    fi
    if [ "$actual" != "$expected" ]; then
      echo "error: checksum mismatch for $asset" >&2
      echo "  expected $expected" >&2
      echo "  actual   $actual" >&2
      exit 1
    fi
    echo "Checksum verified."
  else
    echo "warning: $asset not listed in SHA256SUMS; skipping verification" >&2
  fi
else
  echo "warning: no SHA256SUMS found; skipping checksum verification" >&2
fi

mkdir -p "$tmp/extract" "$INSTALL_DIR"
tar -xzf "$tmp/$asset" -C "$tmp/extract"
for bin in nexac nexa; do
  found="$(find "$tmp/extract" -name "$bin" -type f | head -n 1)"
  if [ -z "$found" ]; then
    echo "error: $bin not found in $asset" >&2
    exit 1
  fi
  cp "$found" "$INSTALL_DIR/$bin"
  chmod +x "$INSTALL_DIR/$bin"
done

echo "Installed NEXA $version to $INSTALL_DIR"
case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *)
    echo ""
    echo "Add it to your PATH:"
    echo "  export PATH=\"$INSTALL_DIR:\$PATH\""
    echo "(append that line to ~/.bashrc or ~/.zshrc to keep it)"
    ;;
esac
echo ""
echo "Verify:  nexac version"
echo "Try:     nexac init hello && cd hello && nexac run"
