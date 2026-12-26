#!/bin/sh
# Build release binaries and package them as dist/nexa-v<version>-<target>.tar.gz
# Usage: scripts/package.sh [target-triple]   (default: host)
# For aarch64-linux-android (Termux) the caller must provide the NDK
# linker via CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER (see release.yml);
# the packaging itself is target-generic.
set -eu
cd "$(dirname "$0")/.."

version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
host="$(rustc -vV | sed -n 's/^host: //p')"
target="${1:-$host}"

if [ "$target" = "$host" ]; then
  cargo build --release -p nexa-cli
  bindir="target/release"
else
  rustup target add "$target" >/dev/null 2>&1 || true
  cargo build --release -p nexa-cli --target "$target"
  bindir="target/$target/release"
fi

asset="nexa-v$version-$target.tar.gz"
stage="dist/stage-$target"
rm -rf "$stage"
mkdir -p "$stage/examples" dist
cp "$bindir/nexac" "$bindir/nexa" "$stage/"
cp README.md LICENSE "$stage/"
cp examples/hello.nx "$stage/examples/"
tar -czf "dist/$asset" -C "$stage" .
rm -rf "$stage"

# Regenerate checksums for every asset currently in dist/.
cd dist
if command -v sha256sum >/dev/null 2>&1; then
  sha256sum nexa-v*.tar.gz nexa-v*.zip 2>/dev/null > SHA256SUMS || sha256sum nexa-v*.tar.gz > SHA256SUMS
else
  shasum -a 256 nexa-v*.tar.gz > SHA256SUMS
fi
echo "packaged dist/$asset"
cat SHA256SUMS
