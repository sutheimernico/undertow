//! The database: tables, incrementally maintained views, transactions.

use std::collections::BTreeMap;

use crate::batch::Batch;
use crate::binder::{self, Binder};
use crate::codec::{Row, decode_row, encode};
use crate::error::{Error, Result};
use crate::expr::{Expr, Kind};
use crate::flow::{Flow, Mode, Stats};
use crate::lower::lower;
use crate::optimise::optimise;
use crate::plan::{Field, Query};
use crate::sql::ast::{self, BinOp, Statement};
use crate::sql::parser;
use crate::store::{Index, MAX_ROW};
use crate::types::{Datum, Type, Value, pow10};

/// Rows fed to a new view at a time, so that a first load needs no second copy of the table.
const LOAD_CHUNK: usize = 1 << 16;

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub name: String,
    pub ty: Type,
    pub not_null: bool,
}

pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
    pub primary_key: Vec<usize>,
    /// Key is the primary key, or the whole row for tables without one. The value is the whole row (or empty).
    rows: Index,
    total: i64,
}

pub struct View {
    pub name: String,
    pub sql: String,
    pub query: Query,
    pub flow: Flow,
    rows: i64,
}

enum Relation {
    Table(Box<Table>),
    View(Box<View>),
}

/// Result of one statement.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Done(String),
    /// Rows inserted, updated or deleted.
    Changed(usize),
    Rows {
        fields: Vec<Field>,
        rows: Vec<Vec<Value>>,
    },
    Plan(String),
}

pub struct Engine {
    relations: Vec<Option<Relation>>,
    optimise: bool,
    clock: fn() -> u64,
    /// Changes of the open transaction, already applied to the tables.
    log: Vec<(usize, Vec<u8>, i64)>,
    in_transaction: bool,
    /// Relations whose content changed in the last tick, tables and views.
    changed: Vec<usize>,
    table_deltas: BTreeMap<usize, Batch>,
    ticks: u64,
    /// Time spent looking for the rows of UPDATE and DELETE, over all statements.
    search_nanos: u64,
}

#[cfg(not(target_arch = "wasm32"))]
fn system_clock() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

#[cfg(target_arch = "wasm32")]
fn system_clock() -> u64 {
    0
}

impl Default for Engine {
    fn default() -> Self {
        Engine::new()
    }
}

impl binder::Catalog for Engine {
    fn relation(&self, name: &str) -> Option<binder::Relation> {
        let id = self.find(name)?;
        Some(binder::Relation { id, fields: self.fields(id) })
    }

    fn names(&self) -> Vec<String> {
        self.relations.iter().flatten().map(|r| r.name().to_string()).collect()
    }
}

/// The catalog as it would be after the first statements of a script.
struct Draft<'e> {
    engine: &'e Engine,
    views: Vec<(String, Vec<Field>)>,
}

impl binder::Catalog for Draft<'_> {
    fn relation(&self, name: &str) -> Option<binder::Relation> {
        match self.views.iter().rposition(|(n, _)| n == name) {
            Some(i) => Some(binder::Relation { id: self.engine.relations.len() + i, fields: self.views[i].1.clone() }),
            None => self.engine.relation(name),
        }
    }

    fn names(&self) -> Vec<String> {
        self.views.iter().map(|(n, _)| n.clone()).chain(self.engine.names()).collect()
    }
}

impl Relation {
    fn name(&self) -> &str {
        match self {
            Relation::Table(t) => &t.name,
            Relation::View(v) => &v.name,
        }
    }

    fn len(&self) -> usize {
        match self {
            Relation::Table(t) => t.len(),
            Relation::View(v) => v.len(),
        }
    }
}

impl Table {
    pub fn len(&self) -> usize {
        self.total as usize
    }

    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    pub fn bytes(&self) -> usize {
        self.rows.bytes()
    }

    pub fn fields(&self) -> Vec<Field> {
        self.columns.iter().map(|c| Field { name: c.name.clone(), ty: c.ty }).collect()
    }

