#!/usr/bin/env bash
# One command from a fresh clone to the workbench at http://127.0.0.1:5310
set -euo pipefail
cd "$(dirname "$0")/.."
scripts/build-wasm.sh
cd web
pnpm install --frozen-lockfile
pnpm build
echo "Undertow: http://127.0.0.1:5310"
exec pnpm preview
