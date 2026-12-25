"""Proves that every limit of the campaign triggers, and that none of them reads as a pass."""

import json
import os
import pathlib
import subprocess
import sys

root = pathlib.Path(__file__).resolve().parents[2]
python = root / ".tools/duck/bin/python"
difftest = root / "target/debug/difftest"


def ask(query):
    case = {"setup": [], "steps": [], "query": query}
    oracle = subprocess.run([python, root / "crates/difftest/oracle.py"], input=json.dumps(case) + "\n", text=True, capture_output=True)
    return json.loads(oracle.stdout)


def campaign(*flags, **env):
    run = subprocess.run([difftest, "--cases", "3", "--jobs", "1", "--no-save", *flags], text=True, capture_output=True, env={**os.environ, **env})
    return run.returncode, run.stdout


failed = []


def expect(name, ok, seen):
    print("ok    " if ok else "FAILED", name)
    if not ok:
        failed.append(f"{name}: {seen}")


for name, query, reason in [
    ("rows", "SELECT range FROM range(30000)", "result over 20000 rows"),
    ("time", "SELECT COUNT(*) FROM range(3000000) a, range(3000000) b WHERE a.range + b.range = 7", "DuckDB needs over 10 s"),
    ("DuckDB memory", "SELECT COUNT(DISTINCT range::TEXT || repeat('x', 32)) FROM range(60000000)", "DuckDB needs over 512MB"),
    ("process memory", "SELECT repeat('x', 90000000) AS s, range FROM range(18)", "DuckDB process over 1200 MB"),
]:
    reply = ask(query)
    expect(f"oracle limit: {name}", reply == {"limit": reason}, reply)
expect("oracle answers below the limits", ask("SELECT 1 AS a") == {"results": [[["1"]]]}, "")

code, text = campaign()
expect("healthy campaign ends with 0", code == 0, text)
code, text = campaign(ORACLE_FAULT="limit")
expect("limited oracle ends the campaign with 2 and counts no pass", code == 2 and " 0 cases passed" in text and "3 unanswered" in text, text)
code, text = campaign(ORACLE_FAULT="die")
expect("dead oracle ends the campaign with 2", code == 2 and "3 unanswered" in text, text)
for fault in ["time", "memory"]:
    code, text = campaign("--engine-fault", fault)
    expect(f"engine limit: {fault} ends the campaign with 3", code == 3 and "ENGINE LIMIT" in text, text)

if failed:
    sys.exit("\n".join(failed))
