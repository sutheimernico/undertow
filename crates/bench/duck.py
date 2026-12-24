"""Builds the same dataset in DuckDB and times full recomputation. Prints one JSON object."""

import datetime
import decimal
import json
import sys
import time

import duckdb

lines, threads = int(sys.argv[1]), int(sys.argv[2])
queries = json.loads(sys.stdin.read())
orders, customers = max(lines // 4, 1), max(lines // 40, 1)
FACTORS = [48271, 69621, 39373, 742938285, 950706376, 1226874159, 62089911, 630360016, 16807, 397204094]


def rnd(id_, column, n):
    return f"((({id_} + 1) * {FACTORS[column]}) % 2147483647) // 8 % {n}"


con = duckdb.connect(config={"threads": threads})
con.execute("CREATE TABLE nation AS SELECT i AS n_nationkey, printf('NATION %02d', i) AS n_name FROM range(25) t(i)")
segments = "['AUTOMOBILE','BUILDING','FURNITURE','HOUSEHOLD','MACHINERY']"
con.execute(f"""CREATE TABLE customer AS SELECT i AS c_custkey, {rnd('i', 0, 25)} AS c_nationkey,
    {segments}[1 + {rnd('i', 1, 5)}] AS c_mktsegment FROM range({customers}) t(i)""")
con.execute(f"""CREATE TABLE orders AS SELECT i AS o_orderkey, {rnd('i', 2, customers)} AS o_custkey,
    DATE '1995-01-01' + CAST({rnd('i', 3, 1500)} AS INT) AS o_orderdate, {rnd('i', 4, 5)} AS o_priority
    FROM range({orders}) t(i)""")
con.execute(f"""CREATE TABLE lineitem AS SELECT i % {orders} AS l_orderkey, i // {orders} AS l_linenumber,
    1 + {rnd('i', 5, 50)} AS l_quantity,
    CAST((1 + {rnd('i', 5, 50)}) * (900 + {rnd('i', 6, 100000)}) / 100.0 AS DECIMAL(12,2)) AS l_extendedprice,
    CAST({rnd('i', 7, 11)} / 100.0 AS DECIMAL(4,2)) AS l_discount, CAST({rnd('i', 8, 9)} / 100.0 AS DECIMAL(4,2)) AS l_tax,
    ['A','N','R'][1 + {rnd('i', 9, 3)}] AS l_returnflag,
    DATE '1995-01-01' + CAST({rnd(f'(i % {orders})', 3, 1500)} + 1 + {rnd('i', 6, 120)} AS INT) AS l_shipdate
    FROM range({lines}) t(i)""")


def cell(v):
    if isinstance(v, decimal.Decimal):
        return format(v, "f")
    return str(v) if isinstance(v, (datetime.date, int)) else v


out = {"version": duckdb.__version__, "queries": {}}
for name, sql in queries.items():
    times = []
    for _ in range(5):
        start = time.perf_counter()
        rows = con.execute(sql).fetchall()
        times.append((time.perf_counter() - start) * 1000)
    digest = sorted([[cell(v) for v in row] for row in rows], key=str) if len(rows) <= 5000 else None
    out["queries"][name] = {"ms": sorted(times)[2], "rows": len(rows), "content": digest}
print(json.dumps(out))
