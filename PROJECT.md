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
Scaffold. See `docs/superpowers/plans/`.

## 4 Decisions
| Date | Decision | Why |
|---|---|---|
| 2026-12-25 | Dialect follows DuckDB where the standard leaves room (NULLS LAST, `/` is DOUBLE, x/0 is NULL) | Lets the referee check semantics directly |
| 2026-12-25 | Zero-dependency core, raw C ABI instead of wasm-bindgen | Small binary, nothing hidden |

## 5 Needs Nico
- Public release (remote, visibility). Nothing is pushed.
