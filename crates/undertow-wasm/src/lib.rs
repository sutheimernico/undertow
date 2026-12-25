//! C ABI for the browser worker: text in, JSON out.
//!
//! The host calls `ut_alloc`, writes UTF-8, then `ut_call(op, ptr, len)`. The reply is packed as `ptr << 32 | len` and must
//! be released with `ut_free`. Arguments are separated by newlines.

mod demo;
mod json;

use std::cell::RefCell;

use json::Json;
use undertow::batch::Batch;
use undertow::codec::decode_row;
use undertow::flow::Input;
use undertow::plan::Field;
use undertow::{Datum, Engine, Error, Outcome, Value};

/// Rows of a delta or of operator state shown in the UI.
const SAMPLE: usize = 40;

#[cfg(target_arch = "wasm32")]
mod host {
    #[link(wasm_import_module = "host")]
    unsafe extern "C" {
        pub fn now() -> f64;
        pub fn panic(ptr: *const u8, len: usize);
    }
}

/// Milliseconds from the host, as nanoseconds.
#[cfg(target_arch = "wasm32")]
fn clock() -> u64 {
    // SAFETY: the import takes no arguments and only reads a timer.
    (unsafe { host::now() } * 1e6) as u64
}

#[cfg(not(target_arch = "wasm32"))]
fn clock() -> u64 {
    0
}

thread_local! {
    static ENGINE: RefCell<Engine> = RefCell::new(fresh());
}

fn fresh() -> Engine {
    #[cfg(target_arch = "wasm32")]
    std::panic::set_hook(Box::new(|info| {
        let text = info.to_string();
        // SAFETY: pointer and length describe `text`, which outlives the call.
        unsafe { host::panic(text.as_ptr(), text.len()) }
    }));
    let mut db = Engine::new();
    db.set_clock(clock);
    db
}

#[unsafe(no_mangle)]
pub extern "C" fn ut_alloc(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()).cast()
}

/// # Safety
/// `ptr` and `len` must come from `ut_alloc` or from a reply of `ut_call`, and must not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ut_free(ptr: *mut u8, len: usize) {
    // SAFETY: guaranteed by the caller; both sources are boxed slices of exactly `len` bytes.
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
}

/// # Safety
/// `ptr` and `len` must describe memory returned by `ut_alloc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ut_call(op: u32, ptr: *const u8, len: usize) -> u64 {
    // SAFETY: guaranteed by the caller.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let reply = dispatch(op, &String::from_utf8_lossy(bytes)).into_bytes().into_boxed_slice();
    let len = reply.len() as u64;
    (Box::into_raw(reply).cast::<u8>() as u64) << 32 | len
}

fn dispatch(op: u32, input: &str) -> String {
    let mut args = input.split('\n');
    let mut arg = || args.next().unwrap_or_default();
    ENGINE.with_borrow_mut(|db| {
        let mut j = Json::default();
        match op {
            0 => execute(db, input, &mut j),
            1 => match db.check(input) {
                Ok(()) => j.object(|j| j.key("ok").bool(true)),
                Err(e) => error(&e, input, &mut j),
            },
            2 => schema(db, &mut j),
            3 => graph(db, arg(), &mut j),
            4 => {
                let (name, offset, limit) = (arg(), arg().parse().unwrap_or(0), arg().parse().unwrap_or(100));
                rows(db, name, offset, limit, &mut j);
            }
            5 => state(db, arg(), arg().parse().unwrap_or(usize::MAX), &mut j),
            6 => {
                *db = fresh();
                match demo::load(db, arg().parse().unwrap_or(30_000)) {
                    Ok(()) => schema(db, &mut j),
                    Err(e) => error(&e, "", &mut j),
                }
            }
            7 => {
                *db = fresh();
                schema(db, &mut j);
            }
            8 => recompute(db, input, &mut j),
            9 => lookup(db, arg(), arg(), &mut j),
            _ => j.null(),
        }
        j.finish()
    })
}

fn error(e: &Error, sql: &str, j: &mut Json) {
    // Spans count bytes, JavaScript counts UTF-16 units.
    let utf16 = |byte: usize| sql.get(..byte).map_or(0, |s| s.encode_utf16().count());
    j.object(|j| {
        j.key("ok").bool(false);
        j.key("error").object(|j| {
            j.key("kind").string(&format!("{:?}", e.kind).to_lowercase());
            j.key("message").string(&e.message);
            if let Some(hint) = &e.hint {
                j.key("hint").string(hint);
            }
            if let Some(span) = e.span {
                j.key("start").number(utf16(span.start));
                j.key("end").number(utf16(span.end));
            }
        });
    });
}

fn fields(list: &[Field], j: &mut Json) {
    j.array(list, |j, f| {
        j.object(|j| {
            j.key("name").string(&f.name);
            j.key("type").string(&f.ty.name());
        });
    });
}

