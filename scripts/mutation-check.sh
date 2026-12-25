#!/usr/bin/env bash
# Proves that the differential campaign has teeth: plants one bug at a time in a copy of the engine and expects the
# campaign to catch it. Result goes to results/mutation-check.txt.
# Usage: scripts/mutation-check.sh [FIRST LAST] runs a part of the list and appends to the result.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
root=$PWD
work=$root/target/mutants
mkdir -p "$work/crates" results
cp Cargo.toml Cargo.lock "$work/"
cp -r crates/. "$work/crates/"
# Mutate from a snapshot, so that editing the sources during a run does no harm.
mkdir -p "$work/pristine" && cp crates/undertow/src/*.rs "$work/pristine/"
export ORACLE_PYTHON=$root/.tools/duck/bin/python CARGO_TARGET_DIR=$root/target/mutants-build
cases=${CASES:-3000}
jobs=${JOBS:-4}
missed=0
first=${1:-1}
last=${2:-99}
number=0
[ "$first" = 1 ] && : > results/mutation-check.txt
mutate() { # name, file, original text, replacement
  number=$((number + 1))
  if [ "$number" -lt "$first" ] || [ "$number" -gt "$last" ]; then return; fi
  python3 - "$work/crates/undertow/src/$2" "$work/pristine/$2" "$3" "$4" <<'P'
import sys
target, source, old, new = sys.argv[1:]
text = open(source).read()
assert text.count(old) >= 1, f"mutation no longer applies: {old}"
open(target, "w").write(text.replace(old, new, 1))
P
  (cd "$work" && cargo build -q -j "$jobs" -p difftest)
  # 1 = wrong result, 3 = the engine ran over its limits: both are caught. 2 = DuckDB gave up, which says nothing about
  # the planted bug, so it counts as neither.
  code=0
  out=$("$CARGO_TARGET_DIR/debug/difftest" --cases "$cases" --jobs "$jobs" --stop-after 1 --no-save 2>&1) || code=$?
  case $code in
    1) verdict="caught $(grep -o 'after [0-9]* cases' <<<"$out" | tail -1)" ;;
    3) verdict="caught by limit: $(grep -o 'needs over.*' <<<"$out" | tail -1)" ;;
    0) verdict="MISSED"; missed=1 ;;
    2) verdict="INCONCLUSIVE, DuckDB gave no clear answer"; missed=1 ;;
    *) verdict="BROKEN RUN, exit code $code"; missed=1 ;;
  esac
  printf '%-44s %s\n' "$1" "$verdict" | tee -a results/mutation-check.txt
  cp "$work/pristine/$2" "$work/crates/undertow/src/$2"
}
mutate "join forgets delta x delta"               flow.rs 'for other in [&b.state, &b.delta]' 'for other in [&b.state]'
mutate "outer join never unpads"                  flow.rs 'let sign = if shown(new) { 1 } else { -1 };' 'let sign = if shown(new) { 1 } else { 0 };'
mutate "residual match count ignores deletions"   flow.rs 'pending.push((index, id, if new_w == 0 { 0 } else { new_matches }));' 'pending.push((index, id, if new_w == 0 { 0 } else { new_matches.max(old_matches) }));'
mutate "NULL join keys match each other"          flow.rs 'let has_null = self.key.iter().any(|i| row.is_null(*i));' 'let has_null = false;'
mutate "MIN/MAX ignore deletions"                 flow.rs 'delta.iter().for_each(|(k, w)| state.add(k, w));' 'delta.iter().for_each(|(k, w)| state.add(k, w.max(0)));'
mutate "COUNT(DISTINCT) counts every copy"        flow.rs 'let sign = i64::from(old + w > 0) - i64::from(old > 0);' 'let sign = w;'
mutate "SUM over only NULLs is 0"                 flow.rs '_ if count == 0 => Datum::Null,' '_ if count < 0 => Datum::Null,'
mutate "EXCEPT ALL behaves like EXCEPT"           flow.rs '(a - b).max(0)' 'i64::from(a > 0 && b == 0)'
mutate "top-k window off by one"                  flow.rs 'let to = self.limit.map_or(i128::MAX, |l| from + i128::from(l));' 'let to = self.limit.map_or(i128::MAX, |l| from + i128::from(l) + i128::from(l > 3));'
mutate "RANK counts like DENSE_RANK"              flow.rs 'rank = i + 1;' 'rank += 1;'
mutate "LEFT JOIN condition pushed as filter"     optimise.rs 'let left_ok = matches!(kind, JoinKind::Inner' 'let left_ok = matches!(kind, JoinKind::Left | JoinKind::Inner'
mutate "filter pushed below global aggregate"     optimise.rs '!c.is_empty() && c.iter().all(|i| *i < groups.len())' 'c.iter().all(|i| *i < groups.len())'
mutate "NULLS FIRST ignored"                      codec.rs 'if nulls_first { SORT_NULLS_FIRST }' 'if nulls_first && desc { SORT_NULLS_FIRST }'
exit $missed
