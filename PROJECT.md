# undertow: project source of truth

An incremental SQL engine in Rust, native and in the browser as WebAssembly. A change to one row flows through joins
and aggregates as a delta; the query is never rerun. Built as a portfolio piece: the engine core is hand-written, the
theory is DBSP (Budiu et al., VLDB 2023, arXiv 2203.16684). Feldera is the production system of that paper and prior
art for the idea; no code is taken from it.

## 1 Vision and non-negotiables
- The result after every transaction equals a full recomputation. DuckDB is the referee, in tests only.
- Every headline number has a command and a result file in `results/`. Cases where incremental loses are reported.
- Demo data is synthetic and labelled as such in the UI.
- The engine crate has zero runtime dependencies.

## 2 Acceptance criteria
- SQL: SELECT, WHERE, inner and outer joins, GROUP BY with SUM/COUNT/AVG/MIN/MAX, HAVING, DISTINCT, UNION/EXCEPT,
  subqueries in FROM, CTEs, ORDER BY + LIMIT, views on views, window functions. Correct NULL semantics.
- INSERT/UPDATE/DELETE and transactions as delta batches; a failed transaction leaves no trace.
- Differential campaign against DuckDB, with shrinking and kept regressions.
- Benchmarks up to 10 M rows native, realistic size in the browser.
- Workbench: live dataflow graph, operator inspection, cell editing, scenarios, positioned SQL errors.

## 3 Status
Paused 2026-12-25 about 01:06 on Nico's order; resumes after 03:00. WIP commit, gate not run on it.

Works: engine core, difftest (small campaigns only), bench harness (dev build only), WASM bindings, workbench UI in the
browser (all six scenarios seen in screenshots at 1440 px, three of them; first screen at 820 and 390 px).
Written but never run: the new limits in the difftest (`oracle.py`, exit codes 2 and 3), `search_ms`, the paged arena
is only an idea so far.

Next steps, in this order:
1. Find why one DuckDB oracle grew to 9.6 GB (mutant "EXCEPT ALL behaves like EXCEPT", seed 1, 2 jobs). Known: the
   oracle never sees engine output; random cases stay near 95 MB; the first failure (case 17) shrinks without growth.
   Suspect: shrinking a later failure. The guarded oracle ends itself at 1.2 GB and names the case.
2. Teach `scripts/mutation-check.sh` the exit codes: 1 and 3 = caught, 2 = DuckDB limit, inconclusive. Never a pass.
   Mutation check and large campaigns only after 03:00 through `heavy.sh`.
3. `web/e2e/workbench.spec.ts` (effects, overlaps at three widths), then screenshots of the vertical chart.
4. Store: pages instead of growing `Vec`s and incremental rehash (a 19 ms spike on the first update after loading is
   suspected to be the copy; not measured yet).
5. Release benchmarks up to 10 M rows, large campaign, reviews, README, final gate.

## 4 Decisions
| Date | Decision | Why |
|---|---|---|
| 2026-12-25 | Dialect follows DuckDB where the standard leaves room (NULLS LAST, `/` is DOUBLE, x/0 is NULL) | Lets the referee check semantics directly |
| 2026-12-25 | Zero-dependency core, raw C ABI instead of wasm-bindgen | Small binary, nothing hidden |

## 5 Needs Nico
- Public release (remote, visibility). Nothing is pushed.

## Signature names

English names for the signature features (Nico's decision). First use in the UI always carries a German line; buttons,
explanations and errors stay plain German, SQL terms stay as they are.

| Name | What it is | German line in the UI |
|---|---|---|
| Wake | The path of one change through the dataflow | Der Weg der letzten Änderung |
| Soundings | Rows touched against rows a recomputation reads | Angefasste Zeilen im Vergleich |
| Swell | The stream of business events | Änderungen im Dauerlauf |
| Plumb Line | Differential testing against DuckDB (docs only) | |
