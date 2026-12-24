#!/usr/bin/env bash
# Installs the DuckDB referee into .tools/ (test-only, not part of the engine).
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p .tools
uv venv -q --allow-existing --python 3.12 .tools/duck
uv pip install -q --python .tools/duck/bin/python duckdb==2.0.1
