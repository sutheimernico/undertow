//! Synthetic order data in the shape of TPC-H (not the official TPC-H generator or its distributions).
//!
//! Every value is a pure function of the row number with arithmetic that DuckDB can repeat, so the referee builds the
//! identical dataset from SQL (`duck.py`) and results can be compared row by row.

use undertow::{Engine, Value};

pub const SCHEMA: &str = "
CREATE TABLE nation (n_nationkey INT PRIMARY KEY, n_name TEXT);
CREATE TABLE customer (c_custkey INT PRIMARY KEY, c_nationkey INT, c_mktsegment TEXT);
CREATE TABLE orders (o_orderkey INT PRIMARY KEY, o_custkey INT, o_orderdate DATE, o_priority INT);
CREATE TABLE lineitem (l_orderkey INT, l_linenumber INT, l_quantity INT, l_extendedprice DECIMAL(12,2),
    l_discount DECIMAL(4,2), l_tax DECIMAL(4,2), l_returnflag TEXT, l_shipdate DATE,
    PRIMARY KEY (l_orderkey, l_linenumber));";

pub const SEGMENTS: [&str; 5] = ["AUTOMOBILE", "BUILDING", "FURNITURE", "HOUSEHOLD", "MACHINERY"];
const FLAGS: [&str; 3] = ["A", "N", "R"];
const FACTORS: [i64; 10] =
    [48_271, 69_621, 39_373, 742_938_285, 950_706_376, 1_226_874_159, 62_089_911, 630_360_016, 16_807, 397_204_094];

/// Pseudo-random value below `n` for row `id`; `column` selects an independent stream.
pub fn random(id: i64, column: usize, n: i64) -> i64 {
    (((id + 1) * FACTORS[column]) % 2_147_483_647) / 8 % n
}

pub struct Scale {
    pub lines: i64,
}

impl Scale {
    pub fn orders(&self) -> i64 {
        (self.lines / 4).max(1)
    }
    pub fn customers(&self) -> i64 {
        (self.lines / 40).max(1)
    }
}

/// 1995-01-01 as days since 1970.
const FIRST_DAY: i64 = 9131;

pub fn customer(id: i64) -> Vec<Value> {
    vec![int(id), int(random(id, 0, 25)), text(SEGMENTS[random(id, 1, 5) as usize])]
}

pub fn order(id: i64, s: &Scale) -> Vec<Value> {
    vec![int(id), int(random(id, 2, s.customers())), int(FIRST_DAY + random(id, 3, 1500)), int(random(id, 4, 5))]
}

pub fn line(id: i64, s: &Scale) -> Vec<Value> {
    let order = id % s.orders();
    let quantity = 1 + random(id, 5, 50);
    vec![
        int(order),
        int(id / s.orders()),
        int(quantity),
        int(quantity * (900 + random(id, 6, 100_000))),
        int(random(id, 7, 11)),
        int(random(id, 8, 9)),
        text(FLAGS[random(id, 9, 3) as usize]),
        int(FIRST_DAY + random(order, 3, 1500) + 1 + random(id, 6, 120)),
    ]
}

fn int(v: i64) -> Value {
    Value::Int(v.into())
}

fn text(s: &'static str) -> Value {
    Value::Text(s.into())
}

pub fn load(db: &mut Engine, s: &Scale) {
    db.execute(SCHEMA).expect("schema is valid");
    fill(db, "nation", 25, |i| vec![int(i), Value::Text(format!("NATION {i:02}").into())]);
    fill(db, "customer", s.customers(), customer);
    fill(db, "orders", s.orders(), |i| order(i, s));
    fill(db, "lineitem", s.lines, |i| line(i, s));
}

fn fill(db: &mut Engine, table: &str, n: i64, row: impl Fn(i64) -> Vec<Value>) {
    const CHUNK: i64 = 100_000;
    for start in (0..n).step_by(CHUNK as usize) {
        let rows: Vec<Vec<Value>> = (start..(start + CHUNK).min(n)).map(&row).collect();
        db.insert(table, &rows).expect("generated rows are valid");
    }
}
