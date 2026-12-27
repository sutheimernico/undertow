# Undertow

**SQL views that calculate only what changed.** Change one row and Undertow follows that row through joins,
sums and rankings instead of running the query again. The same Rust engine runs natively and, as WebAssembly,
in the browser workbench.

**[Try it in the browser](https://sutheimernico.github.io/undertow/)** (German interface, generated data, nothing to install)

![The workbench: the best customer cancels every order, and the change travels to the top ten](docs/images/workbench.png)

More pictures: [an operator opened](docs/images/inspector.png), [the case undertow loses](docs/images/loses.png),
[changes at full speed](docs/images/running.png), [an SQL error with its repair](docs/images/sql-error.png),
[on a phone](docs/images/phone.png).

> Status: portfolio project, version 0.1. Single process, in memory, no persistence. All demo data is generated.

## Quickstart

```bash
scripts/start.sh          # needs Rust, Node and pnpm; serves http://127.0.0.1:5310
```

As a library:

```rust
let mut db = undertow::Engine::new();
db.execute("CREATE TABLE sales (id INT PRIMARY KEY, region TEXT, amount DECIMAL(12,2));
            CREATE VIEW totals AS SELECT region, SUM(amount) AS total FROM sales GROUP BY region;
            INSERT INTO sales VALUES (1, 'North', 10.50), (2, 'South', 4.00);
            DELETE FROM sales WHERE id = 1")?;
assert_eq!(db.query("SELECT * FROM totals")?.len(), 1);
```

## The workbench

| Name | What it shows |
|---|---|
| **Wake** | The path of one change through the dataflow, with the rows each operator touched. The depth contours are data: the more rows an operator keeps, the deeper its basin. |
| **Soundings** | Rows touched by the change against rows a recomputation would read, drawn to scale. It also says when incremental loses. |
| **Swell** | A stream of orders, returns and price changes at three speeds. |

Edit any cell and watch what follows. Click an operator for its last delta and what it remembers. SQL errors are
underlined, explained and, where possible, repaired with one click.

## How it works

```
SQL ─ lexer ─ parser ─ binder/types ─ logical plan ─ optimiser ─ lowering ─▶ dataflow
                                                                              │
INSERT/UPDATE/DELETE ─▶ transaction ─▶ Z-set delta ─▶ operators ─▶ view delta ┘─▶ views on views
```

- **Z-sets.** A change is a set of rows with signed weights; an update is −1 old, +1 new. Bilinear operators follow
  `Δ(A⋈B) = ΔA⋈B + A⋈ΔB + ΔA⋈ΔB`.
- **Correct under deletion.** Outer joins keep match counts and take the padded row back when a partner arrives. MIN/MAX
  keep ordered multisets, SUM and AVG add exact 192-bit integers, so retractions never drift.
- **Atomic.** Operators keep their changes pending and commit only after the whole graph succeeded.
- **Compact state.** One byte format serves equality, hashing and ordering. Rows live in pages that never move and hash
  tables grow in small steps, so growth does not stall an update.

The theory is DBSP: Budiu, Chajed, McSherry, Ryzhyk, Tannen, *DBSP: Automatic Incremental View Maintenance for Rich
Query Languages*, VLDB 2023 ([arXiv 2203.16684](https://arxiv.org/abs/2203.16684)). **Prior art:**
[Feldera](https://www.feldera.com) is the production system by its authors, and Materialize and RisingWave solve the
same problem on servers. Undertow is an independent, small implementation; no code was taken from any of them.

**SQL covered:** SELECT with expressions and three-valued logic, all joins, GROUP BY with SUM, COUNT, AVG, MIN, MAX,
DISTINCT and FILTER, HAVING, DISTINCT, UNION/EXCEPT/INTERSECT (ALL), subqueries, EXISTS and IN, CTEs, ORDER BY with
LIMIT, window functions with QUALIFY, views on views, transactions.

## Plumb Line: is it right?

`crates/difftest` invents tables, rows, views, a query and a series of changes, and compares the result after every step
with DuckDB, which calculates the same query from scratch. Each state is evaluated three ways: incrementally with the
optimised plan, incrementally with the plain plan, and from scratch. Some cases add rollbacks, split transactions and
moving keys. A failure is shrunk and written to `crates/difftest/regressions`, which every run
replays first; none is open, so the folder does not exist. The bugs an independent code review found have tests of their
own in `crates/undertow/tests/engine.rs`.

**18,500 random cases on the current engine, 91,887 compared states, 0 failures.** 68 % of the states had a non-empty result, so the
comparison is not mostly nothing against nothing. 0 cases were skipped, 0 went unanswered and in 0 DuckDB contradicted
itself. Another 8,000 cases passed on an earlier version. Every run is a line in `results/campaign.txt`;
`scripts/campaign-total.py 3a6a9c4 f80bc34 7a9c21b` adds up the current ones.

`scripts/mutation-check.sh` plants 13 bugs in the engine, one at a time, such as an outer join that never takes back
its padded row. The campaign has to notice each of them: all 13 were caught, after 8 to 845 cases
(`results/mutation-check.txt`).

The campaign also found a wrong answer in DuckDB 2.0.1: `MAX` over a join returns 167 with its optimiser and 171 without
it. `docs/findings/duckdb_max_over_join.py` reproduces it.

## How fast is it?

Measured on synthetic, TPC-H-style data: 1,000,000 order lines, 2,000 single-row changes per view. The machine was
limited to **2 cores with turbo off**, so absolute times are on the high side. Every view was checked against DuckDB
before the changes and against a fresh evaluation after them.

| View | one change p50 | p99 | recompute undertow | recompute DuckDB, 1 thread | build | state | rows touched | changes/s, 1000 per transaction |
|---|--:|--:|--:|--:|--:|--:|--:|--:|
| one table, few groups | 11 µs | 29 µs | 505 ms | 32.0 ms | 0.5 s | 0 MB | 9 | 112,943 |
| 4-way join, 25 groups | 33 µs | 118 µs | 2,850 ms | 67.6 ms | 3.0 s | 195 MB | 31 | 47,536 |
| 3-way join, group per order, top 10 | 30 µs | 205 µs | 675 ms | 21.7 ms | 0.7 s | 63 MB | 5 | 53,060 |
| MIN and MAX under deletions | 21 µs | 64 µs | 1,693 ms | 13.2 ms | 1.6 s | 47 MB | 8 | 99,744 |
| LEFT JOIN, unmatched rows | 11 µs | 34 µs | 283 ms | 43.8 ms | 0.4 s | 16 MB | 18 | 58,940 |
| window over 1500 days | 15 µs | 1.0 ms | 45.1 ms | 9.0 ms | 0.0 s | 0 MB | 1,521 | 102,031 |

A change is one SQL statement, including parsing and finding the row by key. The four kinds (new line, new price,
deleted line, moved order) take turns; not every kind reaches every view. The four-way join is reached by all of them:
33 µs for the typical change, where DuckDB needs 68 ms to answer the query again.

**Where incremental loses.** Undertow is a slow engine for whole queries, up to 130 times slower than DuckDB in the
table above, and it pays for speed with memory. When a change touches a large part of the data, recalculating wins:

| Large change | incremental | recompute undertow | recompute DuckDB, 1 thread |
|---|--:|--:|--:|
| raise every price by 1 % | 4,986 ms | 462 ms | 32.0 ms |
| rename one nation (4 % of all lines move) | 44.8 ms | 2,934 ms | 67.6 ms |
| earliest day changes: every running total moves | 552 µs | 40.7 ms | 9.0 ms |
| delete half of all lines | 2,512 ms | 1,639 ms | 67.6 ms |

DuckDB ran with one thread here; the times with more threads are in the result files.

**In the browser**, the same engine as WebAssembly with 1,000,000 order lines, 2,000 changes per view, limited to
**1 core with turbo off** (Chromium 159.0.8154.6):

| View | one change p50 | p99 | recompute undertow | every price changes | memory, tables included |
|---|--:|--:|--:|--:|--:|
| revenue per region, 3-way join | 0.1 ms | 1.1 ms | 2,729 ms | 7,664 ms | 270 MB |
| top 10 customers | 0.1 ms | 0.6 ms | 2,930 ms | 9,320 ms | 273 MB |
| customers without orders, LEFT JOIN | under 0.1 ms | 0.3 ms | 502 ms | 3,286 ms | 174 MB |
| MIN, MAX and AVG | 0.1 ms | 0.3 ms | 633 ms | 3,816 ms | 148 MB |
| running total per month | 0.1 ms | 0.3 ms | 1,755 ms | 6,550 ms | 231 MB |

The browser clock only resolves 0.1 ms, so the medians are an upper bound rather than a precise value. These times
include finding the rows and writing the reply, but not drawing. Command: `node e2e/bench.ts` in `web`, result:
`results/browser-1000000.json`.

The animation was measured on a real GPU as well (Intel Iris Xe, turbo off, CPU at 80 %, "Top 10 Kunden" while changes
ran): 16.7 ms per frame at the median and 33 ms at p95, over 238 frames. This was a manual measurement without a script.

10 million rows are not measured yet.

```bash
scripts/bench.sh 1000000                          # writes results/bench-1000000.json
scripts/bench-table.py results/bench-1000000.json # prints the tables above
```

## Limits

- `SUM` and `AVG` over DOUBLE are refused, because floating-point retractions drift. Use DECIMAL.
- `NOT IN (SELECT …)` and recursive CTEs are not supported.
- A window without PARTITION BY recalculates its whole list for every change.
- `ROWS k PRECEDING` costs O(n·k) for every partition that changes.
- UPDATE and DELETE find their rows by primary key; any other condition scans the table. The workbench names that search
  time separately, and its row counts leave it out.
- INT and DECIMAL expressions are calculated with 128 bits, and only an overflow of those stops the statement. For the
  largest BIGINT, DuckDB refuses `x + 1`, Undertow returns the exact result. Whether a row reaches an expression can depend
  on the plan.
  Unlike DuckDB, views that nobody reads are kept up to date too, so they can also refuse a change.
- Rows are limited to 1 MB.
- Known crashes, to be fixed in the next version: casting a DECIMAL near the 128-bit limit, a join whose result does not fit
  into memory, and a join with many conditions on texts of about 1 MB. In the browser the tab has to be reloaded.
- Division by zero is NULL, as in DuckDB.
- One thread, one process, everything in memory.

## Repository

`crates/undertow` engine without dependencies · `crates/undertow-wasm` browser interface · `crates/difftest` campaign
against DuckDB · `crates/bench` benchmarks · `web` workbench · `results` everything measured · `scripts/gate.sh` all checks

MIT licence. The fonts in the workbench are under the SIL Open Font License (`web/public/font-licenses.txt`).
