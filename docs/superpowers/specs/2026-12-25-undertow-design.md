# undertow: design

## Goal
Keep SQL views up to date by computing only the change, natively and in the browser, and prove it against DuckDB.

## Pipeline
SQL text → lexer/parser (`sql/`) → binder (`binder.rs`) → logical plan (`plan.rs`) → optimiser (`optimise.rs`) →
dataflow (`lower.rs`, `flow.rs`) → materialised output. The engine (`engine.rs`) owns tables and transactions.

## Decisions
1. **Z-sets.** Every delta is a list of rows with integer weights (DBSP, arXiv 2203.16684).
2. **One byte format.** Rows are memcomparable strings (`codec.rs`): equality, hashing and ordering work on bytes.
3. **Old state + delta, commit last.** Operators never read base tables during a tick and keep changes pending. An
   error in any view aborts all of them and undoes the table changes.
4. **Join**: `Δ(A⋈B) = ΔA⋈B + A⋈ΔB + ΔA⋈ΔB` over explicit, shareable index nodes. Outer, semi and anti joins compare
   "has a match" before and after, once per key (pure equality) or per row (with an extra ON condition).
5. **Exact sums only.** i128 totals; AVG is computed at output as `sum / scale / count`. SUM over DOUBLE is refused
   with a hint, because removing a float again does not restore the previous sum.
6. **MIN/MAX, top-k, windows** use an ordered multiset and read old state merged with the delta.
7. **Ties** in LIMIT and ROW_NUMBER are broken by the whole row, so results never depend on arrival order.
8. **First load**: 64 K chunks, small relations first; blocking operators absorb and emit once at the end.
9. **Predicates that can fail** (text to number) are never moved, so an optimised plan cannot raise a new error.

## Semantics that differ from DuckDB
- Division by zero is NULL. SUM/AVG over DOUBLE and `NOT IN (SELECT …)` are refused.

## Proof
`crates/difftest`: random schema, data, query and change script from one choice sequence; after every transaction the
view, an unoptimised copy, a fresh evaluation and DuckDB must agree. Failures shrink by editing the choice sequence.

## UI
Browser workbench, engine in a worker. Hero is the dataflow graph with the travelling delta. German copy, sea-chart
colours (paper, ink blue, depth contours, one signal orange for the delta).
