//! Random schemas, data, queries and change scripts in the SQL subset both engines agree on.

use crate::choices::Choices;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    Int,
    Decimal,
    Text,
    Date,
    Bool,
}

const TYPES: [Ty; 5] = [Ty::Int, Ty::Text, Ty::Decimal, Ty::Date, Ty::Bool];

impl Ty {
    fn sql(self) -> &'static str {
        match self {
            Ty::Int => "BIGINT",
            Ty::Decimal => "DECIMAL(18,2)",
            Ty::Text => "TEXT",
            Ty::Date => "DATE",
            Ty::Bool => "BOOLEAN",
        }
    }
}

pub struct Case {
    /// DDL and first rows. The same text runs in both engines.
    pub setup: Vec<String>,
    /// Lower views that the query may read.
    pub views: Vec<String>,
    pub query: String,
    /// Transactions.
    pub steps: Vec<Vec<String>>,
    /// The query orders by all of its columns, so sequences are compared, not multisets.
    pub ordered: bool,
}

struct Table {
    name: String,
    columns: Vec<Ty>,
    /// c0 is unique and never NULL.
    keyed: bool,
    next: usize,
}

/// A column that can be referenced: SQL text and type.
type Column = (String, Ty);

struct Relation {
    sql: String,
    columns: Vec<Column>,
    /// Rough number of rows. Views over cross joins of views would otherwise grow without bound.
    size: usize,
}

/// Rows assumed for a table, and the most any join may be expected to produce.
const TABLE: usize = 30;
const MOST: usize = 2500;

pub struct Generator<'c> {
    c: &'c mut Choices,
    tables: Vec<Table>,
    /// Views already defined, with column types.
    views: Vec<(String, Vec<Ty>, usize)>,
    /// Estimated size of the query generated last.
    size: usize,
    aliases: usize,
}

const WORDS: [&str; 7] = ["a", "b", "ab", "", "B", "ä", "x_y%"];

pub fn case(c: &mut Choices) -> Case {
    let mut g = Generator { c, tables: vec![], views: vec![], size: 0, aliases: 0 };
    let mut setup = Vec::new();
    for t in 0..1 + g.c.below(3) {
        let keyed = g.c.chance(50);
        let mut columns: Vec<Ty> = (0..1 + g.c.below(4)).map(|_| *g.c.pick(&TYPES)).collect();
        if keyed {
            columns.insert(0, Ty::Int);
        }
        let list: Vec<String> = columns.iter().enumerate().map(|(i, t)| format!("c{i} {}", t.sql())).collect();
        setup.push(format!("CREATE TABLE t{t} ({})", list.join(", ")));
        g.tables.push(Table { name: format!("t{t}"), columns, keyed, next: 0 });
    }
    for t in 0..g.tables.len() {
        let rows = if g.c.chance(8) { 0 } else { 3 + g.c.below(12) };
        if rows > 0 {
            setup.push(g.insert(t, rows));
        }
    }
    let mut views = Vec::new();
    for v in 0..g.c.below(3) {
        let depth = g.c.below(2);
        let (sql, types) = g.query(depth, false);
        views.push(format!("CREATE VIEW v{v} AS {sql}"));
        let size = g.size;
        g.views.push((format!("v{v}"), types, size));
    }
    let depth = g.c.below(3);
    let (mut query, types) = g.query(depth, true);
    let ordered = g.c.chance(20) && !query.contains("\u{1}");
    if ordered {
        let keys: Vec<String> = (0..types.len()).map(|i| format!("{}{}", i + 1, g.direction())).collect();
        query = format!("SELECT * FROM ({query}) z ORDER BY {}", keys.join(", "));
    }
    let query = query.replace('\u{1}', "");
    let steps = (0..1 + g.c.below(7)).map(|_| g.transaction()).collect();
    Case { setup, views, query, steps, ordered }
}

