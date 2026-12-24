//! Logical plan: relational operators over positional columns.

use crate::expr::{Expr, Kind};
use crate::sql::ast::{Frame, JoinKind, SetOp};
use crate::types::Type;

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub ty: Type,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub node: Node,
    pub fields: Vec<Field>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AggFunc {
    /// COUNT(*) has no argument; COUNT(x) counts non-null values.
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Agg {
    pub func: AggFunc,
    pub arg: Option<Expr>,
    pub distinct: bool,
    pub ty: Type,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SortKey {
    pub expr: Expr,
    pub desc: bool,
    pub nulls_first: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WindowFunc {
    RowNumber,
    Rank,
    DenseRank,
    /// Offset in rows: negative looks back (LAG), positive ahead (LEAD).
    Shift(i64),
    Agg(AggFunc),
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowCall {
    pub func: WindowFunc,
    pub arg: Option<Expr>,
    pub frame: Frame,
    pub ty: Type,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    /// Table or view, by catalog id.
    Scan {
        relation: usize,
        name: String,
    },
    /// One row without columns: SELECT without FROM.
    OneRow,
    Filter {
        input: Box<Plan>,
        predicate: Expr,
    },
    Project {
        input: Box<Plan>,
        exprs: Vec<Expr>,
    },
    /// `on` is a list of conjuncts over left columns followed by right columns. Semi and anti joins output left only.
    Join {
        left: Box<Plan>,
        right: Box<Plan>,
        kind: JoinKind,
        on: Vec<Expr>,
    },
    Aggregate {
        input: Box<Plan>,
        groups: Vec<Expr>,
        aggs: Vec<Agg>,
    },
    Set {
        op: SetOp,
        all: bool,
        left: Box<Plan>,
        right: Box<Plan>,
    },
    Distinct {
        input: Box<Plan>,
    },
    TopK {
        input: Box<Plan>,
        keys: Vec<SortKey>,
        limit: Option<u64>,
        offset: u64,
    },
    /// Appends one column per call to the input.
    Window {
        input: Box<Plan>,
        partition: Vec<Expr>,
        order: Vec<SortKey>,
        calls: Vec<WindowCall>,
    },
}

/// A bound query: the plan, how many leading columns are visible, and the display order.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub plan: Plan,
    pub visible: usize,
    pub order: Vec<SortKey>,
}

impl Plan {
    pub fn width(&self) -> usize {
        self.fields.len()
    }

    pub fn column(&self, i: usize) -> Expr {
        Expr::column(i, self.fields[i].ty)
    }

    pub fn filter(self, conjuncts: Vec<Expr>) -> Plan {
        if conjuncts.is_empty() {
            return self;
        }
        let fields = self.fields.clone();
        Plan { node: Node::Filter { input: Box::new(self), predicate: Expr::and(conjuncts) }, fields }
    }

    pub fn project(self, exprs: Vec<Expr>, names: Vec<String>) -> Plan {
        let fields = exprs.iter().zip(names).map(|(e, name)| Field { name, ty: e.ty }).collect();
        Plan { node: Node::Project { input: Box::new(self), exprs }, fields }
    }

    pub fn join(left: Plan, right: Plan, kind: JoinKind, on: Vec<Expr>) -> Plan {
        let mut fields = left.fields.clone();
        if !matches!(kind, JoinKind::Semi | JoinKind::Anti) {
            fields.extend(right.fields.iter().cloned());
        }
        Plan { node: Node::Join { left: Box::new(left), right: Box::new(right), kind, on }, fields }
    }

    pub fn inputs(&self) -> Vec<&Plan> {
        match &self.node {
            Node::Scan { .. } | Node::OneRow => vec![],
            Node::Filter { input, .. }
            | Node::Project { input, .. }
            | Node::Aggregate { input, .. }
            | Node::Distinct { input }
            | Node::TopK { input, .. }
            | Node::Window { input, .. } => vec![input],
            Node::Join { left, right, .. } | Node::Set { left, right, .. } => vec![left, right],
        }
    }

    /// Relations read by this plan, without duplicates.
    pub fn relations(&self, out: &mut Vec<usize>) {
        if let Node::Scan { relation, .. } = &self.node
            && !out.contains(relation)
        {
            out.push(*relation);
        }
        for input in self.inputs() {
            input.relations(out);
        }
    }

    /// Indented text form for EXPLAIN.
    pub fn explain(&self) -> String {
        let mut out = String::new();
        self.write(0, &mut out);
        out
    }

    fn write(&self, depth: usize, out: &mut String) {
        out.push_str(&"  ".repeat(depth));
        out.push_str(&self.label());
        out.push('\n');
        for input in self.inputs() {
            input.write(depth + 1, out);
        }
    }

    pub fn label(&self) -> String {
        let list =
            |exprs: &[Expr], fields: &[Field]| exprs.iter().map(|e| show(e, fields)).collect::<Vec<_>>().join(", ");
        match &self.node {
            Node::Scan { name, .. } => format!("Scan {name}"),
            Node::OneRow => "One row".into(),
            Node::Filter { input, predicate } => format!("Filter {}", show(predicate, &input.fields)),
            Node::Project { input, exprs } => format!("Project {}", list(exprs, &input.fields)),
            Node::Join { left, right, kind, on } => {
                let fields: Vec<Field> = left.fields.iter().chain(&right.fields).cloned().collect();
                let on = on.iter().map(|e| show(e, &fields)).collect::<Vec<_>>().join(" AND ");
                format!("{kind:?} join{}{on}", if on.is_empty() { "" } else { " on " })
            }
            Node::Aggregate { input, groups, aggs } => {
                let aggs = aggs.iter().map(|a| show_agg(a, &input.fields)).collect::<Vec<_>>().join(", ");
                let by = if groups.is_empty() { String::new() } else { format!(" by {}", list(groups, &input.fields)) };
                format!("Aggregate {aggs}{by}")
            }
            Node::Set { op, all, .. } => format!("{op:?}{}", if *all { " all" } else { "" }),
            Node::Distinct { .. } => "Distinct".into(),
            Node::TopK { input, keys, limit, offset } => {
                let keys = show_keys(keys, &input.fields);
                let limit = limit.map_or("all".into(), |l| l.to_string());
                format!("Top {limit}{} by {keys}", if *offset > 0 { format!(" after {offset}") } else { String::new() })
            }
            Node::Window { input, partition, order, calls } => {
                let calls = calls.iter().map(|c| show_window_func(c, &input.fields)).collect::<Vec<_>>().join(", ");
                let mut out = format!("Window {calls}");
                if !partition.is_empty() {
                    out += &format!(" partition by {}", list(partition, &input.fields));
                }
                if !order.is_empty() {
                    out += &format!(" order by {}", show_keys(order, &input.fields));
                }
                out
            }
        }
    }
}

pub fn show_keys(keys: &[SortKey], fields: &[Field]) -> String {
    let one = |k: &SortKey| format!("{}{}", show(&k.expr, fields), if k.desc { " desc" } else { "" });
    keys.iter().map(one).collect::<Vec<_>>().join(", ")
}

pub fn show_agg(agg: &Agg, fields: &[Field]) -> String {
    let name = format!("{:?}", agg.func).to_lowercase();
    match &agg.arg {
        None => format!("{name}(*)"),
        Some(e) => format!("{name}({}{})", if agg.distinct { "distinct " } else { "" }, show(e, fields)),
    }
}

fn show_window_func(call: &WindowCall, fields: &[Field]) -> String {
    let name = match call.func {
        WindowFunc::RowNumber => "row_number".into(),
        WindowFunc::Rank => "rank".into(),
        WindowFunc::DenseRank => "dense_rank".into(),
        WindowFunc::Shift(n) if n < 0 => "lag".into(),
        WindowFunc::Shift(_) => "lead".into(),
        WindowFunc::Agg(f) => format!("{f:?}").to_lowercase(),
    };
    format!("{name}({})", call.arg.as_ref().map(|e| show(e, fields)).unwrap_or_default())
}

/// Readable SQL-like rendering of a bound expression.
pub fn show(e: &Expr, fields: &[Field]) -> String {
    use crate::sql::ast::BinOp::*;
    let s = |e: &Expr| show(e, fields);
    let wrap = |e: &Expr| match e.kind {
        Kind::Binary(..) | Kind::And(_) | Kind::Or(_) => format!("({})", show(e, fields)),
        _ => show(e, fields),
    };
    let join = |list: &[Expr], sep: &str| list.iter().map(wrap).collect::<Vec<_>>().join(sep);
    match &e.kind {
        Kind::Column(i) => fields.get(*i).map_or_else(|| format!("#{i}"), |f| f.name.clone()),
        Kind::Literal(v) if matches!(e.ty, Type::Text | Type::Date) && !v.is_null() => format!("'{}'", v.display(e.ty)),
        Kind::Literal(v) => v.display(e.ty),
        // Implicit scale changes are noise for a reader.
        Kind::Cast(inner) if inner.ty.is_numeric() && e.ty.is_numeric() => s(inner),
        Kind::Cast(inner) => format!("{}::{}", wrap(inner), e.ty.name()),
        Kind::Not(inner) => match &inner.kind {
            Kind::IsNull(x) => format!("{} is not null", wrap(x)),
            Kind::Same(a, b) => format!("{} is distinct from {}", wrap(a), wrap(b)),
            _ => format!("not {}", wrap(inner)),
        },
        Kind::Neg(inner) => format!("-{}", wrap(inner)),
        Kind::IsNull(inner) => format!("{} is null", wrap(inner)),
        Kind::Binary(op, a, b) => {
            let op = match op {
                Add => "+",
                Sub => "-",
                Mul => "*",
                Div => "/",
                IntDiv => "//",
                Mod => "%",
                Concat => "||",
                Eq => "=",
                Ne => "<>",
                Lt => "<",
                Le => "<=",
                Gt => ">",
                Ge => ">=",
                And => "and",
                Or => "or",
            };
            format!("{} {op} {}", wrap(a), wrap(b))
        }
        Kind::Same(a, b) => format!("{} is not distinct from {}", wrap(a), wrap(b)),
        Kind::And(parts) => join(parts, " and "),
        Kind::Or(parts) => join(parts, " or "),
        Kind::InList(e, list) => format!("{} in ({})", wrap(e), join(list, ", ")),
        Kind::Like { expr, pattern, ignore_case } => {
            format!("{} {} {}", wrap(expr), if *ignore_case { "ilike" } else { "like" }, s(pattern))
        }
        Kind::Case { whens, otherwise } => {
            let whens: String = whens.iter().map(|(a, b)| format!(" when {} then {}", s(a), s(b))).collect();
            format!("case{whens} else {} end", s(otherwise))
        }
        Kind::Coalesce(list) => format!("coalesce({})", join(list, ", ")),
        Kind::Call(f, args) => format!("{}({})", format!("{f:?}").to_lowercase(), join(args, ", ")),
    }
}