    /// Encoded rows with weights, in insertion order until deleted space is reused.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], i64)> {
        let keyed = !self.primary_key.is_empty();
        self.rows.iter().map(move |(key, row, w)| (if keyed { row } else { key }, w))
    }

    /// The encoded row with this primary key.
    pub fn get(&self, key: &[Value]) -> Option<&[u8]> {
        if self.primary_key.is_empty() || key.len() != self.primary_key.len() {
            return None;
        }
        let mut bytes = Vec::new();
        key.iter().for_each(|v| encode(v, &mut bytes));
        self.rows.find(&bytes).and_then(|k| self.rows.rows(k).next()).map(|(row, _)| row)
    }

    fn key(&self, row: &[u8]) -> Vec<u8> {
        let mut ends = Vec::new();
        let row = Row::split(row, &mut ends);
        self.primary_key.iter().flat_map(|i| row.field(*i)).copied().collect()
    }

    fn apply(&mut self, row: &[u8], w: i64) {
        if self.primary_key.is_empty() {
            self.rows.update(row, &[], w);
        } else {
            self.rows.update(&self.key(row), row, w);
        }
        self.total += w;
    }

    /// Number of rows that share the primary key of `row`.
    fn copies(&self, row: &[u8]) -> i64 {
        self.rows.find(&self.key(row)).map_or(0, |k| self.rows.weight(k))
    }

    /// Checks NOT NULL and value ranges, and encodes the row.
    fn encode(&self, values: &[Datum]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        for (value, column) in values.iter().zip(&self.columns) {
            let fits = match (value, column.ty) {
                (Datum::Null, _) if column.not_null => {
                    return Err(Error::runtime(format!("`{}` must not be NULL", column.name)));
                }
                (Datum::Int(v), Type::Int) => i64::try_from(*v).is_ok(),
                (Datum::Int(v), Type::Decimal { precision, .. }) => v.abs() < pow10(precision),
                _ => true,
            };
            if !fits {
                let shown = value.display(column.ty);
                return Err(Error::runtime(format!("{shown} does not fit `{}` ({})", column.name, column.ty.name())));
            }
            encode(value, &mut out);
        }
        // Joined rows add up, so a single stored row may use only part of what the arena can address.
        if out.len() > MAX_ROW / 64 {
            return Err(Error::runtime("A row may hold at most 256 KB"));
        }
        Ok(out)
    }
}

/// Statements after which a transaction cannot simply go on if they fail.
fn is_write(statement: &Statement) -> bool {
    matches!(
        statement,
        Statement::Insert { .. } | Statement::Update { .. } | Statement::Delete { .. } | Statement::Commit
    )
}

fn twice(columns: &[ast::Ident]) -> Result<()> {
    let repeated = columns.iter().enumerate().find(|(i, c)| columns[..*i].iter().any(|d| d.name == c.name));
    repeated.map_or(Ok(()), |(_, c)| Err(Error::bind(format!("Column `{}` is listed twice", c.name), c.span)))
}

impl View {
    pub fn len(&self) -> usize {
        self.rows as usize
    }

    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    pub fn fields(&self) -> &[Field] {
        &self.query.plan.fields[..self.query.visible]
    }

    /// All columns of the maintained result, including sort-only ones.
    pub fn flow_fields(&self) -> Vec<Field> {
        self.query.plan.fields.clone()
    }

    /// Encoded rows with weights, in ORDER BY order if the view has one. Sort-only columns follow the visible ones.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], i64)> {
        self.flow.output().iter()
    }

    /// Decoded visible rows, duplicates repeated.
    pub fn rows(&self) -> Vec<Vec<Value>> {
        let mut out = Vec::new();
        for (row, w) in self.iter() {
            let mut values = decode_row(row);
            values.truncate(self.query.visible);
            out.extend((0..w).map(|_| values.clone()));
        }
        out
    }

    pub fn stats(&self) -> impl Iterator<Item = Stats> + '_ {
        self.flow.nodes.iter().map(|n| n.stats)
    }
}