impl Generator<'_> {
    // --- data ---

    fn literal(&mut self, ty: Ty) -> String {
        match ty {
            Ty::Int => (self.c.below(7) as i64 - self.c.below(3) as i64).to_string(),
            Ty::Decimal => {
                let v = self.c.below(500) as i64 - self.c.below(200) as i64;
                // Few distinct values make groups, joins and ties likely.
                let v = if self.c.chance(70) { v / 100 * 100 } else { v };
                format!("{}{}.{:02}", if v < 0 { "-" } else { "" }, v.abs() / 100, v.abs() % 100)
            }
            Ty::Text => format!("'{}'", self.c.pick(&WORDS)),
            Ty::Date => format!("DATE '2024-{:02}-{:02}'", 1 + self.c.below(3), [1, 15, 29][self.c.below(3)])
                .replace("02-29", "02-28"),
            Ty::Bool => ["true", "false"][self.c.below(2)].into(),
        }
    }

    fn value(&mut self, ty: Ty) -> String {
        match (self.c.below(100), ty) {
            (0..18, _) => "NULL".into(),
            // Big, but sums of squares still fit BIGINT and DECIMAL(18,2). DuckDB never evaluates an unused view, so an
            // overflow in one would look like a difference.
            (18..21, Ty::Int) => ["500000000", "-500000000", "65536"][self.c.below(3)].into(),
            (18..21, Ty::Decimal) => ["9999999.99", "-9999999.99"][self.c.below(2)].into(),
            _ => self.literal(ty),
        }
    }

    fn insert(&mut self, t: usize, rows: usize) -> String {
        let mut out = Vec::new();
        for _ in 0..rows {
            let columns = self.tables[t].columns.clone();
            let mut values: Vec<String> = columns.iter().map(|ty| self.value(*ty)).collect();
            if self.tables[t].keyed {
                values[0] = self.tables[t].next.to_string();
                self.tables[t].next += 1;
            }
            out.push(format!("({})", values.join(", ")));
        }
        format!("INSERT INTO {} VALUES {}", self.tables[t].name, out.join(", "))
    }

    fn transaction(&mut self) -> Vec<String> {
        (0..1 + self.c.below(3)).map(|_| self.change()).collect()
    }

    fn change(&mut self) -> String {
        let t = self.c.below(self.tables.len());
        let columns: Vec<Column> =
            self.tables[t].columns.iter().enumerate().map(|(i, ty)| (format!("c{i}"), *ty)).collect();
        let name = self.tables[t].name.clone();
        let first = usize::from(self.tables[t].keyed);
        match self.c.below(24) {
            0..13 => {
                let rows = 1 + self.c.below(4);
                self.insert(t, rows)
            }
            13..18 => {
                // Mostly by key: a broad condition empties the table and later transactions test nothing.
                let filter = if self.c.chance(75) {
                    format!("c0 = {}", self.key_literal(&columns))
                } else {
                    self.filter(&columns)
                };
                format!("DELETE FROM {name} WHERE {filter}")
            }
            // Keys move too. The offset keeps them unique, see `keyed` in main.rs.
            18 if first == 1 => format!("UPDATE {name} SET c0 = c0 + 1000 WHERE c0 = {}", self.key_literal(&columns)),
            18..23 => {
                let i = first + self.c.below(columns.len() - first);
                let value =
                    if self.c.chance(40) { self.expr(columns[i].1, &columns, 1) } else { self.value(columns[i].1) };
                let filter = self.filter(&columns);
                format!("UPDATE {name} SET c{i} = {value} WHERE {filter}")
            }
            _ if self.c.chance(40) => format!("DELETE FROM {name}"),
            _ => self.insert(t, 6),
        }
    }

    fn filter(&mut self, columns: &[Column]) -> String {
        if self.c.chance(50) { format!("c0 = {}", self.key_literal(columns)) } else { self.condition(columns, 1) }
    }

    fn key_literal(&mut self, columns: &[Column]) -> String {
        if columns[0].1 == Ty::Int { self.c.below(12).to_string() } else { self.literal(columns[0].1) }
    }

    // --- expressions ---

    fn column(&mut self, ty: Ty, columns: &[Column]) -> Option<String> {
        let fits: Vec<&Column> = columns.iter().filter(|c| c.1 == ty).collect();
        if fits.is_empty() { None } else { Some(self.c.pick(&fits).0.clone()) }
    }

    /// An expression of the given type. Results stay in a range where DuckDB's narrower types cannot overflow.
    fn expr(&mut self, ty: Ty, columns: &[Column], depth: usize) -> String {
        if depth == 0 || self.c.below(3) == 0 {
            return match self.column(ty, columns) {
                Some(c) if !self.c.chance(8) => c,
                _ => self.literal(ty),
            };
        }
        let d = depth - 1;
        match self.c.below(4) {
            0 => {
                let (a, b) = (self.expr(ty, columns, d), self.expr(ty, columns, d));
                format!("COALESCE({a}, {b})")
            }
            1 => {
                let when = self.condition(columns, d);
                let (a, b) = (self.expr(ty, columns, d), self.expr(ty, columns, d));
                let otherwise = if self.c.chance(30) { String::new() } else { format!(" ELSE {b}") };
                format!("CASE WHEN {when} THEN {a}{otherwise} END")
            }
            2 => {
                let (a, b) = (self.expr(ty, columns, d), self.expr(ty, columns, d));
                format!("NULLIF({a}, {b})")
            }
            _ => match ty {
                Ty::Int => match self.c.below(7) {
                    0 => self.arithmetic(ty, columns, d),
                    1 => format!("LENGTH({})", self.expr(Ty::Text, columns, d)),
                    2 => format!("YEAR({})", self.expr(Ty::Date, columns, d)),
                    3 => format!("MONTH({})", self.expr(Ty::Date, columns, d)),
                    4 => format!("ABS({})", self.expr(Ty::Int, columns, d)),
                    5 => {
                        let op = *self.c.pick(&["%", "//"]);
                        let divisor = 1 + self.c.below(4);
                        format!("({} {op} {divisor})", self.expr(Ty::Int, columns, d))
                    }
                    _ => format!("CAST({} AS BIGINT)", self.expr(Ty::Decimal, columns, d)),
                },
                Ty::Decimal => match self.c.below(4) {
                    0 => self.arithmetic(ty, columns, d),
                    1 => format!("CAST({} AS DECIMAL(18,2))", self.expr(Ty::Int, columns, d)),
                    2 => {
                        let (a, b) = (self.expr(Ty::Decimal, columns, 0), self.expr(Ty::Decimal, columns, 0));
                        format!("CAST({a} * {b} AS DECIMAL(18,2))")
                    }
                    _ => format!("CAST(ROUND({}, 1) AS DECIMAL(18,2))", self.expr(Ty::Decimal, columns, d)),
                },
                Ty::Text => match self.c.below(4) {
                    0 => format!("UPPER({})", self.expr(Ty::Text, columns, d)),
                    1 => format!("({} || {})", self.expr(Ty::Text, columns, d), self.expr(Ty::Text, columns, d)),
                    2 => format!(
                        "SUBSTR({}, {}, {})",
                        self.expr(Ty::Text, columns, d),
                        1 + self.c.below(2),
                        self.c.below(3)
                    ),
                    _ => format!("CAST({} AS TEXT)", self.expr(Ty::Int, columns, d)),
                },
                Ty::Date => format!("CAST({} + {} AS DATE)", self.expr(Ty::Date, columns, d), self.c.below(40)),
                Ty::Bool => self.condition(columns, d),
            },
        }
    }

    fn arithmetic(&mut self, ty: Ty, columns: &[Column], depth: usize) -> String {
        let op = *self.c.pick(&["+", "-"]);
        let e = format!("{} {op} {}", self.expr(ty, columns, depth), self.expr(ty, columns, depth));
        if ty == Ty::Decimal { format!("CAST({e} AS DECIMAL(18,2))") } else { format!("({e})") }
    }

    /// A condition that most rows pass. Stacked random conditions leave nothing over, and empty results prove little.
    fn loose(&mut self, columns: &[Column]) -> String {
        let condition = self.condition(columns, 1);
        if self.c.chance(25) {
            return condition;
        }
        let (name, ty) = self.c.pick(columns).clone();
        match self.c.below(3) {
            0 => format!("({condition} OR {name} IS NOT NULL)"),
            1 => format!("({condition} OR {name} <> {})", self.literal(ty)),
            _ => format!("({condition} IS NOT TRUE)"),
        }
    }

    /// Two sides of a comparison: usually a column first, and never the same text twice (`c1 < c1` tests nothing).
    fn sides(&mut self, ty: Ty, columns: &[Column], depth: usize) -> (String, String) {
        let left = self.operand(ty, columns, depth);
        let right = if self.c.chance(45) { self.literal(ty) } else { self.expr(ty, columns, depth) };
        if left == right { (left, self.literal(ty)) } else { (left, right) }
    }

    fn operand(&mut self, ty: Ty, columns: &[Column], depth: usize) -> String {
        match self.column(ty, columns) {
            Some(c) if self.c.chance(75) => c,
            _ => self.expr(ty, columns, depth),
        }
    }

    fn condition(&mut self, columns: &[Column], depth: usize) -> String {
        let ty = match self.c.pick(columns).1 {
            Ty::Bool => Ty::Int,
            ty => ty,
        };
        let d = depth.saturating_sub(1);
        if depth > 0 {
            match self.c.below(9) {
                0..5 => {}
                5 => return format!("({} AND {})", self.condition(columns, d), self.condition(columns, d)),
                6 => return format!("({} OR {})", self.condition(columns, d), self.condition(columns, d)),
                7 => return format!("(NOT {})", self.condition(columns, d)),
                _ => {
                    let (a, b) = self.sides(ty, columns, d);
                    return format!("({a} IS NOT DISTINCT FROM {b})");
                }
            }
        }
        match self.c.below(7) {
            0..3 => {
                let op = *self.c.pick(&["=", "<>", "<", "<=", ">", ">="]);
                let (a, b) = self.sides(ty, columns, d);
                format!("({a} {op} {b})")
            }
            3 => format!("({} IS NULL)", self.operand(ty, columns, d)),
            4 => format!("({} IS NOT NULL)", self.operand(ty, columns, d)),
            5 => {
                let not = if self.c.chance(30) { "NOT " } else { "" };
                let items: Vec<String> = (0..1 + self.c.below(3)).map(|_| self.value(ty)).collect();
                format!("({} {not}IN ({}))", self.operand(ty, columns, d), items.join(", "))
            }
            _ if ty == Ty::Text => {
                let pattern = *self.c.pick(&["%", "a%", "%b", "_", "%_y%"]);
                format!("({} LIKE '{pattern}')", self.operand(ty, columns, d))
            }
            _ => format!(
                "({} BETWEEN {} AND {})",
                self.operand(ty, columns, d),
                self.literal(ty),
                self.expr(ty, columns, d)
            ),
        }
    }

    // --- relations ---

    fn alias(&mut self) -> String {
        self.aliases += 1;
        format!("r{}", self.aliases)
    }

    fn base(&mut self, depth: usize) -> Relation {
        let alias = self.alias();
        let named = |types: &[Ty], alias: &str| {
            types.iter().enumerate().map(|(i, ty)| (format!("{alias}.c{i}"), *ty)).collect::<Vec<_>>()
        };
        if depth > 0 && self.c.chance(40) {
            let (sql, types) = self.query(depth - 1, false);
            return Relation { sql: format!("({sql}) {alias}"), columns: named(&types, &alias), size: self.size };
        }
        let i = self.c.below(self.tables.len() + self.views.len());
        let (name, types, size) = match self.tables.get(i) {
            Some(t) => (t.name.clone(), t.columns.clone(), TABLE),
            None => self.views[i - self.tables.len()].clone(),
        };
        Relation { sql: format!("{name} {alias}"), columns: named(&types, &alias), size }
    }

    fn relation(&mut self, depth: usize) -> Relation {
        let mut left = self.base(depth);
        for _ in 0..[0, 0, 1, 1, 2][self.c.below(5)] {
            let right = self.base(depth);
            let kind = *self.c.pick(&["JOIN", "LEFT JOIN", "RIGHT JOIN", "FULL JOIN", "CROSS"]);
            let both: Vec<Column> = left.columns.iter().chain(&right.columns).cloned().collect();
            let product = left.size * right.size;
            if product / 5 > MOST {
                break;
            }
            if kind == "CROSS" && product <= MOST {
                left = Relation { sql: format!("{}, {}", left.sql, right.sql), columns: both, size: product };
                // A comma binds looser than JOIN, so nothing may follow it.
                break;
            }
            let mut on = Vec::new();
            for _ in 0..1 + usize::from(self.c.chance(20)) {
                if let Some(equal) = self.equality(&left.columns, &right.columns) {
                    on.push(equal);
                }
            }
            if on.is_empty() && product > MOST {
                break;
            }
            // Few distinct values: an equality keeps about a fifth of all pairs.
            let size = if on.is_empty() { product } else { (product / 5).max(left.size + right.size) };
            let kind = if kind == "CROSS" { "JOIN" } else { kind };
            // DuckDB only supports FULL JOIN on equalities.
            if on.is_empty() && kind == "FULL JOIN" {
                on.push("1 = 1".into());
            } else if on.is_empty() || (kind != "FULL JOIN" && self.c.chance(30)) {
                on.push(self.loose(&both));
            }
            left = Relation {
                sql: format!("{} {kind} {} ON {}", left.sql, right.sql, on.join(" AND ")),
                columns: both,
                size,
            };
        }
        left
    }

    fn equality(&mut self, left: &[Column], right: &[Column]) -> Option<String> {
        let l = self.c.pick(left).clone();
        let r = self.column(l.1, right)?;
        let (a, b) = if self.c.chance(20) { (r, l.0) } else { (l.0, r) };
        // Occasionally a computed key.
        let a = if l.1 == Ty::Int && self.c.chance(15) { format!("{a} + 1") } else { a };
        Some(format!("{a} = {b}"))
    }

    fn where_clause(&mut self, columns: &[Column]) -> String {
        let mut parts = Vec::new();
        for _ in 0..[0, 0, 0, 1, 1, 2][self.c.below(6)] {
            parts.push(self.loose(columns));
        }
        if self.c.chance(10) {
            parts.push(self.subquery_condition(columns));
        }
        if self.c.chance(5) {
            let table = self
                .c
                .pick(&self.tables.iter().map(|t| (t.name.clone(), t.columns.clone())).collect::<Vec<_>>())
                .clone();
            if table.1[0] == Ty::Int
                && let Some(c) = self.column(Ty::Int, columns)
            {
                parts.push(format!("{c} <= (SELECT MAX(c0) FROM {})", table.0));
            }
        }
        if parts.is_empty() { String::new() } else { format!(" WHERE {}", parts.join(" AND ")) }
    }

    fn subquery_condition(&mut self, columns: &[Column]) -> String {
        let inner = self.base(0);
        let not = if self.c.chance(40) { "NOT " } else { "" };
        let Some(equal) = self.equality(&inner.columns, columns) else {
            let filter = self.condition(&inner.columns, 1);
            return format!("{not}EXISTS (SELECT 1 FROM {} WHERE {filter})", inner.sql);
        };
        match self.c.below(3) {
            0 => format!("{not}EXISTS (SELECT 1 FROM {} WHERE {equal})", inner.sql),
            1 => {
                let both: Vec<Column> = inner.columns.iter().chain(columns).cloned().collect();
                let extra = self.condition(&both, 1);
                format!("{not}EXISTS (SELECT * FROM {} WHERE {equal} AND {extra})", inner.sql)
            }
            _ => {
                let c = self.c.pick(&inner.columns).clone();
                let value = self.expr(c.1, columns, 1);
                format!("{value} IN (SELECT {} FROM {})", c.0, inner.sql)
            }
        }
    }

    // --- queries ---

    /// Columns are always named c0, c1, …. `top` allows DOUBLE results, whose last bits may differ between engines and
    /// must therefore not feed further comparisons.
    fn query(&mut self, depth: usize, top: bool) -> (String, Vec<Ty>) {
        match self.c.below(12) {
            0..3 => {
                let types: Vec<Ty> = (0..1 + self.c.below(3)).map(|_| *self.c.pick(&TYPES)).collect();
                let distinct = self.c.chance(20);
                (self.select(&types, depth, distinct), types)
            }
            3..7 => self.aggregate(depth, top),
            7..9 => {
                let types: Vec<Ty> = (0..1 + self.c.below(2)).map(|_| *self.c.pick(&TYPES)).collect();
                let op = *self.c.pick(&["UNION ALL", "UNION", "EXCEPT", "EXCEPT ALL", "INTERSECT", "INTERSECT ALL"]);
                let (a, b) = if self.c.chance(70) {
                    // Both sides read the same rows, so that they overlap without being equal.
                    let r = self.relation(depth);
                    let items = self.items(&types, &r.columns);
                    let (first, second) = (self.where_clause(&r.columns), self.where_clause(&r.columns));
                    self.size = 2 * r.size;
                    // Aliases only have to be unique within one side.
                    (format!("SELECT {items} FROM {}{first}", r.sql), format!("SELECT {items} FROM {}{second}", r.sql))
                } else {
                    let a = self.select(&types, depth, false);
                    let first = self.size;
                    let b = self.select(&types, depth, false);
                    self.size += first;
                    (a, b)
                };
                (format!("{a} {op} {b}"), types)
            }
            9 => {
                let types: Vec<Ty> = (0..1 + self.c.below(3)).map(|_| *self.c.pick(&TYPES)).collect();
                let inner = self.select(&types, depth, false);
                let first = self.c.below(types.len());
                let mut keys = vec![format!("{}{}", first + 1, self.direction())];
                keys.extend((0..types.len()).filter(|i| *i != first).map(|i| (i + 1).to_string()));
                let limit = if self.c.chance(5) { 0 } else { 1 + self.c.below(6) };
                let offset = if self.c.chance(30) { format!(" OFFSET {}", self.c.below(4)) } else { String::new() };
                self.size = limit;
                // Wrapped, so that it can be used anywhere a SELECT can.
                (format!("SELECT * FROM ({inner} ORDER BY {} LIMIT {limit}{offset}) y", keys.join(", ")), types)
            }
            _ => self.window(depth),
        }
    }

    fn direction(&mut self) -> &'static str {
        self.c.pick(&["", " DESC", " NULLS FIRST", " DESC NULLS FIRST", " DESC NULLS LAST"])
    }

    fn select(&mut self, types: &[Ty], depth: usize, distinct: bool) -> String {
        let r = self.relation(depth);
        let items = self.items(types, &r.columns);
        let filter = self.where_clause(&r.columns);
        self.size = r.size;
        format!("SELECT {}{items} FROM {}{filter}", if distinct { "DISTINCT " } else { "" }, r.sql)
    }

    fn items(&mut self, types: &[Ty], columns: &[Column]) -> String {
        let items: Vec<String> =
            types.iter().enumerate().map(|(i, ty)| format!("{} AS c{i}", self.expr(*ty, columns, 1))).collect();
        items.join(", ")
    }

    fn aggregate(&mut self, depth: usize, top: bool) -> (String, Vec<Ty>) {
        let r = self.relation(depth);
        let (mut items, mut types, mut groups) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..self.c.below(3) {
            let ty = *self.c.pick(&TYPES);
            let e = match self.column(ty, &r.columns) {
                Some(_) if self.c.chance(20) => self.expr(ty, &r.columns, 1),
                Some(c) => c,
                None => continue,
            };
            // A constant in GROUP BY reads as a column number.
            if !r.columns.iter().any(|c| e.contains(&c.0)) {
                continue;
            }
            items.push(e.clone());
            types.push(ty);
            groups.push(e);
        }
        for _ in 0..1 + self.c.below(3) {
            let (e, ty) = self.aggregate_call(&r.columns, top);
            items.push(e);
            types.push(ty);
        }
        let list: Vec<String> = items.iter().enumerate().map(|(i, e)| format!("{e} AS c{i}")).collect();
        let filter = self.where_clause(&r.columns);
        let mut sql = format!("SELECT {} FROM {}{filter}", list.join(", "), r.sql);
        if !groups.is_empty() {
            sql += &format!(" GROUP BY {}", groups.join(", "));
        }
        if self.c.chance(25) {
            let (e, ty) = self.aggregate_call(&r.columns, false);
            let op = *self.c.pick(&["IS DISTINCT FROM", "IS DISTINCT FROM", ">", "<", "="]);
            sql += &format!(" HAVING {e} {op} {}", self.literal(ty));
        }
        self.size = if groups.is_empty() { 1 } else { r.size.min(TABLE) };
        (sql, types)
    }

    fn aggregate_call(&mut self, columns: &[Column], top: bool) -> (String, Ty) {
        let filter =
            if self.c.chance(15) { format!(" FILTER (WHERE {})", self.condition(columns, 1)) } else { String::new() };
        let distinct = if self.c.chance(25) { "DISTINCT " } else { "" };
        let ty = self.c.pick(columns).1;
        let number = if self.c.chance(50) { Ty::Int } else { Ty::Decimal };
        match self.c.below(if top { 7 } else { 6 }) {
            0 => (format!("COUNT(*){filter}"), Ty::Int),
            1 => (format!("COUNT({distinct}{}){filter}", self.expr(ty, columns, 1)), Ty::Int),
            2 | 3 => {
                (format!("CAST(SUM({distinct}{}){filter} AS {})", self.expr(number, columns, 1), number.sql()), number)
            }
            4 => (format!("MIN({}){filter}", self.expr(ty, columns, 1)), ty),
            5 => (format!("MAX({}){filter}", self.expr(ty, columns, 1)), ty),
            // The marker forbids a final ORDER BY over this inexact column.
            _ => (format!("\u{1}AVG({distinct}{}){filter}", self.expr(number, columns, 1)), Ty::Decimal),
        }
    }

    fn window(&mut self, depth: usize) -> (String, Vec<Ty>) {
        // The window runs over a subquery with few columns, and orders by all of them so that ties are exact copies.
        let types: Vec<Ty> = (0..1 + self.c.below(3)).map(|_| *self.c.pick(&TYPES)).collect();
        let inner = self.select(&types, depth, false);
        let columns: Vec<Column> = types.iter().enumerate().map(|(i, ty)| (format!("c{i}"), *ty)).collect();
        let first = self.c.below(types.len());
        let mut total = vec![format!("c{first}{}", self.direction())];
        total.extend((0..types.len()).filter(|i| *i != first).map(|i| format!("c{i}")));
        let partial = total[0].clone();
        let total = total.join(", ");
        let partition =
            if self.c.chance(60) { format!("PARTITION BY {} ", self.c.pick(&columns).0) } else { String::new() };
        let mut items: Vec<String> = columns.iter().map(|c| c.0.clone()).collect();
        let mut out = types.clone();
        for _ in 0..1 + self.c.below(2) {
            let (arg, ty) = self.c.pick(&columns).clone();
            let int = self.column(Ty::Int, &columns).unwrap_or("1".into());
            let frame = *self.c.pick(&[
                "",
                " ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW",
                " ROWS BETWEEN 2 PRECEDING AND CURRENT ROW",
                " ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING",
            ]);
            let (call, over, ty) = match self.c.below(9) {
                0 => ("ROW_NUMBER()".into(), format!("ORDER BY {total}"), Ty::Int),
                1 => ("RANK()".into(), format!("ORDER BY {partial}"), Ty::Int),
                2 => ("DENSE_RANK()".into(), format!("ORDER BY {partial}"), Ty::Int),
                3 => (format!("LAG({arg})"), format!("ORDER BY {total}"), ty),
                4 => (format!("LEAD({arg}, 2)"), format!("ORDER BY {total}"), ty),
                5 => (format!("SUM({int})"), format!("ORDER BY {partial}"), Ty::Int),
                6 => (format!("COUNT({arg})"), format!("ORDER BY {total}{frame}"), Ty::Int),
                7 => (format!("MAX({arg})"), format!("ORDER BY {total}{frame}"), ty),
                _ => (format!("MIN({arg})"), String::new(), ty),
            };
            let cast = if call.starts_with("SUM") { ("CAST(", " AS BIGINT)") } else { ("", "") };
            items.push(format!("{}{call} OVER ({partition}{over}){} AS c{}", cast.0, cast.1, out.len()));
            out.push(ty);
        }
        (format!("SELECT {} FROM ({inner}) w", items.join(", ")), out)
    }
}
