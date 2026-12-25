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
2026-12-25, branch `feat/v1`, nothing pushed. Version 0.1 is complete except for the open points.

Works: the SQL engine (native and WASM), the difftest against DuckDB, the workbench with six scenarios, benchmarks and
campaign scripts. Results with the commands that produce them are in the README and in `results/`.

Reviews: an independent code review (15 findings: 13 fixed, the other 2 are limits in the README) and three design reviews
(3.4, 3.9, then 3.8 and 3.9 in the two passes of the third; target 4.0 not reached). The six small findings of the last
pass are fixed but were not marked again.

Open, in this order:
1. Benchmark with 10 million rows (`scripts/bench.sh 10000000`), needs about 6 GB of free memory. No claim until then.
2. A longer differential campaign (`scripts/campaign.sh 301 310 9000 4`).
3. Left over from the design reviews: contour lines run behind some captions, invented names end in numbers that look
   like ids of other rows, the type scale is flat (heading 21 px, text 13 to 16 px), the last SQL line is cut at
   1280 x 800, step dots on the chart are only 28 px wide on phones.

## 4 Decisions
| Date | Decision | Why |
|---|---|---|
| 2026-12-25 | Dialect follows DuckDB where the standard leaves room (NULLS LAST, `/` is DOUBLE, x/0 is NULL) | Lets the referee check semantics directly |
| 2026-12-25 | Zero-dependency core, raw C ABI instead of wasm-bindgen | Small binary, nothing hidden |
| 2026-12-25 | SUM and AVG over DOUBLE are refused | Retracting a float does not restore the old sum; exact integers do |
| 2026-12-25 | Sums use 192 bits, output is checked against 38 digits | Whether a statement succeeds must not depend on row order |
| 2026-12-25 | Storage pages that never move, hash tables that grow in steps | Growing must not stall a single update |
| 2026-12-25 | The campaign asks DuckDB again without its optimiser before it reports a failure | DuckDB 2.0.1 has a wrong-result bug, see `docs/findings/`; such cases count as contested, not as passes |
| 2026-12-25 | A query that exceeds a DuckDB limit is unanswered, also for planted bugs | The referee never sees engine output, so its limits say nothing about the engine |
| 2026-12-25 | d3-contour for the depth lines, everything else on the chart by hand | Marching squares is solved; the layout is the interesting part |

## 5 Needs Nico
- Public release (remote, visibility). Nothing is pushed.
- Report the DuckDB bug upstream? `docs/findings/duckdb_max_over_join.py` reproduces it in a few lines.
- Entry in `~/private/AUTOPILOT.md` (this run was not allowed to edit it).

## Signature names

English names for the signature features (Nico's decision). First use in the UI always carries a German line; buttons,
explanations and errors stay plain German, SQL terms stay as they are.

| Name | What it is | German line in the UI |
|---|---|---|
| Wake | The path of one change through the dataflow | Der Weg der letzten Änderung |
| Soundings | Rows touched against rows a recomputation reads | Angefasste Zeilen im Vergleich |
| Swell | The stream of business events | Änderungen im Dauerlauf |
| Plumb Line | Differential testing against DuckDB (docs only) | |
