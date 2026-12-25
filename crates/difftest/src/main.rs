//! Differential campaign: undertow against DuckDB.
//!
//! `difftest [--cases N] [--seed S] [--jobs J]` runs random cases. Each case is checked after every transaction:
//! the incremental view, the same view without the optimiser, and a fresh evaluation must all equal DuckDB's answer.
//! Exit code 1 is a wrong result, 2 a case DuckDB could not answer within its limits (inconclusive, never a pass), 3 an
//! engine that ran out of its own limits.
//! If DuckDB disagrees, it is asked again with its optimiser switched off. If that answer matches undertow, DuckDB
//! contradicts itself: such cases are counted and printed as contested, not as passed.
//! Failures are shrunk and written to `crates/difftest/regressions/`, which every run replays first.

mod choices;
mod generate;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use choices::{Choices, shrink};
use generate::Case;
use serde_json::{Value as Json, json};
use undertow::{Datum, Engine, Type};

/// Command line switches without a value.
fn flag(name: &str) -> bool {
    std::env::args().any(|a| a == name)
}

const REGRESSIONS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/regressions");

/// What DuckDB says about a case.
enum Answer {
    Rows(Vec<Cells>),
    /// It rejects the query.
    Rejected(String),
    /// It ran into a limit, so there is nothing to compare with.
    Limit(String),
}

struct Oracle {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Oracle {
    fn start() -> Self {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let python = std::env::var("ORACLE_PYTHON").unwrap_or(format!("{root}/.tools/duck/bin/python"));
        let mut child = Command::new(python)
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/oracle.py"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("DuckDB oracle starts; run scripts/setup-oracle.sh once");
        let input = child.stdin.take().expect("piped");
        let output = BufReader::new(child.stdout.take().expect("piped"));
        Oracle { child, input, output }
    }

    /// Results after setup and after every step.
    fn run(&mut self, case: &Case, plain: bool) -> Answer {
        let setup: Vec<&String> = case.setup.iter().chain(&case.views).collect();
        let request = json!({"setup": setup, "steps": case.steps, "query": case.query, "plain": plain});
        let mut line = String::new();
        let sent = writeln!(self.input, "{request}").and_then(|()| self.output.read_line(&mut line));
        let reply = serde_json::from_str::<Json>(&line);
        let (Ok(_), Ok(mut reply)) = (sent, reply) else {
            *self = Oracle::restart(self);
            return Answer::Limit("the DuckDB process died".into());
        };
        if let Some(limit) = reply["limit"].as_str() {
            let limit = limit.to_string();
            *self = Oracle::restart(self);
            return Answer::Limit(limit);
        }
        if let Some(error) = reply["error"].as_str() {
            return Answer::Rejected(error.to_string());
        }
        Answer::Rows(serde_json::from_value(reply["results"].take()).expect("rows of cells"))
    }

    fn restart(old: &mut Oracle) -> Self {
        // It may have ended by itself already.
        let _ = old.child.kill();
        let _ = old.child.wait();
        Oracle::start()
    }
}

impl Drop for Oracle {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Start of the engine's current piece of work per worker, in ms since the start of the campaign; 0 is idle.
static BUSY: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
static START: OnceLock<Instant> = OnceLock::new();
const ENGINE_SECONDS: u64 = 20;
const ENGINE_MB: u64 = 1200;

thread_local! {
    static WORKER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn clock() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Ends the campaign if the engine hangs or eats memory. DuckDB lives in other processes with limits of their own.
fn watch_engine() {
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
        let pages: u64 = statm.split(' ').nth(1).and_then(|p| p.parse().ok()).unwrap_or(0);
        let hangs = BUSY.iter().any(|b| {
            let since = b.load(Ordering::Relaxed);
            since > 0 && clock().saturating_sub(since) > ENGINE_SECONDS * 1000
        });
        if hangs || (pages * 4096) >> 20 > ENGINE_MB {
            let why = if hangs { format!("over {ENGINE_SECONDS} s") } else { format!("over {ENGINE_MB} MB") };
            println!("ENGINE LIMIT: undertow needs {why} for one case");
            std::process::exit(3);
        }
    }
}

type Cells = Vec<Vec<Json>>;

fn cells(rows: Vec<Vec<undertow::Value>>, types: &[Type]) -> Cells {
    let cell = |(value, ty): (&undertow::Value, &Type)| match value {
        Datum::Null => Json::Null,
        Datum::Double(d) => json!(d),
        v => Json::String(v.display(*ty)),
    };
    rows.iter().map(|row| row.iter().zip(types).map(cell).collect()).collect()
}

fn same(a: &Json, b: &Json) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(a), Some(b)) => a == b || (a - b).abs() <= 1e-12 * a.abs().max(b.abs()),
        _ => a == b,
    }
}

