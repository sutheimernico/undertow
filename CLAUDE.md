# Undertow

Incremental SQL engine in Rust, natively and as WASM in the browser. `PROJECT.md` wins over this file.

## Rules
- The core crate has no dependencies. The browser calls a raw C ABI (`crates/undertow-wasm`).
- Operators read old state plus delta, keep their changes pending and commit only after the whole graph succeeded.
- Every engine change passes a differential campaign. Skipped, unanswered and contested cases are not passes.
- Numbers in README, UI or reports come from a file in `results/` and name the command.
- UI copy German, everything else English. Names: Wake, Soundings, Swell, Plumb Line (see `PROJECT.md`).
- Undertow must not copy code from Feldera or other DBSP implementations.

## Commands
- `scripts/setup-oracle.sh` once, `scripts/gate.sh` before every commit to a shared branch
- `scripts/start.sh` builds everything and serves http://127.0.0.1:5310
- `scripts/campaign.sh FIRST LAST`, `scripts/mutation-check.sh`, `scripts/bench.sh`

## Personas (`.claude/agents/`)
referee (correctness), pacer (performance), cartographer (workbench), skeptic (independent review).
