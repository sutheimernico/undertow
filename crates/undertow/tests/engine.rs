//! End-to-end checks of single behaviours. The broad correctness argument is the differential campaign in `difftest`.

use undertow::{Engine, Outcome};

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