/// Compares as sequences or as multisets. Doubles get a relative tolerance of 1e-12.
fn equal(mut a: Cells, mut b: Cells, ordered: bool) -> bool {
    if !ordered {
        // Round for sorting only, so that values within tolerance line up.
        let key = |row: &Vec<Json>| {
            row.iter().map(|c| c.as_f64().map_or(c.to_string(), |d| format!("{d:.6e}"))).collect::<Vec<_>>()
        };
        a.sort_by_key(key);
        b.sort_by_key(key);
    }
    a.len() == b.len() && a.iter().zip(&b).all(|(x, y)| x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q)))
}

fn render(rows: &Cells) -> String {
    let mut lines: Vec<String> = rows.iter().take(12).map(|r| Json::Array(r.clone()).to_string()).collect();
    lines.sort();
    format!("{} rows {}", rows.len(), lines.join(" "))
}

enum Verdict {
    Pass {
        steps: usize,
        filled: usize,
    },
    /// DuckDB rejects the generated query.
    Skip(String),
    Fail(String),
    /// DuckDB with and without its optimiser disagree, and undertow matches the latter.
    Contested(String),
    /// No referee, so no verdict.
    Limit(String),
}

fn load(case: &Case, mut db: Engine) -> undertow::Result<Engine> {
    for sql in &case.setup {
        // DuckDB checks unique keys too eagerly inside a transaction, so only undertow gets the constraint.
        let sql = if sql.starts_with("CREATE TABLE")
            && case.query.len() % 2 == 0
            && sql.contains("(c0 BIGINT, ")
            && keyed(case, sql)
        {
            sql.replace("c0 BIGINT", "c0 BIGINT PRIMARY KEY")
        } else {
            sql.clone()
        };
        db.execute(&sql)?;
    }
    for sql in &case.views {
        db.execute(sql)?;
    }
    db.execute(&format!("CREATE VIEW q AS {}", case.query))?;
    Ok(db)
}

/// Whether the first column of a table counts 0, 1, 2, … in all inserts, which is how the generator fills keys.
fn keyed(case: &Case, create: &str) -> bool {
    let name = create.split_whitespace().nth(2).unwrap_or_default();
    let prefix = format!("INSERT INTO {name} VALUES ");
    let mut next = 0;
    let scripts = case.setup.iter().chain(case.steps.iter().flatten());
    for sql in scripts.filter_map(|s| s.strip_prefix(&prefix)) {
        for row in sql.trim_start_matches('(').split("), (") {
            if !row.starts_with(&format!("{next},")) {
                return false;
            }
            next += 1;
        }
    }
    let update = format!("UPDATE {name} SET c0 ");
    next > 0
        && !case
            .steps
            .iter()
            .flatten()
            .any(|s| s.starts_with(&update) && !s.starts_with(&format!("{update}= c0 + 1000 ")))
}

fn check(case: &Case, oracle: &mut Oracle) -> Verdict {
    let first = compare(case, oracle, false);
    BUSY[WORKER.get()].store(0, Ordering::Relaxed);
    let Verdict::Fail(why) = first else { return first };
    match compare(case, oracle, true) {
        Verdict::Pass { .. } => Verdict::Contested(why),
        _ => Verdict::Fail(why),
    }
}

