#!/usr/bin/env bash
# Everything that must be green: format, lints, types, unit tests, limits, a differential smoke campaign, end-to-end.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
cargo fmt --check
cargo clippy -q --workspace --all-targets -- -D warnings
cargo test -q --workspace
cargo build -q -p difftest
python3 crates/difftest/test_limits.py
target/debug/difftest --cases "${CASES:-1000}" --seed "${SEED:-1}" --jobs 4 --no-save | tail -1
scripts/build-wasm.sh
cd web
pnpm lint
pnpm typecheck
pnpm test
pnpm build
# SKIP_E2E=1 leaves out the browser tests, for machines where they have to run separately.
if [ "${SKIP_E2E:-0}" = 1 ]; then
  echo "gate green on $(git rev-parse --short HEAD), WITHOUT the end-to-end tests"
else
  pnpm e2e
  echo "gate green on $(git rev-parse --short HEAD)"
fi
