"""Runs test cases in DuckDB. One JSON case per input line, one JSON result per output line."""

import datetime
import decimal
import json
import sys

import duckdb


def cell(value):
    if value is None or isinstance(value, float):
        return value
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, str, decimal.Decimal, datetime.date)):
        return format(value, "f") if isinstance(value, decimal.Decimal) else str(value)
    raise TypeError(f"unexpected type {type(value)}")


con = duckdb.connect(":memory:", config={"threads": 1})


def run(case):
    con.execute("CREATE SCHEMA work; USE work")
    try:
        for sql in case["setup"]:
            con.execute(sql)
        results = [[[cell(v) for v in row] for row in con.execute(case["query"]).fetchall()]]
        for step in case["steps"]:
            con.execute("BEGIN")
            for sql in step:
                con.execute(sql)
            con.execute("COMMIT")
            results.append([[cell(v) for v in row] for row in con.execute(case["query"]).fetchall()])
        return {"results": results}
    except duckdb.Error as error:
        return {"error": str(error)}
    finally:
        # A failed statement leaves its transaction open.
        try:
            con.execute("ROLLBACK")
        except duckdb.Error:
            pass
        con.execute("USE main; DROP SCHEMA work CASCADE")


for line in sys.stdin:
    print(json.dumps(run(json.loads(line))), flush=True)
