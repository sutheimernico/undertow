#!/usr/bin/env bash
# Runs the differential campaign for several seeds, one piece of a few minutes each, and appends every summary to
# results/campaign.txt. Usage: scripts/campaign.sh FIRST_SEED LAST_SEED [CASES_PER_SEED] [JOBS]
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
cargo build -q -p difftest
mkdir -p results
commit=$(git rev-parse --short HEAD)
git diff --quiet HEAD -- crates || commit="$commit+changes"
for seed in $(seq "$1" "$2"); do
  code=0
  target/debug/difftest --seed "$seed" --cases "${3:-4000}" --jobs "${4:-8}" > "target/campaign-$seed.log" || code=$?
  echo "$commit exit $code: $(tail -1 "target/campaign-$seed.log")" | tee -a results/campaign.txt
done