impl Engine {
    pub fn new() -> Self {
        Engine {
            relations: vec![],
            optimise: true,
            clock: system_clock,
            log: vec![],
            in_transaction: false,
            changed: vec![],
            table_deltas: BTreeMap::new(),
            ticks: 0,
            search_nanos: 0,
        }
    }

    /// Turns the optimiser off, to test that it does not change results.
    pub fn without_optimiser() -> Self {
        Engine { optimise: false, ..Engine::new() }
    }

    pub fn set_clock(&mut self, clock: fn() -> u64) {
        self.clock = clock;
    }

    // --- lookup ---

    fn find(&self, name: &str) -> Option<usize> {
        self.relations.iter().position(|r| r.as_ref().is_some_and(|r| r.name() == name))
    }

    fn fields(&self, id: usize) -> Vec<Field> {
        match &self.relations[id] {
            Some(Relation::Table(t)) => t.fields(),
            Some(Relation::View(v)) => v.fields().to_vec(),
            None => vec![],
        }
    }

    pub fn table(&self, name: &str) -> Option<&Table> {
        match self.relations.get(self.find(name)?)? {
            Some(Relation::Table(t)) => Some(t),
            _ => None,
        }
    }

    pub fn view(&self, name: &str) -> Option<&View> {
        match self.relations.get(self.find(name)?)? {
            Some(Relation::View(v)) => Some(v),
            _ => None,
        }
    }

    pub fn tables(&self) -> impl Iterator<Item = (usize, &Table)> {
        self.relations.iter().enumerate().filter_map(|(i, r)| match r {
            Some(Relation::Table(t)) => Some((i, &**t)),
            _ => None,
        })
    }

    pub fn views(&self) -> impl Iterator<Item = (usize, &View)> {
        self.relations.iter().enumerate().filter_map(|(i, r)| match r {
            Some(Relation::View(v)) => Some((i, &**v)),
            _ => None,
        })
    }

    pub fn relation_name(&self, id: usize) -> &str {
        self.relations.get(id).and_then(Option::as_ref).map_or("", Relation::name)
    }

    /// Relations changed by the last tick.
    pub fn changed(&self) -> &[usize] {
        &self.changed
    }

    /// The last change of a table, if the last tick changed it.
    pub fn table_delta(&self, id: usize) -> Option<&Batch> {
        self.table_deltas.get(&id)
    }

    /// Total time spent finding the rows of UPDATE and DELETE. Without a key in WHERE that is a scan of the table.
    pub fn search_nanos(&self) -> u64 {
        self.search_nanos
    }

    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    /// Rows of all base tables a view depends on, directly or through other views: what a full recomputation reads.
    pub fn base_rows(&self, view: &str) -> usize {
        let mut tables = Vec::new();
        let mut queue: Vec<usize> = self.find(view).into_iter().collect();
        while let Some(id) = queue.pop() {
            match &self.relations[id] {
                Some(Relation::Table(t)) if !tables.iter().any(|(i, _)| *i == id) => tables.push((id, t.len())),
                Some(Relation::View(v)) => queue.extend(&v.flow.relations),
                _ => {}
            }
        }
        tables.iter().map(|(_, n)| n).sum()
    }

    // --- statements ---

    /// Runs a script. Stops at the first error; a write that fails inside a transaction rolls all of it
    /// back and ends it. Statements that are refused (syntax errors, SELECT) leave an open transaction as it is.
    pub fn execute(&mut self, sql: &str) -> Result<Vec<Outcome>> {
        let statements = parser::parse(sql)?;
        let mut out = Vec::new();
        for (statement, span) in statements {
            match self.run(&statement, &sql[span.start..span.end]) {
                Ok(outcome) => out.push(outcome),
                Err(mut e) => {
                    if self.in_transaction && is_write(&statement) {
                        self.rollback();
                        if e.hint.is_none() {
                            e = e.hint("The transaction was rolled back.");
                        }
                    } else if !self.in_transaction {
                        self.rollback();
                    }
                    e.span.get_or_insert(span);
                    return Err(e);
                }
            }
        }
        Ok(out)
    }

