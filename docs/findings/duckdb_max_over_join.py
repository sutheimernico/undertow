"""DuckDB 2.0.1 returns a wrong MAX: the only joined row is (171, 171), MAX over its first
column says 167.

Found by the differential campaign on 2026-12-25. Undertow, SQLite and DuckDB without its optimiser say 171.
Not reported upstream yet. Run: .tools/duck/bin/python docs/findings/duckdb_max_over_join.py
"""

import duckdb

SETUP = """
CREATE TABLE t0 (c0 BIGINT, c1 BOOLEAN, c2 BIGINT);
INSERT INTO t0 VALUES (0, true, 0), (0, true, 0), (0, NULL, 0), (0, true, NULL), (0, true, 0), (NULL, true, 0),
    (0, NULL, 0), (0, NULL, 0), (0, false, NULL), (0, NULL, 0), (NULL, true, 0), (0, true, 0), (0, true, 0);
CREATE VIEW v0 AS SELECT COUNT(COALESCE(r1.c1, r3.c1)) AS c0, COUNT(r1.c0) AS c1
    FROM t0 r1 LEFT JOIN t0 r2 ON r1.c0 = r2.c2 AND r1.c1 = r2.c1
        AND (((r1.c0 BETWEEN 0 AND r1.c0) AND (r1.c0 BETWEEN 0 AND r1.c0)) OR r1.c0 IS NOT NULL)
    JOIN t0 r3 ON r1.c0 = r3.c0 AND ((r2.c0 IS NULL) AND (r3.c0 IN (0, 0, 0)))
    WHERE ((r1.c0 = r2.c0) OR r1.c0 IS NOT NULL) HAVING COUNT(*) IS DISTINCT FROM 0;
"""
JOIN = "FROM v0 r5 JOIN v0 r6 ON r5.c1 = r6.c1"
MAX = f"SELECT SUM(COALESCE(0.00, -0.28)), MAX(COALESCE(r5.c0, r5.c0)), COUNT(*) {JOIN}"

con = duckdb.connect()
con.execute(SETUP)
print("DuckDB", duckdb.__version__)
print("joined rows        ", con.execute(f"SELECT r5.c0, r6.c0 {JOIN}").fetchall())
print("MAX, optimiser on  ", con.execute(MAX).fetchall())
con.execute("PRAGMA disable_optimizer")
print("MAX, optimiser off ", con.execute(MAX).fetchall())