fn compare(case: &Case, oracle: &mut Oracle, plain: bool) -> Verdict {
    let expected = match oracle.run(case, plain) {
        Answer::Rows(results) => results,
        Answer::Rejected(e) => return Verdict::Skip(e),
        Answer::Limit(e) => return Verdict::Limit(e),
    };
    BUSY[WORKER.get()].store(clock(), Ordering::Relaxed);
    engine_fault();
    let (mut db, mut plain) = match (load(case, Engine::new()), load(case, Engine::without_optimiser())) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return Verdict::Fail(format!("undertow rejects the case: {e}")),
    };
    for (i, want) in expected.iter().enumerate() {
        if i > 0 {
            let step = case.steps[i - 1].join("; ");
            // What was rolled back must leave no trace in anything that follows.
            if case.query.len() % 3 == 0
                && let Err(e) = db.execute(&format!("BEGIN; {step}; ROLLBACK"))
            {
                return Verdict::Fail(format!("step {i}: rolled back run fails: {e}"));
            }
            let script = format!("BEGIN; {step}; COMMIT");
            // One tick per statement has to end in the same place as one tick for all of them.
            let split = if case.query.len() % 3 == 1 { step } else { script.clone() };
            for (engine, script) in [(&mut db, script), (&mut plain, split)] {
                if let Err(e) = engine.execute(&script) {
                    return Verdict::Fail(format!("step {i}: undertow fails: {e}"));
                }
            }
        }
        let read = |db: &Engine| {
            let view = db.view("q").expect("created above");
            let types: Vec<Type> = view.fields().iter().map(|f| f.ty).collect();
            (cells(view.rows(), &types), view.len(), types)
        };
        let (incremental, len, types) = read(&db);
        let fresh = match db.query(&case.query) {
            Ok(rows) => cells(rows, &types),
            Err(e) => return Verdict::Fail(format!("step {i}: fresh evaluation fails: {e}")),
        };
        if len != incremental.len() {
            return Verdict::Fail(format!("step {i}: row counter says {len}, view has {}", incremental.len()));
        }
        for (name, got) in [("incremental", incremental), ("unoptimised", read(&plain).0), ("fresh", fresh)] {
            if !equal(got.clone(), want.clone(), case.ordered) {
                return Verdict::Fail(format!(
                    "step {i}: {name} differs\n  DuckDB   {}\n  undertow {}",
                    render(want),
                    render(&got)
                ));
            }
        }
    }
    // Deleting everything must empty all operator state (a leak would never show in results).
    let tables: Vec<String> = db.tables().map(|(_, t)| format!("DELETE FROM {}", t.name)).collect();
    if let Err(e) = db.execute(&format!("BEGIN; {}; COMMIT", tables.join("; "))) {
        return Verdict::Fail(format!("final delete fails: {e}"));
    }
    let fed_by_tables_only = !case.query.contains("COUNT")
        && !case.query.contains("SUM")
        && !case.query.contains("AVG")
        && !case.query.contains("MIN")
        && !case.query.contains("MAX")
        && case.views.is_empty();
    if fed_by_tables_only
        && let Some(node) = db.view("q").and_then(|v| v.flow.nodes.iter().find(|n| n.op.state_size().0 > 0))
    {
        return Verdict::Fail(format!("operator `{}` keeps state after all rows are gone", node.label));
    }
    Verdict::Pass { steps: expected.len(), filled: expected.iter().filter(|rows| !rows.is_empty()).count() }
}

/// Stands in for an engine that hangs or eats memory, so that `test_limits.py` can prove the guard.
fn engine_fault() {
    match std::env::args().skip_while(|a| a != "--engine-fault").nth(1).as_deref() {
        Some("time") => std::thread::sleep(Duration::from_secs(ENGINE_SECONDS + 5)),
        Some("memory") => {
            let hog = vec![1u8; (ENGINE_MB as usize + 200) << 20];
            std::thread::sleep(Duration::from_secs(5));
            drop(std::hint::black_box(hog));
        }
        _ => {}
    }
}