fn cells(values: &[Value], fields: &[Field], j: &mut Json) {
    j.array(values.iter().zip(fields), |j, (v, f)| match v {
        Datum::Null => j.null(),
        v => j.string(&v.display(f.ty)),
    });
}

/// Rows with weights: `[[weight, [cells]], …]`.
fn weighted<'a>(rows: impl Iterator<Item = (&'a [u8], i64)>, fields: &[Field], j: &mut Json) {
    j.array(rows.take(SAMPLE), |j, (row, w)| {
        j.array([0, 1], |j, part| if part == 0 { j.number(w) } else { cells(&decode_row(row), fields, j) });
    });
}

fn delta(batch: &Batch, fields: &[Field], j: &mut Json) {
    j.object(|j| {
        j.key("plus").number(batch.iter().filter(|(_, w)| *w > 0).map(|(_, w)| w).sum::<i64>());
        j.key("minus").number(batch.iter().filter(|(_, w)| *w < 0).map(|(_, w)| -w).sum::<i64>());
        j.key("rows");
        weighted(batch.iter(), fields, j);
    });
}

fn execute(db: &mut Engine, sql: &str, j: &mut Json) {
    let (before, searched) = (db.ticks(), db.search_nanos());
    let started = clock();
    let result = db.execute(sql);
    let nanos = clock().saturating_sub(started);
    let outcomes = match result {
        Ok(outcomes) => outcomes,
        Err(e) => return error(&e, sql, j),
    };
    j.object(|j| {
        j.key("ok").bool(true);
        j.key("ms").number(nanos as f64 / 1e6);
        j.key("search_ms").number((db.search_nanos() - searched) as f64 / 1e6);
        j.key("ticks").number(db.ticks() - before);
        j.key("changes")
            .number(outcomes.iter().map(|o| if let Outcome::Changed(n) = o { *n } else { 0 }).sum::<usize>());
        match outcomes.last() {
            Some(Outcome::Rows { fields: columns, rows }) => {
                j.key("columns");
                fields(columns, j);
                j.key("total").number(rows.len());
                j.key("rows").array(rows.iter().take(1000), |j, r| cells(r, columns, j));
            }
            Some(Outcome::Plan(text)) => j.key("plan").string(text),
            Some(Outcome::Done(text)) => j.key("message").string(text),
            _ => {}
        }
        if db.ticks() > before {
            j.key("changed").array(db.changed(), |j, id| j.string(db.relation_name(*id)));
        }
    });
}

fn schema(db: &Engine, j: &mut Json) {
    j.object(|j| {
        j.key("ok").bool(true);
        j.key("tables").array(db.tables(), |j, (_, t)| {
            j.object(|j| {
                j.key("name").string(&t.name);
                j.key("rows").number(t.len());
                j.key("bytes").number(t.bytes());
                j.key("columns");
                fields(&t.fields(), j);
                j.key("key").array(&t.primary_key, |j, i| j.string(&t.columns[*i].name));
            });
        });
        j.key("views").array(db.views(), |j, (_, v)| {
            j.object(|j| {
                j.key("name").string(&v.name);
                j.key("sql").string(&v.sql);
                j.key("rows").number(v.len());
                j.key("columns");
                fields(v.fields(), j);
                j.key("reads").array(&v.flow.relations, |j, id| j.string(db.relation_name(*id)));
            });
        });
    });
}

/// The dataflow of a view with the statistics and deltas of the last tick.
fn graph(db: &Engine, name: &str, j: &mut Json) {
    let Some(view) = db.view(name) else { return j.null() };
    let position = |id: &usize| db.changed().contains(id);
    let id = db.views().find(|(_, v)| v.name == name).map_or(usize::MAX, |(id, _)| id);
    // Operators keep their last numbers; if the last transaction did not reach this view they are stale.
    let live = position(&id);
    j.object(|j| {
        j.key("name").string(name);
        j.key("tick").number(db.ticks());
        j.key("live").bool(live);
        j.key("base_rows").number(db.base_rows(name));
        j.key("rows").number(view.len());
        j.key("relations").array(&view.flow.relations, |j, id| {
            j.object(|j| {
                let relation = db.relation_name(*id);
                j.key("name").string(relation);
                j.key("view").bool(db.view(relation).is_some());
                let table = db.table(relation);
                let lower = db.view(relation);
                j.key("rows").number(table.map_or_else(|| lower.map_or(0, |v| v.len()), |t| t.len()));
                let columns = table.map_or_else(|| lower.map_or(vec![], |v| v.flow_fields()), |t| t.fields());
                j.key("columns");
                fields(&columns, j);
                let changed = db.table_delta(*id).or(lower.filter(|_| position(id)).map(|v| v.flow.delta()));
                if let Some(batch) = changed {
                    j.key("delta");
                    delta(batch, &columns, j);
                }
            });
        });
        j.key("nodes").array(&view.flow.nodes, |j, n| {
            j.object(|j| {
                j.key("kind").string(n.op.kind());
                j.key("label").string(&n.label);
                j.key("inputs").array(&n.inputs, |j, input| match input {
                    Input::Node(i) => j.number(i),
                    // Relations are numbered -1, -2, … to share one list with the nodes.
                    Input::Relation(i) => j.number(-(*i as i64) - 1),
                });
                let (rows, bytes) = n.op.state_size();
                j.key("state_rows").number(rows);
                j.key("state_bytes").number(bytes);
                j.key("columns");
                fields(&n.fields, j);
                if live {
                    j.key("in").number(n.stats.rows_in);
                    j.key("out").number(n.stats.rows_out);
                    j.key("probed").number(n.stats.probed);
                    j.key("nanos").number(n.stats.nanos);
                    j.key("delta");
                    delta(&n.out, &n.fields, j);
                }
            });
        });
    });
}

