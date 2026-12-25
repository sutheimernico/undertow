#!/usr/bin/env bash
# Release benchmark: scripts/bench.sh LINES [more flags]. Writes results/bench-LINES.json.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
cargo build -q --release -p bench
target/release/bench --lines "$1" --out "results/bench-$1.json" "${@:2}"
