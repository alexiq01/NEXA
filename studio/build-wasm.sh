#!/usr/bin/env bash
# Build the NEXA Studio WASM execution engine.
#
# Compiles the `nexa-wasm` crate (driver + bytecode + VM) for
# wasm32-unknown-unknown and copies the artifact to
# studio/wasm/nexa.wasm, next to the nexa.js glue.
#
# Size optimisation lives here rather than in wasm/Cargo.toml because
# Cargo only honours [profile.*] in the workspace root manifest, and
# these settings (opt-level "z", fat LTO, one codegen unit, stripped,
# panic = "abort") are specific to the browser build — they must not
# slow down or change native builds. panic = "abort" is also the
# only stable panic strategy on wasm32-unknown-unknown; nexa.js
# recovers the panic message and re-instantiates after a trap.
set -euo pipefail

cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"

if ! rustup target list --installed | grep -qx 'wasm32-unknown-unknown'; then
    echo "Installing wasm32-unknown-unknown target..."
    rustup target add wasm32-unknown-unknown
fi

cargo build -p nexa-wasm --target wasm32-unknown-unknown --release \
    --config 'profile.release.opt-level="z"' \
    --config 'profile.release.lto="fat"' \
    --config 'profile.release.codegen-units=1' \
    --config 'profile.release.strip=true' \
    --config 'profile.release.panic="abort"'

mkdir -p studio/wasm
cp target/wasm32-unknown-unknown/release/nexa_wasm.wasm studio/wasm/nexa.wasm

size=$(wc -c < studio/wasm/nexa.wasm | tr -d ' ')
echo "studio/wasm/nexa.wasm: ${size} bytes"
if command -v gzip >/dev/null 2>&1; then
    gz=$(gzip -9 -c studio/wasm/nexa.wasm | wc -c | tr -d ' ')
    echo "  gzipped: ${gz} bytes"
fi
