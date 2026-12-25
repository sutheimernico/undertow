//! End-to-end checks of single behaviours. The broad correctness argument is the differential campaign in `difftest`.

use undertow::{Datum, Engine, Outcome};

fn db(setup: &str) -> Engine {
    let mut db = Engine::new();
    db.execute(setup).unwrap_or_else(|e| panic!("{e}"));
    db
}

/// View content as sorted `a|b` lines.
fn show(db: &Engine, view: &str) -> Vec<String> {
    let v = db.view(view).unwrap();
    let line =
        |r: Vec<undertow::Value>| r.iter().zip(v.fields()).map(|(d, f)| d.display(f.ty)).collect::<Vec<_>>().join("|");
    let mut lines: Vec<String> = v.rows().into_iter().map(line).collect();
    if v.query.order.is_empty() {
        lines.sort();
    }
    lines
}

const SHOP: &str = "
    CREATE TABLE customers (id INT PRIMARY KEY, name TEXT, city TEXT);
    CREATE TABLE orders (id INT PRIMARY KEY, customer_id INT, amount DECIMAL(10,2));
    INSERT INTO customers VALUES (1, 'Ada', 'Köln'), (2, 'Bo', 'Emden'), (3, 'Cy', NULL);
    INSERT INTO orders VALUES (10, 1, 5.00), (11, 1, 7.50), (12, 2, 1.25), (13, NULL, 9.99);";

#[test]
fn left_join_pads_and_unpads_as_matches_come_and_go() {
    let mut db = db(SHOP);
    db.execute("CREATE VIEW v AS SELECT name, amount FROM customers c LEFT JOIN orders o ON o.customer_id = c.id")
        .unwrap();
    assert_eq!(show(&db, "v"), ["Ada|5.00", "Ada|7.50", "Bo|1.25", "Cy|NULL"]);
    db.execute("DELETE FROM orders WHERE id = 12").unwrap();
    assert_eq!(show(&db, "v"), ["Ada|5.00", "Ada|7.50", "Bo|NULL", "Cy|NULL"]);
    db.execute("BEGIN; INSERT INTO orders VALUES (14, 3, 2), (15, 3, 2); DELETE FROM orders WHERE id = 14; COMMIT")
        .unwrap();
    assert_eq!(show(&db, "v"), ["Ada|5.00", "Ada|7.50", "Bo|NULL", "Cy|2.00"]);
}

#[test]
fn min_and_max_find_the_next_value_after_a_deletion() {
    let mut db = db(SHOP);
    db.execute(
        "CREATE VIEW v AS SELECT customer_id, min(amount), max(amount), avg(amount) FROM orders GROUP BY customer_id",
    )
    .unwrap();
    assert_eq!(show(&db, "v"), ["1|5.00|7.50|6.25", "2|1.25|1.25|1.25", "NULL|9.99|9.99|9.99"]);
    db.execute("DELETE FROM orders WHERE amount = 7.5").unwrap();
    assert_eq!(show(&db, "v")[0], "1|5.00|5.00|5.0");
}

#[test]
fn global_aggregate_has_a_row_over_no_input() {
    let mut db = db("CREATE TABLE t (x INT); CREATE VIEW v AS SELECT count(*), sum(x) FROM t");
    assert_eq!(show(&db, "v"), ["0|NULL"]);
    db.execute("INSERT INTO t VALUES (NULL)").unwrap();
    assert_eq!(show(&db, "v"), ["1|NULL"]);
    db.execute("DELETE FROM t").unwrap();
    assert_eq!(show(&db, "v"), ["0|NULL"]);
}

#[test]
fn an_update_outside_the_view_columns_dies_early() {
    let mut db = db(SHOP);
    db.execute("CREATE VIEW v AS SELECT city, count(*) FROM customers GROUP BY city").unwrap();
    db.execute("UPDATE customers SET name = 'Eve' WHERE id = 1").unwrap();
    assert!(db.view("v").unwrap().flow.delta().is_empty());
}

