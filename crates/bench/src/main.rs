//! `bench [--lines N] [--updates N] [--out FILE] [--only VIEW,VIEW]`: loads synthetic data, builds each view and measures single changes,
//! batches, state size and the cases in which incremental maintenance loses.

mod data;

use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

use data::{Scale, random};
use serde_json::{Value as Json, json};
use undertow::{Datum, Engine, Outcome};

const QUERIES: [(&str, &str, &str); 6] = [
    (
        "pricing",
        "one table, few groups",
        "SELECT l_returnflag, SUM(l_quantity) AS qty, SUM(l_extendedprice) AS base,
        SUM(l_extendedprice * (1 - l_discount)) AS net, AVG(l_quantity) AS avg_qty, COUNT(*) AS n
      FROM lineitem WHERE l_shipdate <= DATE '1998-09-02' GROUP BY l_returnflag",
    ),
    (
        "revenue_by_nation",
        "4-way join, 25 groups",
        "SELECT n_name, SUM(l_extendedprice * (1 - l_discount)) AS revenue, COUNT(*) AS n
      FROM lineitem JOIN orders ON l_orderkey = o_orderkey JOIN customer ON o_custkey = c_custkey
        JOIN nation ON c_nationkey = n_nationkey GROUP BY n_name",
    ),
    (
        "top_orders",
        "3-way join, group per order, top 10",
        "SELECT o_orderkey, o_orderdate, SUM(l_extendedprice * (1 - l_discount)) AS revenue
      FROM customer JOIN orders ON c_custkey = o_custkey JOIN lineitem ON l_orderkey = o_orderkey
      WHERE c_mktsegment = 'BUILDING' AND o_orderdate < DATE '1996-03-15'
      GROUP BY o_orderkey, o_orderdate ORDER BY revenue DESC, o_orderkey LIMIT 10",
    ),
    (
        "price_range",
        "MIN and MAX under deletions",
        "SELECT l_quantity, MIN(l_extendedprice) AS lo, MAX(l_extendedprice) AS hi
      FROM lineitem GROUP BY l_quantity",
    ),
    (
        "inactive_customers",
        "LEFT JOIN, unmatched rows",
        "SELECT c_mktsegment, COUNT(*) AS customers, COUNT(o_orderkey) AS orders,
        COUNT(DISTINCT c_custkey) FILTER (WHERE o_orderkey IS NULL) AS inactive
      FROM customer LEFT JOIN orders ON c_custkey = o_custkey GROUP BY c_mktsegment",
    ),
    (
        "running_total",
        "window over 1500 days",
        "SELECT day, revenue, SUM(revenue) OVER (ORDER BY day) AS total FROM
      (SELECT o_orderdate AS day, COUNT(*) AS revenue FROM orders GROUP BY o_orderdate) d",
    ),
];

