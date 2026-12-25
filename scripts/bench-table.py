#!/usr/bin/env python3
"""Prints the README tables from a result file: scripts/bench-table.py results/bench-1000000.json"""

import json
import sys

r = json.load(open(sys.argv[1]))


def time(ms):
    if ms is None:
        return "–"
    if ms < 1:
        return f"{ms * 1000:,.0f} µs"
    return f"{ms:,.1f} ms" if ms < 100 else f"{ms:,.0f} ms"


print(f"{r['lineitem_rows']:,} order lines, commit {r['commit']}, CPU limit: {r['cpu_limit']},")
print(f"load average at start {r['load_average_at_start'].split()[0]}, DuckDB {r['duckdb_version']}")
print(f"tables: {r['table_load_ms'] / 1000:,.1f} s to load, {r['tables_mb']:,.0f} MB\n")
print("| View | one change p50 | p99 | recompute undertow | recompute DuckDB, 1 thread | build | state | rows touched | changes/s, 1000 per transaction |")
print("|---|--:|--:|--:|--:|--:|--:|--:|--:|")
for v in r["views"]:
    assert v["matches_duckdb"] is True, f"{v['name']} was not verified"
    one = v["single_change"]
    batch = next(b for b in v["batches"] if b["changes"] == 1000)
    cells = [
        f"{v['what']}",
        time(one["p50_us"] / 1000),
        time(one["p99_us"] / 1000),
        time(v["recompute_undertow_ms"]),
        time(v["recompute_duckdb_1_thread_ms"]),
        f"{v['build_ms'] / 1000:,.1f} s",
        f"{v['state_mb']:,.0f} MB",
        f"{v['rows_touched_per_change']:,.0f}",
        f"{batch['changes_per_s']:,.0f}",
    ]
    print("| " + " | ".join(cells) + " |")
if "losing" in r:
    print("\n| Large change | incremental | recompute undertow | recompute DuckDB, 1 thread |\n|---|--:|--:|--:|")
    for c in r["losing"]:
        print(f"| {c['case']} | {time(c['incremental_ms'])} | {time(c['recompute_undertow_ms'])} | {time(c['recompute_duckdb_1_thread_ms'])} |")