#[test]
fn a_failed_commit_leaves_tables_and_views_untouched() {
    let mut db = db("CREATE TABLE t (id INT PRIMARY KEY, s TEXT);
        INSERT INTO t VALUES (1, '1');
        CREATE VIEW ok AS SELECT count(*) FROM t;
        CREATE VIEW casts AS SELECT sum(CAST(s AS INT)) FROM t;");
    let err = db.execute("INSERT INTO t VALUES (2, 'x')").unwrap_err();
    assert_eq!(err.message, "`x` is not a valid INT");
    assert_eq!((show(&db, "ok"), show(&db, "casts")), (vec!["1".into()], vec!["1".to_string()]));
    assert_eq!(db.table("t").unwrap().len(), 1);
    db.execute("INSERT INTO t VALUES (2, '5')").unwrap();
    assert_eq!((show(&db, "ok"), show(&db, "casts")), (vec!["2".into()], vec!["6".to_string()]));
}

#[test]
fn primary_keys_are_checked_at_statement_end() {
    let mut db = db("CREATE TABLE t (id INT PRIMARY KEY); INSERT INTO t VALUES (1), (2), (3)");
    db.execute("UPDATE t SET id = id + 1").unwrap();
    let err = db.execute("INSERT INTO t VALUES (9), (4)").unwrap_err();
    assert_eq!(err.message, "`t` already has a row with id = 4");
    assert_eq!(db.query("SELECT id FROM t ORDER BY id").unwrap().len(), 3);
}

#[test]
fn views_stack_and_hidden_sort_columns_do_not_leak() {
    let mut db = db(SHOP);
    db.execute(
        "CREATE VIEW a AS SELECT name FROM customers ORDER BY city, id;
         CREATE VIEW b AS SELECT DISTINCT * FROM a;",
    )
    .unwrap();
    db.execute("UPDATE customers SET city = 'Aachen' WHERE id = 2").unwrap();
    db.execute("INSERT INTO customers VALUES (4, 'Ada', 'Zons')").unwrap();
    assert_eq!(show(&db, "a"), ["Bo", "Ada", "Ada", "Cy"]);
    assert_eq!(show(&db, "b"), ["Ada", "Bo", "Cy"]);
}

#[test]
fn errors_point_at_the_problem_and_suggest_a_fix() {
    let mut db = db(SHOP);
    let sql = "SELECT nmae FROM customers";
    let e = db.execute(sql).unwrap_err();
    assert_eq!(&sql[e.span.unwrap().start..e.span.unwrap().end], "nmae");
    assert_eq!(e.hint.as_deref(), Some("Did you mean `name`?"));
    for (sql, part) in [
        ("SELECT city, count(*) FROM customers", "neither grouped"),
        ("SELECT * FROM customers WHERE count(*) > 1", "not allowed in WHERE"),
        ("SELECT id FROM customers, orders", "more than one table"),
        ("SELECT name + 1 FROM customers", "Cannot calculate"),
        ("SELECT * FROM orders WHERE amount = 'abc'", "not a valid DECIMAL"),
        ("SELECT sum(amount / 2) FROM orders", "DOUBLE"),
        ("SELECT * FROM customers WHERE id NOT IN (SELECT customer_id FROM orders)", "NOT IN"),
    ] {
        let e = db.execute(sql).unwrap_err();
        assert!(e.message.contains(part), "{sql}: {e}");
        assert!(e.span.is_some(), "{sql}");
    }
}

#[test]
fn comma_joins_become_keyed_joins() {
    let mut db = db(SHOP);
    let plan =
        db.execute("EXPLAIN SELECT name FROM customers c, orders o WHERE c.id = o.customer_id AND amount > 2").unwrap();
    let Outcome::Plan(text) = &plan[0] else { panic!() };
    assert!(text.contains("Inner join on id = customer_id"), "{text}");
    assert!(text.find("Filter").unwrap() > text.find("join").unwrap(), "{text}");
}

#[test]
fn state_is_empty_after_everything_is_deleted() {
    let mut db = db(SHOP);
    db.execute(
        "CREATE VIEW v AS SELECT city, count(DISTINCT amount), min(amount), sum(amount),
            row_number() OVER (ORDER BY city) FROM customers c LEFT JOIN orders o ON o.customer_id = c.id AND o.amount > c.id
         GROUP BY city LIMIT 5;
         CREATE VIEW w AS SELECT id FROM customers EXCEPT SELECT customer_id FROM orders;",
    )
    .unwrap();
    db.execute("DELETE FROM orders; DELETE FROM customers").unwrap();
    for (_, view) in db.views() {
        for node in &view.flow.nodes {
            assert_eq!(node.op.state_size().0, 0, "{} keeps rows", node.label);
        }
    }
}

/// The view must equal its own query run from scratch.
fn assert_fresh(db: &mut Engine, view: &str, query: &str) {
    let live = db.view(view).unwrap().rows();
    assert_eq!(live, db.query(query).unwrap(), "{view}");
}

#[test]
fn a_view_cannot_be_replaced_by_a_query_that_reads_it() {
    let mut db = db("CREATE TABLE t (id INT PRIMARY KEY, x INT);
        INSERT INTO t VALUES (1, 1), (3, 3), (5, 5);
        CREATE VIEW v AS SELECT * FROM t WHERE x > 2");
    let e = db.execute("CREATE OR REPLACE VIEW v AS SELECT * FROM v WHERE x < 6").unwrap_err();
    assert!(e.message.contains("reads it"), "{e}");
    db.execute("INSERT INTO t VALUES (11, 3)").unwrap();
    assert_eq!(db.view("v").unwrap().len(), 3);
}

#[test]
fn outer_columns_do_not_leak_into_inner_subqueries() {
    let mut db = db("CREATE TABLE a (x INT); CREATE TABLE b (y INT); CREATE TABLE c (z INT)");
    for inner in ["SELECT z FROM c", "SELECT max(z) FROM c"] {
        let e =
            db.execute(&format!("SELECT * FROM a WHERE EXISTS (SELECT 1 FROM b WHERE a.x IN ({inner}))")).unwrap_err();
        assert!(e.message.contains("subquery inside a subquery"), "{e}");
    }
}

#[test]
fn too_many_copies_of_a_row_are_an_error_and_not_a_wrong_count() {
    let mut db = db("CREATE TABLE q (x INT); INSERT INTO q VALUES (1),(1),(1),(1),(1),(1),(1),(1),(1),(1)");
    let count = |n: usize| {
        let from: Vec<String> = (0..n).map(|i| format!("q a{i}")).collect();
        format!("SELECT count(*) FROM {}", from.join(", "))
    };
    assert_eq!(db.query(&count(11)).unwrap(), vec![vec![Datum::Int(100_000_000_000)]]);
    for n in [13, 19, 20] {
        assert!(db.query(&count(n)).unwrap_err().message.contains("trillion"), "{n}");
    }
}

#[test]
fn sums_depend_on_the_total_and_not_on_the_way_there() {
    let big = format!("9{}", "0".repeat(37));
    let mut db =
        db("CREATE TABLE d (id INT PRIMARY KEY, a DECIMAL(38,0)); CREATE VIEW s AS SELECT sum(a), avg(a) FROM d");
    db.execute(&format!("INSERT INTO d VALUES (1, {big})")).unwrap();
    db.execute("UPDATE d SET a = -a").unwrap();
    db.execute(&format!("INSERT INTO d VALUES (2, {big}), (3, {big})")).unwrap();
    assert_fresh(&mut db, "s", "SELECT sum(a), avg(a) FROM d");
    // Two of them do not fit any more: the statement fails and nothing changes.
    let before = db.view("s").unwrap().rows();
    assert!(db.execute(&format!("INSERT INTO d VALUES (4, {big})")).unwrap_err().message.contains("38 digits"));
    assert_eq!(db.view("s").unwrap().rows(), before);
    assert_eq!(db.table("d").unwrap().len(), 3);
}

#[test]
fn rows_that_grow_too_long_are_refused_before_anything_is_stored() {
    let parts = vec!["s"; 70].join(" || ");
    let mut db =
        db(&format!("CREATE TABLE t (id INT PRIMARY KEY, s TEXT); CREATE VIEW v AS SELECT id, {parts} AS big FROM t"));
    let e = db.execute(&format!("INSERT INTO t VALUES (1, '{}')", "x".repeat(250_000))).unwrap_err();
    assert!(e.message.contains("1 MB"), "{e}");
    db.execute("INSERT INTO t VALUES (2, 'ok')").unwrap();
    assert_eq!((db.table("t").unwrap().len(), db.view("v").unwrap().len()), (1, 1));
}

#[test]
fn values_that_do_not_fit_their_type_are_refused() {
    let mut db = db("CREATE TABLE t (id INT PRIMARY KEY, x INT)");
    assert_eq!(db.query("SELECT CAST(CAST('0.9' AS DECIMAL(38,38)) AS INT)").unwrap(), vec![vec![Datum::Int(1)]]);
    for (sql, part) in [
        ("SELECT CAST(123.45 AS DECIMAL(3,2))", "does not fit DECIMAL(3,2)"),
        ("SELECT CAST(99999999999999999999 AS INT)", "does not fit INT"),
        ("SELECT DATE '9999-12-31' + 400", "outside the years"),
        ("INSERT INTO t (id, id) VALUES (50, 51)", "listed twice"),
        ("CREATE VIEW dd (x, x) AS SELECT id, x FROM t", "listed twice"),
    ] {
        let e = db.execute(sql).unwrap_err();
        assert!(e.message.contains(part), "{sql}: {e}");
    }
}

#[test]
fn substr_counts_from_the_end_for_negative_starts() {
    let mut db = db("CREATE TABLE t (x INT)");
    for (args, want) in
        [("-3", "llo"), ("-3, 2", "ll"), ("-10, 7", "he"), ("-6, 3", "he"), ("0, 2", "h"), ("2, 2", "el")]
    {
        assert_eq!(
            db.query(&format!("SELECT substr('hello', {args})")).unwrap(),
            vec![vec![Datum::text(want).into_owned()]]
        );
    }
}

#[test]
fn a_refused_statement_leaves_the_transaction_open_and_a_failed_write_ends_it() {
    let mut db = db("CREATE TABLE t (id INT PRIMARY KEY)");
    db.execute("BEGIN; INSERT INTO t VALUES (1)").unwrap();
    assert!(db.execute("SELECT * FROM t").is_err());
    assert!(db.execute("SELEC").is_err());
    db.execute("INSERT INTO t VALUES (2); COMMIT").unwrap();
    assert_eq!(db.table("t").unwrap().len(), 2);
    db.execute("BEGIN; INSERT INTO t VALUES (3)").unwrap();
    let e = db.execute("INSERT INTO t VALUES (1)").unwrap_err();
    assert!(e.to_string().contains("rolled back"), "{e}");
    assert_eq!(db.table("t").unwrap().len(), 2);
}

/// Crosses load chunks, storage pages and several table growths, which the small random cases never reach.
#[test]
fn large_tables_match_a_fresh_evaluation() {
    let mut db = db(
        "CREATE TABLE a (id INT PRIMARY KEY, g INT, v DECIMAL(12,2)); CREATE TABLE b (id INT PRIMARY KEY, a INT, w INT)",
    );
    let fill = |db: &mut Engine, from: usize, to: usize| {
        for start in (from..to).step_by(10_000) {
            let rows = |f: &dyn Fn(usize) -> String| (start..start + 10_000).map(f).collect::<Vec<_>>().join(", ");
            db.execute(&format!("INSERT INTO a VALUES {}", rows(&|i| format!("({i}, {}, {}.25)", i % 5003, i % 971))))
                .unwrap();
            db.execute(&format!(
                "INSERT INTO b VALUES {}",
                rows(&|i| format!("({i}, {}, {})", i * 7 % 90_000, i % 13))
            ))
            .unwrap();
        }
    };
    let views = [
        ("grouped", "SELECT g, sum(v), min(v), max(w), count(*) FROM a JOIN b ON b.a = a.id GROUP BY g ORDER BY g"),
        ("unmatched", "SELECT a.id, b.id FROM a LEFT JOIN b ON b.a = a.id WHERE a.g < 40 ORDER BY 1, 2"),
        ("top", "SELECT id, v FROM a ORDER BY v DESC, id LIMIT 20"),
    ];
    // One view is there from the start, the others load 70,000 rows at once.
    db.execute(&format!("CREATE VIEW {} AS {}", views[0].0, views[0].1)).unwrap();
    fill(&mut db, 0, 70_000);
    for (name, query) in &views[1..] {
        db.execute(&format!("CREATE VIEW {name} AS {query}")).unwrap();
    }
    fill(&mut db, 70_000, 90_000);
    db.execute("DELETE FROM b WHERE w = 5; UPDATE a SET v = v + 1 WHERE g < 900; DELETE FROM a WHERE id < 30000")
        .unwrap();
    db.execute("BEGIN; UPDATE a SET id = id + 1000000 WHERE g = 7; DELETE FROM b WHERE id > 60000; COMMIT").unwrap();
    for (name, query) in views {
        assert_fresh(&mut db, name, query);
    }
}