fn arg<T: std::str::FromStr>(name: &str, default: T) -> T {
    let args: Vec<String> = std::env::args().collect();
    let value = args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
    value.and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

/// p50, p99, max and mean of latencies in microseconds.
fn summary(mut us: Vec<f64>) -> Json {
    us.sort_by(f64::total_cmp);
    let at = |q: f64| us[((us.len() - 1) as f64 * q).round() as usize];
    let mean = us.iter().sum::<f64>() / us.len() as f64;
    json!({"n": us.len(), "p50_us": at(0.5), "p99_us": at(0.99), "max_us": us[us.len() - 1], "mean_us": mean})
}

/// Resident memory in MB.
fn memory() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find(|l| l.starts_with("VmRSS")).unwrap_or_default();
    line.split_whitespace().nth(1).and_then(|k| k.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0
}

fn available() -> String {
    let info = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    info.lines().find_map(|l| l.strip_prefix("MemAvailable:")).unwrap_or_default().trim().into()
}

fn command(program: &str, args: &[&str]) -> String {
    let out = Command::new(program).args(args).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// One realistic single-row change each: new line, corrected price, cancelled line, moved order.
/// Statements are parsed and planned as SQL; that cost is part of the latency.
fn change(i: i64, s: &Scale) -> String {
    let line = random(i, 6, s.lines);
    let (order, number) = (line % s.orders(), line / s.orders());
    match i % 4 {
        0 => format!(
            "INSERT INTO lineitem VALUES ({order}, {}, {}, {}.{:02}, 0.05, 0.02, 'N', DATE '1997-05-01')",
            100 + i,
            1 + i % 50,
            1000 + random(i, 7, 90_000),
            i % 100
        ),
        1 => format!(
            "UPDATE lineitem SET l_extendedprice = l_extendedprice + 1.5 WHERE l_orderkey = {order} AND l_linenumber = {number}"
        ),
        2 => format!("DELETE FROM lineitem WHERE l_orderkey = {order} AND l_linenumber = {number}"),
        _ => format!(
            "UPDATE orders SET o_custkey = {}, o_orderdate = o_orderdate + 1 WHERE o_orderkey = {order}",
            random(i, 2, s.customers())
        ),
    }
}

fn duckdb(s: &Scale, threads: usize) -> Option<Json> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let queries: BTreeMap<&str, &str> = QUERIES.iter().map(|(n, _, q)| (*n, *q)).collect();
    let mut child = Command::new(format!("{root}/.tools/duck/bin/python"))
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/duck.py"), &s.lines.to_string(), &threads.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(json!(queries).to_string().as_bytes()).ok()?;
    serde_json::from_slice(&child.wait_with_output().ok()?.stdout).ok()
}

fn content(rows: &[Vec<undertow::Value>], types: &[undertow::Type]) -> Vec<Vec<Json>> {
    let cell = |(v, t): (&undertow::Value, &undertow::Type)| match v {
        Datum::Null => Json::Null,
        Datum::Double(d) => json!(d),
        v => json!(v.display(*t)),
    };
    rows.iter().map(|r| r.iter().zip(types).map(cell).collect()).collect()
}

fn main() {
    let s = Scale { lines: arg("--lines", 100_000) };
    let updates: i64 = arg("--updates", 4000);
    let out: String = arg("--out", "results/bench-dev.json".to_string());
    // DuckDB runs first and exits, so that it neither shares memory nor caches with the engine.
    let referee: Vec<(usize, Option<Json>)> = [1, 8].map(|t| (t, duckdb(&s, t))).into();

    let mut report = json!({
        "data": "synthetic, TPC-H-style",
        "lineitem_rows": s.lines, "orders_rows": s.orders(), "customer_rows": s.customers(),
        "load_average_at_start": std::fs::read_to_string("/proc/loadavg").unwrap_or_default().trim(),
        "available_memory_at_start": available(),
        "cpu_limit": std::env::var("CPU_LIMIT").unwrap_or_else(|_| "none".into()),
        "command": std::env::args().collect::<Vec<_>>().join(" "),
        "commit": command("git", &["describe", "--always", "--dirty"]),
        "duckdb_version": referee[0].1.as_ref().map(|d| d["version"].clone()),
    });
    let start = Instant::now();
    let mut db = Engine::new();
    data::load(&mut db, &s);
    report["table_load_ms"] = json!(ms(start));
    report["tables_mb"] = json!(db.tables().map(|(_, t)| t.bytes()).sum::<usize>() as f64 / 1e6);
    report["rss_after_load_mb"] = json!(memory());
    println!("tables loaded in {:.0} ms, {:.0} MB resident", ms(start), memory());

    // Before anything changes: time a full evaluation and compare it with DuckDB on the identical dataset.
    let mut checked: BTreeMap<&str, (f64, Option<bool>)> = BTreeMap::new();
    let only: String = arg("--only", String::new());
    let wanted = |name: &str| only.is_empty() || only.split(',').any(|o| o == name);
    for (name, _, sql) in QUERIES.into_iter().filter(|(name, ..)| wanted(name)) {
        let start = Instant::now();
        let Some(Outcome::Rows { fields, rows: fresh }) = db.execute(sql).expect("valid").pop() else { continue };
        let elapsed = ms(start);
        let types: Vec<_> = fields.iter().map(|f| f.ty).collect();
        let mut rows = content(&fresh, &types);
        rows.sort_by_key(|r| Json::Array(r.clone()).to_string());
        let duck = |i: usize| referee[i].1.as_ref().map(|d| d["queries"][name].clone());
        let verified = duck(0).and_then(|d| {
            let mut expected: Vec<Vec<Json>> = serde_json::from_value(d["content"].clone()).ok()?;
            expected.sort_by_key(|r| Json::Array(r.clone()).to_string());
            let close = |a: &Json, b: &Json| match (a.as_f64(), b.as_f64()) {
                (Some(a), Some(b)) => (a - b).abs() <= 1e-9 * a.abs().max(1.0),
                _ => a == b,
            };
            Some(
                rows.len() == expected.len()
                    && rows.iter().flatten().zip(expected.iter().flatten()).all(|(a, b)| close(a, b)),
            )
        });

        checked.insert(name, (elapsed, verified));
    }

    let mut views = Vec::new();
    for (n, (name, what, sql)) in QUERIES.iter().enumerate() {
        if !wanted(name) {
            continue;
        }
        let start = Instant::now();
        db.execute(&format!("CREATE VIEW {name} AS {sql}")).unwrap_or_else(|e| panic!("{name}: {e}"));
        let build = ms(start);
        let view = db.view(name).expect("just created");
        let state: usize = view.flow.nodes.iter().map(|n| n.op.state_size().1).sum();
        let duck = |i: usize| referee[i].1.as_ref().map(|d| d["queries"][*name].clone());
        let base = n as i64 * 10_000_000;
        let mut latencies = Vec::new();
        let mut kinds: [Vec<f64>; 4] = Default::default();
        let (mut touched, mut applied) = (0usize, 0i64);
        for i in base..base + updates {
            let sql = change(i, &s);
            let start = Instant::now();
            db.execute(&sql).expect("generated change is valid");
            let us = start.elapsed().as_secs_f64() * 1e6;
            latencies.push(us);
            kinds[(i % 4) as usize].push(us);
            applied += 1;
            touched += db.view(name).expect("exists").stats().map(|x| x.rows_in + x.probed).sum::<usize>();
        }
        let total_us: f64 = latencies.iter().sum();

        // The same number of changes, but many per transaction.
        let mut batches = Vec::new();
        for size in [100, 1000, 10_000] {
            let scripts: Vec<String> = (0..size).map(|k| change(base + 5_000_000 + size * 7 + k, &s)).collect();
            let sql = format!("BEGIN; {}; COMMIT", scripts.join("; "));
            let start = Instant::now();
            db.execute(&sql).expect("generated batch is valid");
            batches
                .push(json!({"changes": size, "ms": ms(start), "changes_per_s": size as f64 / (ms(start) / 1000.0)}));
        }
        let current = db.view(name).expect("exists");
        let mut a = current.rows();
        let mut b = db.query(sql).expect("valid");
        a.sort_by_key(|r| format!("{r:?}"));
        b.sort_by_key(|r| format!("{r:?}"));
        assert_eq!(a, b, "{name}: incremental and fresh results agree after all changes");
        let label = ["insert_line", "update_price", "delete_line", "move_order"];
        let entry = json!({
            "name": name, "what": what, "build_ms": build, "state_mb": state as f64 / 1e6,
            "matches_duckdb": checked[name].1,
            "single_change": summary(latencies),
            "by_kind": label.iter().zip(kinds).map(|(l, k)| (l.to_string(), summary(k))).collect::<serde_json::Map<_, _>>(),
            "changes_per_s": applied as f64 / (total_us / 1e6),
            "rows_touched_per_change": touched as f64 / applied as f64,
            "recompute_undertow_ms": checked[name].0,
            "recompute_duckdb_1_thread_ms": duck(0).map(|d| d["ms"].clone()),
            "recompute_duckdb_8_threads_ms": duck(1).map(|d| d["ms"].clone()),
            "batches": batches, "rss_mb": memory(),
        });
        println!("{}", serde_json::to_string(&entry).expect("serialisable"));
        views.push(entry);
        db.execute(&format!("DROP VIEW {name}")).expect("no dependents");
    }
    report["views"] = json!(views);
    if only.is_empty() {
        report["losing"] = losing(&mut db, &s, &referee);
    }
    std::fs::write(&out, serde_json::to_string_pretty(&report).expect("serialisable")).expect("writable");
    println!("written to {out}");
}

/// Changes for which recomputing is the better choice.
fn losing(db: &mut Engine, s: &Scale, referee: &[(usize, Option<Json>)]) -> Json {
    let mut out = Vec::new();
    let mut case = |db: &mut Engine, name: &str, query: usize, change: &str| {
        let (view, _, sql) = QUERIES[query];
        db.execute(&format!("CREATE VIEW {view} AS {sql}")).expect("valid");
        let start = Instant::now();
        db.execute(change).expect("valid");
        let incremental = ms(start);
        let start = Instant::now();
        db.query(sql).expect("valid");
        let recompute = ms(start);
        let duck = referee[0].1.as_ref().map(|d| d["queries"][view]["ms"].clone());
        out.push(json!({"case": name, "view": view, "incremental_ms": incremental, "recompute_undertow_ms": recompute,
            "recompute_duckdb_1_thread_ms": duck}));
        db.execute(&format!("DROP VIEW {view}")).expect("no dependents");
    };
    case(db, "raise every price by 1 %", 0, "UPDATE lineitem SET l_extendedprice = l_extendedprice * 1.01");
    case(
        db,
        "rename one nation (4 % of all lines move)",
        1,
        "UPDATE nation SET n_name = 'RENAMED' WHERE n_nationkey = 7",
    );
    let day = "UPDATE orders SET o_orderdate = DATE '1995-01-01' WHERE o_orderkey = 1";
    case(db, "earliest day changes: every running total moves", 5, day);
    case(db, "delete half of all lines", 1, &format!("DELETE FROM lineitem WHERE l_orderkey < {}", s.orders() / 2));
    json!(out)
}