/// A panic in the engine is a failure like any other and must be shrinkable.
fn check_safely(case: &Case, oracle: &mut Oracle) -> Verdict {
    let verdict = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(case, oracle)));
    BUSY[WORKER.get()].store(0, Ordering::Relaxed);
    verdict.unwrap_or_else(|_| Verdict::Fail("undertow panics".into()))
}

fn describe(case: &Case) -> String {
    let mut out = String::new();
    for sql in case.setup.iter().chain(&case.views) {
        out += &format!("{sql};\n");
    }
    out += &format!("-- query\n{};\n", case.query);
    for (i, step) in case.steps.iter().enumerate() {
        out += &format!("-- step {}\n{};\n", i + 1, step.join(";\n"));
    }
    out
}

fn arg(name: &str, default: u64) -> u64 {
    let args: Vec<String> = std::env::args().collect();
    let value = args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
    value.map_or(default, |v| v.parse().expect("a number"))
}

fn regressions() -> Vec<(String, Vec<u32>)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(REGRESSIONS).into_iter().flatten().flatten() {
        let text = std::fs::read_to_string(entry.path()).expect("readable regression");
        // First line: the choices. The rest is the case as SQL, for people.
        let line = text.lines().next().unwrap_or_default().trim_start_matches("-- choices ");
        let choices = line.split(' ').map(|n| n.parse().expect("choices are numbers")).collect();
        out.push((entry.file_name().to_string_lossy().into_owned(), choices));
    }
    out.sort();
    out
}

