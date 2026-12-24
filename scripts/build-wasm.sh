#!/usr/bin/env bash
# Builds the engine for the browser into web/public/undertow.wasm.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
cargo build -q --release --target wasm32-unknown-unknown -p undertow-wasm -j "${JOBS:-4}"
mkdir -p web/public
cp target/wasm32-unknown-unknown/release/undertow_wasm.wasm web/public/undertow.wasm
ls -l web/public/undertow.wasm | awk '{printf "undertow.wasm: %.0f KB\n", $5 / 1024}'