fn rows(db: &Engine, name: &str, offset: usize, limit: usize, j: &mut Json) {
    let (columns, total): (Vec<Field>, usize) = match (db.table(name), db.view(name)) {
        (Some(t), _) => (t.fields(), t.len()),
        (_, Some(v)) => (v.fields().to_vec(), v.len()),
        _ => return j.null(),
    };
    let table = db.table(name).into_iter().flat_map(|t| t.iter());
    let view = db.view(name).into_iter().flat_map(|v| v.iter());
    let repeated = table.chain(view).flat_map(|(row, w)| (0..w).map(move |_| row));
    j.object(|j| {
        j.key("name").string(name);
        j.key("total").number(total);
        j.key("offset").number(offset);
        j.key("columns");
        fields(&columns, j);
        j.key("rows").array(repeated.skip(offset).take(limit), |j, row| cells(&decode_row(row), &columns, j));
    });
}

/// Rows of a table by integer key, `null` for keys that are gone.
fn lookup(db: &Engine, name: &str, ids: &str, j: &mut Json) {
    let Some(table) = db.table(name) else { return j.null() };
    let columns = table.fields();
    j.object(|j| {
        j.key("total").number(table.len());
        j.key("rows").array(ids.split(',').filter_map(|id| id.parse().ok()), |j, id| {
            match table.get(&[Value::Int(id)]) {
                Some(row) => cells(&decode_row(row), &columns, j),
                None => j.null(),
            }
        });
    });
}

/// What one operator remembers.
fn state(db: &Engine, name: &str, node: usize, j: &mut Json) {
    let Some(node) = db.view(name).and_then(|v| v.flow.nodes.get(node)) else { return j.null() };
    let sample = node.op.sample(SAMPLE);
    j.object(|j| {
        j.key("columns");
        fields(&node.fields, j);
        j.key("rows");
        weighted(sample.iter().map(|(r, w)| (r.as_slice(), *w)), &node.fields, j);
    });
}

/// Runs the query of a view from scratch, to compare with the incremental update.
fn recompute(db: &mut Engine, sql: &str, j: &mut Json) {
    let started = clock();
    let result = db.query(sql);
    let ms = clock().saturating_sub(started) as f64 / 1e6;
    match result {
        Ok(rows) => j.object(|j| {
            j.key("ok").bool(true);
            j.key("ms").number(ms);
            j.key("rows").number(rows.len());
        }),
        Err(e) => error(&e, sql, j),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_from_demo_data_to_inspection() {
        dispatch(6, "3000");
        let sql = "CREATE VIEW u AS SELECT region, SUM(menge * preis) AS umsatz FROM positionen p
            JOIN bestellungen b ON b.id = p.bestellung_id JOIN kunden k ON k.id = b.kunde_id GROUP BY region";
        assert!(dispatch(0, sql).starts_with(r#"{"ok":true"#));
        let reply = dispatch(0, "UPDATE positionen SET menge = menge + 1 WHERE id = 5");
        assert!(reply.contains(r#""changes":1"#) && reply.contains(r#""changed":["positionen","u"]"#), "{reply}");
        let graph = dispatch(3, "u");
        assert!(graph.contains(r#""plus":1,"minus":1"#), "{graph}");
        assert!(dispatch(4, "u\n0\n2").contains("\"rows\":[[\""));
        assert!(
            dispatch(9, "positionen\n5,99999").contains("\"rows\":[[\"5\",")
                && dispatch(9, "positionen\n99999").ends_with("[null]}")
        );
        assert!(
            dispatch(1, "CREATE VIEW a AS SELECT region r FROM u; CREATE VIEW b AS SELECT r FROM a").contains("true")
        );
        assert!(dispatch(5, "u\n0").contains("bestellung_id"));
    }

    #[test]
    fn error_positions_count_utf16_units() {
        dispatch(7, "");
        let reply = dispatch(1, "SELECT 'ä😀' FROM nix");
        assert!(reply.contains(r#""start":18,"end":21"#), "{reply}");
    }
}