fn main() {
    let (cases, first, jobs) = (arg("--cases", 2000), arg("--seed", 1), arg("--jobs", 4));
    let stop_after = arg("--stop-after", 5);
    if flag("--show") {
        for i in 0..cases {
            println!(
                "{}",
                describe(&generate::case(&mut Choices::random(first.wrapping_mul(1_000_003).wrapping_add(i))))
            );
        }
        return;
    }
    // Shrinking runs into the same panic hundreds of times; one line per final failure is enough.
    std::panic::set_hook(Box::new(|_| {}));
    std::thread::spawn(watch_engine);
    let mut failed = false;
    let mut unanswered: u64 = 0;
    let mut oracle = Oracle::start();
    let known = regressions();
    for (name, choices) in &known {
        let case = generate::case(&mut Choices::replay(choices.clone()));
        match check_safely(&case, &mut oracle) {
            Verdict::Fail(why) => {
                println!("REGRESSION {name}: {why}\n{}", describe(&case));
                failed = true;
            }
            Verdict::Limit(why) | Verdict::Skip(why) => {
                println!("UNANSWERED {name}: {why}");
                unanswered += 1;
            }
            Verdict::Contested(_) => println!("CONTESTED {name}: DuckDB contradicts itself"),
            Verdict::Pass { .. } => {}
        }
    }
    println!("{} known regressions replayed", known.len());

    let started = Instant::now();
    let (next, passed, skipped, checks) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let nonempty = AtomicU64::new(0);
    let limits = AtomicU64::new(unanswered);
    let contested = AtomicU64::new(0);
    let stop = AtomicBool::new(failed);
    let reasons: Mutex<std::collections::BTreeMap<String, u64>> = Mutex::default();
    let failures: Mutex<Vec<String>> = Mutex::default();
    std::thread::scope(|scope| {
        for worker in 0..jobs {
            let (next, passed, skipped, checks, nonempty, limits, contested) =
                (&next, &passed, &skipped, &checks, &nonempty, &limits, &contested);
            let (stop, reasons, failures) = (&stop, &reasons, &failures);
            scope.spawn(move || {
                WORKER.set(1 + worker as usize % (BUSY.len() - 1));
                let mut oracle = Oracle::start();
                while !stop.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= cases {
                        break;
                    }
                    let seed = first.wrapping_mul(1_000_003).wrapping_add(i);
                    let mut choices = Choices::random(seed);
                    let case = generate::case(&mut choices);
                    match check_safely(&case, &mut oracle) {
                        Verdict::Pass { steps, filled } => {
                            if flag("--empties") && filled * 2 < steps {
                                println!("EMPTY {filled}/{steps} {}", case.query);
                            }
                            nonempty.fetch_add(filled as u64, Ordering::Relaxed);
                            passed.fetch_add(1, Ordering::Relaxed);
                            checks.fetch_add(steps as u64, Ordering::Relaxed);
                        }
                        Verdict::Skip(why) => {
                            skipped.fetch_add(1, Ordering::Relaxed);
                            let short: String = why.chars().take(70).collect();
                            *reasons.lock().expect("no poison").entry(short).or_default() += 1;
                        }
                        Verdict::Contested(why) => {
                            contested.fetch_add(1, Ordering::Relaxed);
                            println!("CONTESTED seed {seed}: {why}\n{}", describe(&case));
                        }
                        Verdict::Limit(why) => {
                            limits.fetch_add(1, Ordering::Relaxed);
                            println!("UNANSWERED seed {seed}: {why}\n{}", describe(&case));
                        }
                        Verdict::Fail(original) => {
                            let deadline = Instant::now() + Duration::from_secs(60);
                            let minimal = shrink(choices.used(), 1500, |c| {
                                if Instant::now() > deadline {
                                    return None;
                                }
                                let mut choices = Choices::replay(c.to_vec());
                                let case = generate::case(&mut choices);
                                matches!(check_safely(&case, &mut oracle), Verdict::Fail(_)).then(|| choices.used())
                            });
                            let small = generate::case(&mut Choices::replay(minimal.clone()));
                            // A failure that does not come back is still a failure, so report the original then.
                            let (case, why) = match check_safely(&small, &mut oracle) {
                                Verdict::Fail(why) => (small, why),
                                _ => (
                                    case,
                                    format!(
                                        "{original}\nNot reproducible after shrinking; this is seed {seed} in full."
                                    ),
                                ),
                            };
                            let numbers: Vec<String> = minimal.iter().map(u32::to_string).collect();
                            let text = format!(
                                "-- choices {}\n-- {}\n{}",
                                numbers.join(" "),
                                why.replace('\n', "\n-- "),
                                describe(&case)
                            );
                            println!("failure after {i} cases");
                            if !flag("--no-save") {
                                std::fs::create_dir_all(REGRESSIONS).expect("directory");
                                std::fs::write(format!("{REGRESSIONS}/seed-{seed}.sql"), &text).expect("writable");
                            }
                            let mut failures = failures.lock().expect("no poison");
                            failures.push(text);
                            if failures.len() as u64 >= stop_after {
                                stop.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().expect("no poison");
    for text in &failures {
        println!("FAILURE\n{text}");
    }
    for (why, n) in reasons.into_inner().expect("no poison") {
        println!("skipped {n}: {why}");
    }
    println!(
        "seed {first}: {} cases passed ({} states compared, {} of them non-empty, 3 evaluations each), {} skipped by DuckDB, {} unanswered (DuckDB limit), {} contested (DuckDB contradicts itself), {} failed, {:.0} s",
        passed.load(Ordering::Relaxed),
        checks.load(Ordering::Relaxed),
        nonempty.load(Ordering::Relaxed),
        skipped.load(Ordering::Relaxed),
        limits.load(Ordering::Relaxed),
        contested.load(Ordering::Relaxed),
        failures.len(),
        started.elapsed().as_secs_f64()
    );
    if failed || !failures.is_empty() {
        std::process::exit(1);
    }
    // No verdict is not a pass. Single rejected queries are normal for a random generator, many are not.
    let unjudged = skipped.load(Ordering::Relaxed) * 200 > cases;
    if unjudged || contested.load(Ordering::Relaxed) > 0 || limits.load(Ordering::Relaxed) > 0 {
        std::process::exit(2);
    }
}
