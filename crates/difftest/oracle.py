"""Runs test cases in DuckDB. One JSON case per input line, one JSON result per output line.

A case that exceeds a limit is answered with {"limit": reason}. That is never a pass: the campaign reports it.
"""

import datetime
import decimal
import json
import os
import sys
import threading
import time

import duckdb


def cell(value):
    if value is None or isinstance(value, float):
        return value
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, str, decimal.Decimal, datetime.date)):
        return format(value, "f") if isinstance(value, decimal.Decimal) else str(value)
    raise TypeError(f"unexpected type {type(value)}")


MEMORY = "512MB"
MAX_ROWS = 20_000
SECONDS = 10
# DuckDB's own limit does not cover everything it allocates, nor what Python makes of the rows.
MAX_RSS_MB = 1200

con = duckdb.connect(":memory:", config={"threads": 1, "memory_limit": MEMORY, "max_temp_directory_size": "0B"})


class Limit(Exception):
    pass


def guard():
    """Ends the process if it outgrows its limit; the campaign starts a new one."""
    while True:
        time.sleep(0.05)
        with open("/proc/self/statm") as statm:
            resident = int(statm.read().split()[1]) * os.sysconf("SC_PAGE_SIZE") >> 20
        if resident > MAX_RSS_MB:
            os.write(1, (json.dumps({"limit": f"DuckDB process over {MAX_RSS_MB} MB"}) + "\n").encode())
            os._exit(9)


def rows(query):
    found = con.execute(query).fetchmany(MAX_ROWS + 1)
    if len(found) > MAX_ROWS:
        raise Limit(f"result over {MAX_ROWS} rows")
    return [[cell(v) for v in row] for row in found]


def run(case):
    con.execute("CREATE SCHEMA work; USE work")
    timer = threading.Timer(SECONDS, con.interrupt)
    timer.start()
    try:
        con.execute("PRAGMA disable_optimizer" if case.get("plain") else "PRAGMA enable_optimizer")
        for sql in case["setup"]:
            con.execute(sql)
        results = [rows(case["query"])]
        for step in case["steps"]:
            con.execute("BEGIN")
            for sql in step:
                con.execute(sql)
            con.execute("COMMIT")
            results.append(rows(case["query"]))
        return {"results": results}
    except Limit as limit:
        return {"limit": str(limit)}
    except duckdb.InterruptException:
        return {"limit": f"DuckDB needs over {SECONDS} s"}
    except duckdb.OutOfMemoryException:
        return {"limit": f"DuckDB needs over {MEMORY}"}
    except duckdb.Error as error:
        return {"error": str(error)}
    finally:
        timer.cancel()
        timer.join()
        # A failed statement leaves its transaction open.
        try:
            con.execute("ROLLBACK")
        except duckdb.Error:
            pass
        con.execute("USE main; DROP SCHEMA work CASCADE")


threading.Thread(target=guard, daemon=True).start()
fault = os.environ.get("ORACLE_FAULT")  # only for test_limits.py
for line in sys.stdin:
    if fault == "die":
        os._exit(1)
    if fault == "limit":
        print(json.dumps({"limit": "injected"}), flush=True)
        continue
    print(json.dumps(run(json.loads(line))), flush=True)