    /// Binds a script without running it, for live error checking in an editor. Views may read earlier ones of the script.
    pub fn check(&self, sql: &str) -> Result<()> {
        let mut scope = Draft { engine: self, views: vec![] };
        for (statement, _) in parser::parse(sql)? {
            match statement {
                Statement::Query(q) | Statement::Explain(q) => drop(Binder::new(&scope).bind(&q)?),
                Statement::CreateView { name, columns, query, .. } => {
                    let query = Binder::new(&scope).bind(&query)?;
                    let mut fields = query.plan.fields[..query.visible].to_vec();
                    fields.iter_mut().zip(&columns).for_each(|(f, c)| f.name.clone_from(&c.name));
                    scope.views.push((name.name, fields));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Runs a query from scratch and returns the rows.
    pub fn query(&mut self, sql: &str) -> Result<Vec<Vec<Value>>> {
        match self.execute(sql)?.pop() {
            Some(Outcome::Rows { rows, .. }) => Ok(rows),
            _ => Err(Error::runtime("The statement returns no rows")),
        }
    }

    fn run(&mut self, statement: &Statement, sql: &str) -> Result<Outcome> {
        let transactional = is_write(statement) || matches!(statement, Statement::Begin | Statement::Rollback);
        if self.in_transaction && !transactional {
            // Views show the committed state, tables the open one; mixing them would be misleading.
            return Err(Error::runtime("Only INSERT, UPDATE and DELETE are allowed inside a transaction")
                .hint("COMMIT or ROLLBACK first."));
        }
        match statement {
            Statement::CreateTable { name, columns, primary_key } => self.create_table(name, columns, primary_key),
            Statement::CreateView { name, columns, query, replace } => {
                let old = self.find(&name.name);
                if let Some(id) = old {
                    if !*replace || matches!(self.relations[id], Some(Relation::Table(_))) {
                        return Err(Error::bind(format!("`{}` already exists", name.name), name.span)
                            .hint("Use CREATE OR REPLACE VIEW, or another name."));
                    }
                    self.check_unused(id, name)?;
                }
                let mut view = self.build_view(name.name.clone(), sql.to_string(), query)?;
                if old.is_some_and(|id| view.flow.relations.contains(&id)) {
                    let message = format!("`{}` cannot be replaced by a query that reads it", name.name);
                    return Err(Error::bind(message, name.span).hint("Use another name for the new view."));
                }
                if !columns.is_empty() {
                    twice(columns)?;
                    if columns.len() != view.query.visible {
                        let message = format!("{} column names for {} columns", columns.len(), view.query.visible);
                        return Err(Error::bind(message, name.span));
                    }
                    for (field, column) in view.query.plan.fields.iter_mut().zip(columns) {
                        field.name = column.name.clone();
                    }
                }
                if let Some(id) = old {
                    self.relations[id] = None;
                }
                self.relations.push(Some(Relation::View(Box::new(view))));
                Ok(Outcome::Done(format!("View `{}` is live", name.name)))
            }
            Statement::Drop { name, view, if_exists } => {
                let id =
                    self.find(&name.name).filter(|id| matches!(self.relations[*id], Some(Relation::View(_))) == *view);
                let Some(id) = id else {
                    if *if_exists {
                        return Ok(Outcome::Done(format!("`{}` does not exist", name.name)));
                    }
                    let kind = if *view { "view" } else { "table" };
                    let names = binder::Catalog::names(self);
                    return Err(Error::bind(format!("Unknown {kind} `{}`", name.name), name.span)
                        .suggest(&name.name, names.iter().map(String::as_str)));
                };
                self.check_unused(id, name)?;
                self.relations[id] = None;
                Ok(Outcome::Done(format!("`{}` dropped", name.name)))
            }
            Statement::Insert { table, columns, rows } => {
                let changes = self.plan_insert(table, columns, rows)?;
                self.write(changes)
            }
            Statement::Update { table, set, filter } => {
                let changes = self.search(table, Some(set), filter.as_ref())?;
                self.write(changes)
            }
            Statement::Delete { table, filter } => {
                let changes = self.search(table, None, filter.as_ref())?;
                self.write(changes)
            }
            Statement::Begin => {
                if self.in_transaction {
                    return Err(Error::runtime("A transaction is already open"));
                }
                self.in_transaction = true;
                Ok(Outcome::Done("Transaction open".into()))
            }
            Statement::Commit => {
                if !self.in_transaction {
                    return Err(Error::runtime("There is no open transaction"));
                }
                self.commit()?;
                Ok(Outcome::Done("Committed".into()))
            }
            Statement::Rollback => {
                self.rollback();
                Ok(Outcome::Done("Rolled back".into()))
            }
            Statement::Query(query) => {
                let view = self.build_view(String::new(), String::new(), query)?;
                Ok(Outcome::Rows { fields: view.fields().to_vec(), rows: view.rows() })
            }
            Statement::Explain(query) => Ok(Outcome::Plan(self.plan(query)?.plan.explain())),
        }
    }

    fn check_unused(&self, id: usize, name: &ast::Ident) -> Result<()> {
        match self.views().find(|(_, v)| v.flow.relations.contains(&id)) {
            Some((_, v)) => Err(Error::bind(format!("`{}` is used by view `{}`", name.name, v.name), name.span)
                .hint(format!("Drop `{}` first.", v.name))),
            None => Ok(()),
        }
    }

    fn create_table(&mut self, name: &ast::Ident, defs: &[ast::ColumnDef], keys: &[ast::Ident]) -> Result<Outcome> {
        if self.find(&name.name).is_some() {
            return Err(Error::bind(format!("`{}` already exists", name.name), name.span));
        }
        let mut columns: Vec<Column> = Vec::new();
        for def in defs {
            if columns.iter().any(|c| c.name == def.name.name) {
                return Err(Error::bind(format!("Column `{}` is defined twice", def.name.name), def.name.span));
            }
            columns.push(Column { name: def.name.name.clone(), ty: def.ty, not_null: def.not_null });
        }
        let mut primary_key: Vec<usize> =
            defs.iter().enumerate().filter(|(_, d)| d.primary_key).map(|(i, _)| i).collect();
        for key in keys {
            let i = columns.iter().position(|c| c.name == key.name).ok_or_else(|| {
                Error::bind(format!("Unknown column `{}`", key.name), key.span)
                    .suggest(&key.name, columns.iter().map(|c| c.name.as_str()))
            })?;
            if !primary_key.contains(&i) {
                primary_key.push(i);
            }
        }
        for i in &primary_key {
            columns[*i].not_null = true;
        }
        let table = Table { name: name.name.clone(), columns, primary_key, rows: Index::default(), total: 0 };
        self.relations.push(Some(Relation::Table(Box::new(table))));
        Ok(Outcome::Done(format!("Table `{}` created", name.name)))
    }

    // --- writing ---

    fn table_id(&self, name: &ast::Ident) -> Result<(usize, &Table)> {
        match self.find(&name.name).map(|id| (id, &self.relations[id])) {
            Some((id, Some(Relation::Table(t)))) => Ok((id, t)),
            Some(_) => Err(Error::bind(format!("`{}` is a view and cannot be changed directly", name.name), name.span)
                .hint("Change the tables below it.")),
            None => Err(Error::bind(format!("Unknown table `{}`", name.name), name.span)
                .suggest(&name.name, self.tables().map(|(_, t)| t.name.as_str()))),
        }
    }

    fn plan_insert(&self, name: &ast::Ident, columns: &[ast::Ident], rows: &[Vec<ast::Expr>]) -> Result<Changes> {
        let (id, table) = self.table_id(name)?;
        let targets: Vec<usize> = if columns.is_empty() {
            (0..table.columns.len()).collect()
        } else {
            columns.iter().map(|c| column_index(table, c)).collect::<Result<_>>()?
        };
        twice(columns)?;
        let mut binder = Binder::new(self);
        let mut inserts = Vec::new();
        for row in rows {
            if row.len() != targets.len() {
                let span = row[0].span.to(row[row.len() - 1].span);
                return Err(Error::bind(format!("{} values for {} columns", row.len(), targets.len()), span));
            }
            let mut values = vec![Value::Null; table.columns.len()];
            for (e, target) in row.iter().zip(&targets) {
                let column = &table.columns[*target];
                let bound = binder.bind_row_expr(e, "", &[], "VALUES")?;
                let bound = Binder::assign(bound, column.ty, &column.name, e.span)?;
                values[*target] = bound.eval(Row::split(&[], &mut Vec::new()))?.into_owned();
            }
            inserts.push((table.encode(&values)?, 1));
        }
        let count = inserts.len();
        Ok(Changes { table: id, removes: vec![], inserts, count })
    }

    /// UPDATE if `set` is given, DELETE otherwise.
    fn search(
        &mut self,
        name: &ast::Ident,
        set: Option<&[(ast::Ident, ast::Expr)]>,
        filter: Option<&ast::Expr>,
    ) -> Result<Changes> {
        let started = (self.clock)();
        let changes = self.plan_update(name, set, filter);
        self.search_nanos += (self.clock)().saturating_sub(started);
        changes
    }

    fn plan_update(
        &self,
        name: &ast::Ident,
        set: Option<&[(ast::Ident, ast::Expr)]>,
        filter: Option<&ast::Expr>,
    ) -> Result<Changes> {
        let (id, table) = self.table_id(name)?;
        let fields = table.fields();
        let mut binder = Binder::new(self);
        let filter = filter.map(|f| binder.bind_condition(f, &table.name, &fields)).transpose()?;
        let mut assignments = Vec::new();
        for (column, e) in set.unwrap_or_default() {
            let i = column_index(table, column)?;
            let bound = binder.bind_row_expr(e, &table.name, &fields, "SET")?;
            assignments.push((i, Binder::assign(bound, table.columns[i].ty, &column.name, e.span)?));
        }
        let mut changes = Changes { table: id, removes: vec![], inserts: vec![], count: 0 };
        let mut ends = Vec::new();
        let mut visit = |bytes: &[u8], w: i64| -> Result<()> {
            let row = Row::split(bytes, &mut ends);
            if let Some(f) = &filter
                && !f.eval_true(row)?
            {
                return Ok(());
            }
            changes.count += w as usize;
            changes.removes.push((bytes.to_vec(), w));
            if set.is_some() {
                let mut values: Vec<Datum> = (0..row.len()).map(|i| row.get(i)).collect();
                for (i, e) in &assignments {
                    values[*i] = e.eval(row)?;
                }
                changes.inserts.push((table.encode(&values)?, w));
            }
            Ok(())
        };
        match filter.as_ref().and_then(|f| key_lookup(table, f)) {
            Some(key) => {
                if let Some(k) = table.rows.find(&key) {
                    for (row, w) in table.rows.rows(k) {
                        visit(row, w)?;
                    }
                }
            }
            None => {
                for (row, w) in table.iter() {
                    visit(row, w)?;
                }
            }
        }
        Ok(changes)
    }

    fn write(&mut self, changes: Changes) -> Result<Outcome> {
        let count = changes.count;
        self.apply(changes)?;
        if !self.in_transaction {
            self.commit()?;
        }
        Ok(Outcome::Changed(count))
    }

    /// Applies a statement to its table. Keys are checked once all rows are in place, so `SET id = id + 1` works.
    fn apply(&mut self, changes: Changes) -> Result<()> {
        let Some(Relation::Table(table)) = &mut self.relations[changes.table] else {
            unreachable!("planned on a table")
        };
        for (row, w) in &changes.removes {
            table.apply(row, -w);
        }
        for (row, w) in &changes.inserts {
            table.apply(row, *w);
        }
        let id = changes.table;
        let duplicate = if table.primary_key.is_empty() {
            None
        } else {
            changes.inserts.iter().find(|(row, _)| table.copies(row) > 1).map(|(row, _)| {
                let values = decode_row(row);
                let key: Vec<String> = table
                    .primary_key
                    .iter()
                    .map(|i| format!("{} = {}", table.columns[*i].name, values[*i].display(table.columns[*i].ty)))
                    .collect();
                format!("`{}` already has a row with {}", table.name, key.join(", "))
            })
        };
        self.log.extend(changes.removes.into_iter().map(|(row, w)| (id, row, -w)));
        self.log.extend(changes.inserts.into_iter().map(|(row, w)| (id, row, w)));
        match duplicate {
            Some(message) => Err(Error::runtime(message)),
            None => Ok(()),
        }
    }

    /// Bulk path for loaders and benchmarks: rows must already match the table's columns.
    pub fn insert(&mut self, table: &str, rows: &[Vec<Value>]) -> Result<()> {
        let id = self.find(table).ok_or_else(|| Error::runtime(format!("Unknown table `{table}`")))?;
        let Some(Relation::Table(t)) = &self.relations[id] else {
            return Err(Error::runtime(format!("`{table}` is a view")));
        };
        let inserts = rows.iter().map(|r| Ok((t.encode(r)?, 1))).collect::<Result<Vec<_>>>()?;
        let count = inserts.len();
        let result = self.write(Changes { table: id, removes: vec![], inserts, count });
        if result.is_err() {
            self.rollback();
        }
        result.map(|_| ())
    }

    /// Undoes the open transaction. The log lists every table change, so it is replayed backwards.
    fn rollback(&mut self) {
        for (id, row, w) in std::mem::take(&mut self.log).into_iter().rev() {
            if let Some(Relation::Table(t)) = &mut self.relations[id] {
                t.apply(&row, -w);
            }
        }
        self.in_transaction = false;
    }

    /// Pushes the net change of the transaction through all affected views. All of them commit, or none.
    fn commit(&mut self) -> Result<()> {
        let mut deltas: BTreeMap<usize, Batch> = BTreeMap::new();
        for (id, row, w) in &self.log {
            deltas.entry(*id).or_default().push(row, *w);
        }
        deltas.values_mut().for_each(Batch::consolidate);
        deltas.retain(|_, b| !b.is_empty());
        let empty = Batch::default();
        let mut changed: Vec<usize> = deltas.keys().copied().collect();
        let mut stepped: Vec<usize> = Vec::new();
        // Deltas of views with sort-only columns, without those columns.
        let mut visible: BTreeMap<usize, Batch> = BTreeMap::new();
        let mut result = Ok(());
        // Views only read relations with a smaller id, so ascending order is a topological order.
        for id in 0..self.relations.len() {
            let (before, rest) = self.relations.split_at_mut(id);
            let Some(Relation::View(view)) = &mut rest[0] else { continue };
            if !view.flow.relations.iter().any(|r| changed.contains(r)) {
                continue;
            }
            let sources: Vec<&Batch> = view
                .flow
                .relations
                .iter()
                .map(|r| match &before[*r] {
                    _ if !changed.contains(r) => &empty,
                    Some(Relation::View(v)) => visible.get(r).unwrap_or_else(|| v.flow.delta()),
                    _ => deltas.get(r).unwrap_or(&empty),
                })
                .collect();
            stepped.push(id);
            result = view.flow.step(&sources, Mode::Live, self.clock);
            if result.is_err() {
                break;
            }
            if !view.flow.delta().is_empty() {
                changed.push(id);
                if view.query.visible < view.query.plan.width() {
                    let mut ends = Vec::new();
                    let mut stripped = Batch::default();
                    for (row, w) in view.flow.delta().iter() {
                        stripped.push(Row::split(row, &mut ends).prefix(view.query.visible), w);
                    }
                    stripped.consolidate();
                    visible.insert(id, stripped);
                }
            }
        }
        for id in &stepped {
            let Some(Relation::View(view)) = &mut self.relations[*id] else { continue };
            if result.is_ok() {
                view.rows += view.flow.delta().iter().map(|(_, w)| w).sum::<i64>();
                view.flow.commit();
            } else {
                view.flow.abort();
            }
        }
        result?;
        self.log.clear();
        self.in_transaction = false;
        self.changed = changed;
        self.changed.extend(stepped);
        self.changed.sort_unstable();
        self.changed.dedup();
        self.table_deltas = deltas;
        self.ticks += 1;
        Ok(())
    }

    // --- views ---

    fn plan(&self, query: &ast::Query) -> Result<Query> {
        let bound = Binder::new(self).bind(query)?;
        Ok(if self.optimise { optimise(bound) } else { bound })
    }

    /// Plans a query and loads the current table contents through its dataflow.
    fn build_view(&self, name: String, sql: String, query: &ast::Query) -> Result<View> {
        let query = self.plan(query)?;
        let mut flow = lower(&query);
        // Small relations first: the large one then streams past finished indexes.
        let mut sources: Vec<usize> = (0..flow.relations.len()).collect();
        let size = |i: usize| self.relations[flow.relations[i]].as_ref().map_or(0, Relation::len);
        sources.sort_by_key(|i| size(*i));
        for i in sources {
            let relation = &self.relations[flow.relations[i]];
            let mut chunk = Batch::default();
            let mut feed = |row: &[u8], w: i64, flow: &mut Flow| -> Result<()> {
                chunk.push(row, w);
                if chunk.len() == LOAD_CHUNK {
                    self.feed(flow, i, &chunk, Mode::Absorb)?;
                    chunk.clear();
                }
                Ok(())
            };
            match relation {
                Some(Relation::Table(t)) => t.iter().try_for_each(|(row, w)| feed(row, w, &mut flow))?,
                Some(Relation::View(v)) => {
                    // Hide sort-only columns of the view below.
                    let mut ends = Vec::new();
                    for (row, w) in v.iter() {
                        feed(Row::split(row, &mut ends).prefix(v.query.visible), w, &mut flow)?;
                    }
                }
                None => {}
            }
            if !chunk.is_empty() {
                self.feed(&mut flow, i, &chunk, Mode::Absorb)?;
            }
        }
        self.feed(&mut flow, 0, &Batch::default(), Mode::Flush)?;
        for node in &mut flow.nodes {
            node.out = Batch::default();
            node.stats = Stats::default();
        }
        let rows = flow.output().iter().map(|(_, w)| w).sum();
        Ok(View { name, sql, query, flow, rows })
    }

    /// Runs one load step in which only relation `i` delivers rows.
    fn feed(&self, flow: &mut Flow, i: usize, batch: &Batch, mode: Mode) -> Result<()> {
        let empty = Batch::default();
        let sources: Vec<&Batch> = (0..flow.relations.len()).map(|j| if i == j { batch } else { &empty }).collect();
        flow.step(&sources, mode, self.clock)?;
        flow.commit();
        Ok(())
    }
}

struct Changes {
    table: usize,
    removes: Vec<(Vec<u8>, i64)>,
    inserts: Vec<(Vec<u8>, i64)>,
    count: usize,
}

fn column_index(table: &Table, name: &ast::Ident) -> Result<usize> {
    table.columns.iter().position(|c| c.name == name.name).ok_or_else(|| {
        Error::bind(format!("`{}` has no column `{}`", table.name, name.name), name.span)
            .suggest(&name.name, table.columns.iter().map(|c| c.name.as_str()))
    })
}

/// The encoded primary key if the filter pins every key column to a constant. The filter still runs on the hit.
fn key_lookup(table: &Table, filter: &Expr) -> Option<Vec<u8>> {
    if table.primary_key.is_empty() {
        return None;
    }
    let conjuncts = filter.clone().conjuncts();
    let mut key = Vec::new();
    for column in &table.primary_key {
        let value = conjuncts.iter().find_map(|c| match &c.kind {
            Kind::Binary(BinOp::Eq, a, b) => match (&a.kind, &b.kind) {
                (Kind::Column(i), Kind::Literal(v)) | (Kind::Literal(v), Kind::Column(i)) if i == column => Some(v),
                _ => None,
            },
            _ => None,
        })?;
        encode(value, &mut key);
    }
    Some(key)
}
