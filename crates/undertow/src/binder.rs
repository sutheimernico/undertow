//! Name resolution and type checking: syntax tree to logical plan.
//!
//! Columns that are only known once the whole SELECT is bound (aggregates found in the select list, scalar subqueries,
//! window results, references to an outer query) get placeholder positions in separate ranges and are patched during
//! assembly.

use crate::error::{Error, Result, Span};
use crate::expr::{Expr, Func, Kind};
use crate::plan::*;
use crate::sql::ast::{self, BinOp, Body, ExprKind, Frame, Ident, JoinKind, JoinOn, SelectItem};
use crate::types::{self, Datum, Type, Value};

/// Placeholder ranges, far above any real column position.
const SCALAR: usize = 1 << 24;
const WINDOW: usize = 2 << 24;
const OUTER: usize = 3 << 24;

const FUNCTIONS: [&str; 38] = [
    "count",
    "sum",
    "avg",
    "min",
    "max",
    "row_number",
    "rank",
    "dense_rank",
    "lag",
    "lead",
    "abs",
    "upper",
    "lower",
    "length",
    "trim",
    "substr",
    "substring",
    "replace",
    "starts_with",
    "round",
    "year",
    "month",
    "day",
    "quarter",
    "date_trunc",
    "greatest",
    "least",
    "coalesce",
    "nullif",
    "ifnull",
    "concat",
    "if",
    "extract",
    "cast",
    "exists",
    "len",
    "date",
    "iif",
];

pub struct Relation {
    pub id: usize,
    pub fields: Vec<Field>,
}

/// What the binder needs to know about existing tables and views.
pub trait Catalog {
    fn relation(&self, name: &str) -> Option<Relation>;
    fn names(&self) -> Vec<String>;
}

#[derive(Clone)]
struct ScopeColumn {
    table: Option<String>,
    name: String,
    expr: Expr,
    /// Set on both sides of JOIN USING: what the unqualified name means.
    merged: Option<Expr>,
    /// The right-hand duplicate of a USING column: only reachable as `table.column`.
    duplicate: bool,
}

#[derive(Clone, Default)]
struct Scope {
    columns: Vec<ScopeColumn>,
    outer: Vec<ScopeColumn>,
}

struct Aggregation {
    /// Bound over the input scope.
    groups: Vec<Expr>,
    aggs: Vec<Agg>,
}

struct WindowSlot {
    partition: Vec<Expr>,
    order: Vec<SortKey>,
    call: WindowCall,
}

/// Everything collected while binding the expressions of one SELECT.
struct Context<'s> {
    scope: &'s Scope,
    clause: &'static str,
    aggregation: Option<Aggregation>,
    in_aggregate: bool,
    allow_windows: bool,
    windows: Vec<WindowSlot>,
    /// Scalar subqueries joined before (WHERE, aggregate arguments) and after aggregation.
    scalars_before: Vec<Plan>,
    scalars_after: Vec<Plan>,
}

impl<'s> Context<'s> {
    fn new(scope: &'s Scope, clause: &'static str) -> Self {
        Context {
            scope,
            clause,
            aggregation: None,
            in_aggregate: false,
            allow_windows: false,
            windows: vec![],
            scalars_before: vec![],
            scalars_after: vec![],
        }
    }
}

pub struct Binder<'c> {
    catalog: &'c dyn Catalog,
    ctes: Vec<(String, Plan)>,
}

fn semi_context_error(span: Span) -> Error {
    Error::bind("EXISTS and IN (SELECT …) only work as a condition in WHERE, joined with AND", span)
        .hint("Join against the subquery instead.")
}

fn column_name(e: &ast::Expr, i: usize) -> String {
    match &e.kind {
        ExprKind::Column { name, .. } | ExprKind::Call { name, .. } => name.name.clone(),
        ExprKind::Cast { expr, .. } => column_name(expr, i),
        _ => format!("col{}", i + 1),
    }
}

fn contains(e: &ast::Expr, test: &dyn Fn(&ast::Expr) -> bool) -> bool {
    if test(e) {
        return true;
    }
    let any = |list: &[ast::Expr]| list.iter().any(|e| contains(e, test));
    match &e.kind {
        ExprKind::Neg(e) | ExprKind::Not(e) | ExprKind::Cast { expr: e, .. } | ExprKind::IsNull { expr: e, .. } => {
            contains(e, test)
        }
        ExprKind::Binary { left, right, .. } | ExprKind::IsDistinct { left, right, .. } => {
            contains(left, test) || contains(right, test)
        }
        ExprKind::Between { expr, low, high, .. } => [expr, low, high].iter().any(|e| contains(e, test)),
        ExprKind::InList { expr, list, .. } => contains(expr, test) || any(list),
        ExprKind::InQuery { expr, .. } => contains(expr, test),
        ExprKind::Like { expr, pattern, .. } => contains(expr, test) || contains(pattern, test),
        ExprKind::Case { operand, whens, otherwise } => {
            operand.iter().chain(otherwise).any(|e| contains(e, test))
                || whens.iter().any(|(a, b)| contains(a, test) || contains(b, test))
        }
        ExprKind::Call { args, over, .. } => {
            any(args)
                || over
                    .as_ref()
                    .is_some_and(|w| any(&w.partition_by) || w.order_by.iter().any(|o| contains(&o.expr, test)))
        }
        _ => false,
    }
}

fn is_aggregate_name(name: &str) -> bool {
    matches!(name, "count" | "sum" | "avg" | "min" | "max")
}

fn has_aggregate(e: &ast::Expr) -> bool {
    contains(e, &|e| matches!(&e.kind, ExprKind::Call { name, over: None, .. } if is_aggregate_name(&name.name)))
}

fn split_and(e: &ast::Expr, out: &mut Vec<ast::Expr>) {
    if let ExprKind::Binary { op: BinOp::And, left, right } = &e.kind {
        split_and(left, out);
        split_and(right, out);
    } else {
        out.push(e.clone());
    }
}

/// Makes output names unique: `sum`, `sum_2`, …
fn unique(names: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let mut candidate = name.clone();
        let mut n = 2;
        while out.contains(&candidate) {
            candidate = format!("{name}_{n}");
            n += 1;
        }
        out.push(candidate);
    }
    out
}

/// Casts to `to`. Text literals are parsed right away so that a typo in a date is reported where it is written.
fn coerce(e: Expr, to: Type, span: Span) -> Result<Expr> {
    if let Kind::Literal(value) = &e.kind
        && to != e.ty
    {
        let value = crate::expr::cast(value.clone(), e.ty, to).map_err(|err| {
            let err = Error::bind(err.message, span);
            if to == Type::Date { err.hint("Dates look like '2026-12-25'.") } else { err }
        })?;
        return Ok(Expr::literal(value.into_owned(), to));
    }
    Ok(e.cast(to))
}

fn is_text_literal(e: &Expr) -> bool {
    e.ty == Type::Text && matches!(e.kind, Kind::Literal(_))
}

/// Brings two operands to one type; a text literal adopts the type of the other side.
fn unify(a: Expr, a_span: Span, b: Expr, b_span: Span, what: &str) -> Result<(Expr, Expr)> {
    if is_text_literal(&a) && b.ty != Type::Text && b.ty != Type::Unknown {
        let ty = b.ty;
        return Ok((coerce(a, ty, a_span)?, b));
    }
    if is_text_literal(&b) && a.ty != Type::Text && a.ty != Type::Unknown {
        let ty = a.ty;
        return Ok((a, coerce(b, ty, b_span)?));
    }
    let Some(ty) = a.ty.common(b.ty) else {
        return Err(Error::bind(format!("Cannot {what} {} with {}", a.ty.name(), b.ty.name()), a_span.to(b_span))
            .hint("Convert one side with CAST(… AS …)."));
    };
    Ok((coerce(a, ty, a_span)?, coerce(b, ty, b_span)?))
}

fn expect_bool(e: Expr, span: Span, clause: &str) -> Result<Expr> {
    match e.ty {
        Type::Bool => Ok(e),
        Type::Unknown => Ok(e.cast(Type::Bool)),
        _ => Err(Error::bind(format!("{clause} needs a condition, but this is {}", e.ty.name()), span)
            .hint("Compare it with something, for example `… > 0`.")),
    }
}

impl<'c> Binder<'c> {
    pub fn new(catalog: &'c dyn Catalog) -> Self {
        Binder { catalog, ctes: vec![] }
    }

    /// Binds a top-level query. Sort-only columns stay in the plan, behind the visible ones.
    pub fn bind(&mut self, query: &ast::Query) -> Result<Query> {
        let mark = self.ctes.len();
        for cte in &query.ctes {
            let plan = self.bind_closed(&cte.query)?;
            let plan = rename(plan, &cte.columns, cte.name.span)?;
            self.ctes.push((cte.name.name.clone(), plan));
        }
        let mut out = match &query.body {
            Body::Select(select) => self.bind_select(select, &query.order_by),
            _ => self.bind_set_query(&query.body, &query.order_by),
        }?;
        self.ctes.truncate(mark);
        if query.limit.is_some() || query.offset > 0 {
            // Break ties by every visible column: a limit must not depend on arrival order.
            let mut keys = out.order.clone();
            for i in 0..out.visible {
                if !keys.iter().any(|k| k.expr.as_column() == Some(i)) {
                    keys.push(SortKey { expr: out.plan.column(i), desc: false, nulls_first: false });
                }
            }
            let fields = out.plan.fields.clone();
            let node = Node::TopK { input: Box::new(out.plan), keys, limit: query.limit, offset: query.offset };
            out.plan = Plan { node, fields };
        }
        Ok(out)
    }

    /// Binds a nested query: visible columns only, order dropped.
    fn bind_closed(&mut self, query: &ast::Query) -> Result<Plan> {
        let q = self.bind(query)?;
        Ok(visible_only(q))
    }

    fn bind_set_query(&mut self, body: &Body, order_by: &[ast::OrderItem]) -> Result<Query> {
        let plan = self.bind_body(body)?;
        let mut order = Vec::new();
        for item in order_by {
            let i = match &item.expr.kind {
                ExprKind::Number(n) => ordinal(n, plan.width(), item.expr.span)?,
                ExprKind::Column { table: None, name } => {
                    plan.fields.iter().position(|f| f.name == name.name).ok_or_else(|| {
                        Error::bind(format!("Unknown column `{}`", name.name), name.span)
                            .suggest(&name.name, plan.fields.iter().map(|f| f.name.as_str()))
                    })?
                }
                _ => {
                    return Err(Error::bind(
                        "After UNION, EXCEPT or INTERSECT you can only sort by output columns",
                        item.expr.span,
                    ));
                }
            };
            order.push(SortKey { expr: plan.column(i), desc: item.desc, nulls_first: item.nulls_first });
        }
        Ok(Query { visible: plan.width(), plan, order })
    }

    fn bind_body(&mut self, body: &Body) -> Result<Plan> {
        match body {
            Body::Select(select) => Ok(visible_only(self.bind_select(select, &[])?)),
            Body::Query(query) => self.bind_closed(query),
            Body::SetOp { op, all, left, right, span } => {
                let (left, right) = (self.bind_body(left)?, self.bind_body(right)?);
                if left.width() != right.width() {
                    return Err(Error::bind(
                        format!(
                            "Both sides need the same number of columns, but have {} and {}",
                            left.width(),
                            right.width()
                        ),
                        *span,
                    ));
                }
                let mut types = Vec::new();
                for (l, r) in left.fields.iter().zip(&right.fields) {
                    types.push(l.ty.common(r.ty).ok_or_else(|| {
                        Error::bind(
                            format!(
                                "Column `{}` is {} on one side and {} on the other",
                                l.name,
                                l.ty.name(),
                                r.ty.name()
                            ),
                            *span,
                        )
                    })?);
                }
                let (left, right) = (cast_columns(left, &types), cast_columns(right, &types));
                let fields = left.fields.clone();
                Ok(Plan {
                    node: Node::Set { op: *op, all: *all, left: Box::new(left), right: Box::new(right) },
                    fields,
                })
            }
        }
    }

    // --- FROM ---

    fn bind_from(&mut self, from: &ast::From) -> Result<(Plan, Scope)> {
        match from {
            ast::From::Table { name, alias } => {
                let table = alias.as_ref().unwrap_or(name).name.clone();
                let plan = self.bind_name(name)?;
                let scope = scope_of(&plan, &table);
                Ok((plan, scope))
            }
            ast::From::Query { query, alias, columns } => {
                let plan = self.bind_closed(query)?;
                let plan = rename(plan, columns, alias.span)?;
                let scope = scope_of(&plan, &alias.name);
                Ok((plan, scope))
            }
            ast::From::Join { left, right, kind, on, span } => {
                let (left, mut scope) = self.bind_from(left)?;
                let (right, right_scope) = self.bind_from(right)?;
                let offset = left.width();
                for l in &scope.columns {
                    if let Some(table) = &l.table
                        && right_scope.columns.iter().any(|r| r.table.as_ref() == Some(table))
                    {
                        return Err(Error::bind(format!("The name `{table}` is used twice in FROM"), *span)
                            .hint(format!("Give one of them an alias, for example `{table} AS {table}2`.")));
                    }
                }
                let split = scope.columns.len();
                scope.columns.extend(right_scope.columns.into_iter().map(|mut c| {
                    c.expr = c.expr.shift(offset as isize);
                    c.merged = c.merged.map(|m| m.shift(offset as isize));
                    c
                }));
                let mut conjuncts = Vec::new();
                match on {
                    JoinOn::None => {}
                    JoinOn::Expr(e) => {
                        let mut ctx = Context::new(&scope, "ON");
                        let bound = self.bind_expr(e, &mut ctx)?;
                        if !ctx.scalars_before.is_empty() {
                            return Err(Error::bind("Subqueries are not supported in ON", e.span)
                                .hint("Move the condition to WHERE."));
                        }
                        conjuncts = expect_bool(bound, e.span, "ON")?.conjuncts();
                    }
                    JoinOn::Using(names) => {
                        for name in names {
                            let l = find_using(&scope.columns[..split], name, "left")?;
                            let r = split + find_using(&scope.columns[split..], name, "right")?;
                            let (a, b) = (unqualified(&scope.columns[l]), unqualified(&scope.columns[r]));
                            let (ca, cb) = unify(a.clone(), name.span, b.clone(), name.span, "join")?;
                            conjuncts.push(Expr::bool(Kind::Binary(
                                BinOp::Eq,
                                Box::new(ca.clone()),
                                Box::new(cb.clone()),
                            )));
                            let merged = match kind {
                                JoinKind::Right => b,
                                JoinKind::Full => Expr { ty: ca.ty, kind: Kind::Coalesce(vec![ca, cb]) },
                                _ => a,
                            };
                            scope.columns[l].merged = Some(merged);
                            scope.columns[r].duplicate = true;
                        }
                    }
                }
                Ok((Plan::join(left, right, *kind, conjuncts), scope))
            }
        }
    }

    fn bind_name(&self, name: &Ident) -> Result<Plan> {
        if let Some((_, plan)) = self.ctes.iter().rev().find(|(n, _)| *n == name.name) {
            return Ok(plan.clone());
        }
        let Some(rel) = self.catalog.relation(&name.name) else {
            let names = self.catalog.names();
            let known = names.iter().chain(self.ctes.iter().map(|(n, _)| n)).map(String::as_str);
            return Err(
                Error::bind(format!("Unknown table or view `{}`", name.name), name.span).suggest(&name.name, known)
            );
        };
        Ok(Plan { node: Node::Scan { relation: rel.id, name: name.name.clone() }, fields: rel.fields })
    }

    // --- SELECT ---

    /// Binds WHERE. EXISTS and IN (SELECT …) conjuncts become semi and anti joins on `plan`.
    fn bind_where(&mut self, plan: Plan, filter: Option<&ast::Expr>, ctx: &mut Context) -> Result<(Plan, Vec<Expr>)> {
        let mut parts = Vec::new();
        if let Some(filter) = filter {
            split_and(filter, &mut parts);
        }
        let mut plan = plan;
        let mut conjuncts = Vec::new();
        for part in &parts {
            let (inner, negated) = match &part.kind {
                ExprKind::Not(e) => (&**e, true),
                _ => (part, false),
            };
            let kind = if negated { JoinKind::Anti } else { JoinKind::Semi };
            match &inner.kind {
                ExprKind::Exists { query } => plan = self.bind_semi(plan, ctx.scope, None, query, kind)?,
                ExprKind::InQuery { negated: true, .. } | ExprKind::InQuery { .. } if negated || is_not_in(inner) => {
                    return Err(Error::bind("NOT IN (SELECT …) is not supported", part.span)
                        .hint("It returns nothing as soon as the subquery yields a NULL. Use NOT EXISTS."));
                }
                ExprKind::InQuery { expr, query, .. } => {
                    let value = self.bind_expr(expr, ctx)?;
                    if !ctx.scalars_before.is_empty() {
                        return Err(Error::bind("This combination of subqueries is not supported", part.span));
                    }
                    plan = self.bind_semi(plan, ctx.scope, Some((value, expr.span)), query, JoinKind::Semi)?;
                }
                _ => {
                    let bound = self.bind_expr(part, ctx)?;
                    conjuncts.extend(expect_bool(bound, part.span, ctx.clause)?.conjuncts());
                }
            }
        }
        Ok((plan, conjuncts))
    }

    fn bind_semi(
        &mut self,
        left: Plan,
        scope: &Scope,
        value: Option<(Expr, Span)>,
        query: &ast::Query,
        kind: JoinKind,
    ) -> Result<Plan> {
        let width = left.width();
        if let Body::Select(select) = &query.body
            && let Some(from) = &select.from
            && query.ctes.is_empty()
            && query.limit.is_none()
            && query.offset == 0
            && select.group_by.is_empty()
            && select.having.is_none()
            && select.qualify.is_none()
            && !select.items.iter().any(|i| matches!(i, SelectItem::Expr { expr, .. } if has_aggregate(expr)))
        {
            // Plain SELECT: its WHERE may refer to the outer row. Those conjuncts become the join condition.
            let (right, mut inner) = self.bind_from(from)?;
            inner.outer = scope.columns.clone();
            let mut ctx = Context::new(&inner, "WHERE");
            let (right, conjuncts) = self.bind_where(right, select.filter.as_ref(), &mut ctx)?;
            let mut on = Vec::new();
            if let Some((value, span)) = value {
                let mut columns = Vec::new();
                value.columns(&mut columns);
                if columns.iter().any(|i| *i >= OUTER) {
                    return Err(nested_outer(span));
                }
                let item = match select.items.as_slice() {
                    [SelectItem::Expr { expr, .. }] => self.bind_expr(expr, &mut ctx)?,
                    [SelectItem::Star { .. }] if right.width() == 1 => right.column(0),
                    _ => return Err(Error::bind("The subquery after IN must return one column", query.span)),
                };
                let (a, b) = unify(shift_inner(value, 0), span, shift_inner(item, width), query.span, "compare")?;
                on.push(Expr::bool(Kind::Binary(BinOp::Eq, Box::new(a), Box::new(b))));
            }
            if !ctx.scalars_before.is_empty() {
                return Err(Error::bind("Subqueries inside EXISTS or IN cannot be nested further", query.span));
            }
            let mut local = Vec::new();
            for c in conjuncts {
                let mut columns = Vec::new();
                c.columns(&mut columns);
                if columns.iter().any(|i| *i >= OUTER) {
                    on.push(shift_inner(c, width));
                } else {
                    local.push(c);
                }
            }
            return Ok(Plan::join(left, right.filter(local), kind, on));
        }
        let right = self.bind_closed(query)?;
        let mut on = Vec::new();
        if let Some((value, span)) = value {
            let mut columns = Vec::new();
            value.columns(&mut columns);
            if columns.iter().any(|i| *i >= OUTER) {
                return Err(nested_outer(span));
            }
            if right.width() != 1 {
                return Err(Error::bind("The subquery after IN must return one column", query.span));
            }
            let (a, b) = unify(value, span, right.column(0).shift(width as isize), query.span, "compare")?;
            on.push(Expr::bool(Kind::Binary(BinOp::Eq, Box::new(a), Box::new(b))));
        }
        Ok(Plan::join(left, right, kind, on))
    }

    fn bind_select(&mut self, select: &ast::Select, order_by: &[ast::OrderItem]) -> Result<Query> {
        let one_row = Plan { node: Node::OneRow, fields: vec![] };
        let (plan, scope) = match &select.from {
            Some(from) => self.bind_from(from)?,
            None => (one_row, Scope::default()),
        };
        let mut ctx = Context::new(&scope, "WHERE");
        let (mut plan, conjuncts) = self.bind_where(plan, select.filter.as_ref(), &mut ctx)?;

        // Expand the select list first: GROUP BY and ORDER BY may refer to it.
        let mut items: Vec<(ast::Expr, String)> = Vec::new();
        for item in &select.items {
            match item {
                SelectItem::Expr { expr, alias } => {
                    let name = alias.as_ref().map_or_else(|| column_name(expr, items.len()), |a| a.name.clone());
                    items.push((expr.clone(), name));
                }
                SelectItem::Star { table, span } => {
                    let before = items.len();
                    for c in &scope.columns {
                        let wanted = match table {
                            Some(t) => c.table.as_ref() == Some(&t.name),
                            None => !c.duplicate,
                        };
                        if wanted {
                            let ident = |name: &String| Ident { name: name.clone(), span: *span };
                            // A merged USING column must stay unqualified to keep its merged meaning.
                            let qualifier = if table.is_none() && c.merged.is_some() { None } else { c.table.as_ref() };
                            let kind = ExprKind::Column { table: qualifier.map(ident), name: ident(&c.name) };
                            items.push((ast::Expr { kind, span: *span }, c.name.clone()));
                        }
                    }
                    if items.len() == before {
                        return Err(match table {
                            Some(t) => Error::bind(format!("Unknown table `{}`", t.name), t.span)
                                .suggest(&t.name, scope.columns.iter().filter_map(|c| c.table.as_deref())),
                            None => Error::bind("`*` needs a FROM", *span),
                        });
                    }
                }
            }
        }
        let aliased = |e: &ast::Expr| -> Option<usize> {
            let ExprKind::Column { table: None, name } = &e.kind else { return None };
            items.iter().position(|(_, n)| *n == name.name)
        };

        // GROUP BY
        let grouped = !select.group_by.is_empty()
            || select.having.is_some()
            || items.iter().any(|(e, _)| has_aggregate(e))
            || order_by.iter().any(|o| has_aggregate(&o.expr))
            || select.qualify.as_ref().is_some_and(has_aggregate);
        if grouped {
            ctx.clause = "GROUP BY";
            let mut groups = Vec::new();
            for e in &select.group_by {
                let source = match &e.kind {
                    ExprKind::Number(n) => &items[ordinal(n, items.len(), e.span)?].0,
                    // An input column wins over an output alias of the same name.
                    ExprKind::Column { table: None, name } if !scope.columns.iter().any(|c| c.name == name.name) => {
                        aliased(e).map_or(e, |i| &items[i].0)
                    }
                    _ => e,
                };
                if has_aggregate(source) {
                    return Err(Error::bind("GROUP BY cannot contain an aggregate", e.span));
                }
                let bound = self.bind_expr(source, &mut ctx)?;
                if !groups.contains(&bound) {
                    groups.push(bound);
                }
            }
            ctx.aggregation = Some(Aggregation { groups, aggs: vec![] });
        }

        let having = match &select.having {
            Some(e) => {
                ctx.clause = "HAVING";
                let bound = self.bind_expr(e, &mut ctx)?;
                expect_bool(bound, e.span, "HAVING")?.conjuncts()
            }
            None => vec![],
        };
        ctx.clause = "SELECT";
        ctx.allow_windows = true;
        let mut exprs = Vec::new();
        for (e, _) in &items {
            exprs.push(self.bind_expr(e, &mut ctx)?);
        }
        let qualify = match &select.qualify {
            Some(e) => {
                let e = &substitute_aliases(e, &items, &scope);
                let bound = self.bind_expr(e, &mut ctx)?;
                expect_bool(bound, e.span, "QUALIFY")?.conjuncts()
            }
            None => vec![],
        };
        let visible = exprs.len();
        let mut names = unique(items.iter().map(|(_, n)| n.clone()).collect());
        let mut order = Vec::new();
        for item in order_by {
            let position = match &item.expr.kind {
                ExprKind::Number(n) => Some(ordinal(n, visible, item.expr.span)?),
                _ => aliased(&item.expr),
            };
            let position = match position {
                Some(i) => i,
                None => {
                    let bound = self.bind_expr(&substitute_aliases(&item.expr, &items, &scope), &mut ctx)?;
                    exprs.iter().position(|e| *e == bound).unwrap_or_else(|| {
                        exprs.push(bound);
                        names.push(format!("sort{}", exprs.len() - visible));
                        exprs.len() - 1
                    })
                }
            };
            if select.distinct && position >= visible {
                return Err(Error::bind("With DISTINCT you can only sort by selected columns", item.expr.span)
                    .hint("Add this expression to the SELECT list."));
            }
            order.push((position, item.desc, item.nulls_first));
        }

        // Assembly: input, WHERE, GROUP BY, HAVING, windows, QUALIFY, projection.
        let base = plan.width();
        plan = attach_scalars(plan, ctx.scalars_before);
        let before = |e: Expr| patch(e, SCALAR, |i| base + i);
        plan = plan.filter(conjuncts.into_iter().map(before).collect());
        if let Some(Aggregation { groups, aggs }) = ctx.aggregation {
            let groups: Vec<Expr> = groups.into_iter().map(before).collect();
            let aggs: Vec<Agg> = aggs.into_iter().map(|a| Agg { arg: a.arg.map(before), ..a }).collect();
            let mut fields: Vec<Field> = groups
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    let name = exprs.iter().position(|x| x.as_column() == Some(i)).map(|p| names[p].clone());
                    Field { name: name.unwrap_or_else(|| show(e, &plan.fields)), ty: e.ty }
                })
                .collect();
            fields.extend(aggs.iter().map(|a| Field { name: show_agg(a, &plan.fields), ty: a.ty }));
            plan = Plan { node: Node::Aggregate { input: Box::new(plan), groups, aggs }, fields };
            let base = plan.width();
            plan = attach_scalars(plan, ctx.scalars_after);
            let after = |e: Expr| patch(e, SCALAR, |i| base + i);
            exprs = exprs.into_iter().map(after).collect();
            plan = plan.filter(having.into_iter().map(after).collect());
            for w in &mut ctx.windows {
                patch_window(w, &after);
            }
            plan = finish(plan, ctx.windows, qualify.into_iter().map(after).collect(), &mut exprs);
        } else {
            exprs = exprs.into_iter().map(before).collect();
            for w in &mut ctx.windows {
                patch_window(w, &before);
            }
            plan = finish(plan, ctx.windows, qualify.into_iter().map(before).collect(), &mut exprs);
        }
        for e in &mut exprs {
            if e.ty == Type::Unknown {
                e.ty = Type::Text;
            }
        }
        plan = plan.project(exprs, names);
        if select.distinct {
            let fields = plan.fields.clone();
            plan = Plan { node: Node::Distinct { input: Box::new(plan) }, fields };
        }
        let order = order
            .into_iter()
            .map(|(i, desc, nulls_first)| SortKey { expr: plan.column(i), desc, nulls_first })
            .collect();
        Ok(Query { plan, visible, order })
    }

    // --- expressions ---

    /// Binds an expression that sees the columns of one relation only (UPDATE, DELETE, INSERT).
    pub fn bind_row_expr(
        &mut self,
        e: &ast::Expr,
        table: &str,
        fields: &[Field],
        clause: &'static str,
    ) -> Result<Expr> {
        let plan = Plan { node: Node::OneRow, fields: fields.to_vec() };
        let scope = scope_of(&plan, table);
        let mut ctx = Context::new(&scope, clause);
        let bound = self.bind_expr(e, &mut ctx)?;
        if !ctx.scalars_before.is_empty() {
            return Err(Error::bind(format!("Subqueries are not supported in {clause}"), e.span));
        }
        Ok(bound)
    }

    pub fn bind_condition(&mut self, e: &ast::Expr, table: &str, fields: &[Field]) -> Result<Expr> {
        let bound = self.bind_row_expr(e, table, fields, "WHERE")?;
        expect_bool(bound, e.span, "WHERE")
    }

    /// Converts a value for storage in a column of type `ty`.
    pub fn assign(e: Expr, ty: Type, column: &str, span: Span) -> Result<Expr> {
        let ok = e.ty == ty || e.ty == Type::Unknown || is_text_literal(&e) || (e.ty.is_numeric() && ty.is_numeric());
        if !ok {
            return Err(Error::bind(
                format!("Column `{column}` is {}, but the value is {}", ty.name(), e.ty.name()),
                span,
            )
            .hint(format!("Convert it with CAST(… AS {}).", ty.name())));
        }
        coerce(e, ty, span)
    }

    fn bind_expr(&mut self, e: &ast::Expr, ctx: &mut Context) -> Result<Expr> {
        // After GROUP BY, an expression that repeats a grouping expression refers to the group column.
        if !ctx.in_aggregate
            && let Some(aggregation) = &ctx.aggregation
            && !matches!(e.kind, ExprKind::Scalar(_))
            && !aggregation.groups.is_empty()
            && !contains(e, &|e| matches!(e.kind, ExprKind::Call { over: Some(_), .. } | ExprKind::Scalar(_)))
            && !has_aggregate(e)
        {
            let mut plain = Context::new(ctx.scope, ctx.clause);
            if let Ok(bound) = self.bind_expr(e, &mut plain)
                && let Some(i) = aggregation.groups.iter().position(|g| *g == bound)
            {
                return Ok(Expr::column(i, bound.ty));
            }
        }
        match &e.kind {
            ExprKind::Null => Ok(Expr::literal(Value::Null, Type::Unknown)),
            ExprKind::Bool(b) => Ok(Expr::literal(Value::Bool(*b), Type::Bool)),
            ExprKind::Text(s) => Ok(Expr::literal(Datum::Text(s.clone().into()), Type::Text)),
            ExprKind::Date(s) => coerce(Expr::literal(Datum::Text(s.clone().into()), Type::Text), Type::Date, e.span),
            ExprKind::Number(n) => bind_number(n, e.span),
            ExprKind::Column { table, name } => bind_column(table.as_ref(), name, e.span, ctx),
            ExprKind::Neg(inner) => {
                let bound = self.bind_expr(inner, ctx)?;
                if !bound.ty.is_numeric() && bound.ty != Type::Unknown {
                    return Err(Error::bind(format!("Cannot negate {}", bound.ty.name()), e.span));
                }
                if let Kind::Literal(Datum::Int(i)) = bound.kind {
                    return Ok(Expr::literal(Datum::Int(-i), bound.ty));
                }
                Ok(Expr { ty: bound.ty, kind: Kind::Neg(Box::new(bound)) })
            }
            ExprKind::Not(inner) => {
                let bound = self.bind_expr(inner, ctx)?;
                Ok(Expr::bool(Kind::Not(Box::new(expect_bool(bound, inner.span, "NOT")?))))
            }
            ExprKind::Binary { op, left, right } => {
                let (a, b) = (self.bind_expr(left, ctx)?, self.bind_expr(right, ctx)?);
                bind_binary(*op, a, left.span, b, right.span)
            }
            ExprKind::IsNull { expr, negated } => {
                let bound = self.bind_expr(expr, ctx)?;
                Ok(negate(Expr::bool(Kind::IsNull(Box::new(bound))), *negated))
            }
            ExprKind::IsDistinct { left, right, negated } => {
                let (a, b) = (self.bind_expr(left, ctx)?, self.bind_expr(right, ctx)?);
                let (a, b) = unify(a, left.span, b, right.span, "compare")?;
                Ok(negate(Expr::bool(Kind::Same(Box::new(a), Box::new(b))), !negated))
            }
            ExprKind::Between { expr, low, high, negated } => {
                let value = self.bind_expr(expr, ctx)?;
                let (low_e, high_e) = (self.bind_expr(low, ctx)?, self.bind_expr(high, ctx)?);
                let ge = bind_binary(BinOp::Ge, value.clone(), expr.span, low_e, low.span)?;
                let le = bind_binary(BinOp::Le, value, expr.span, high_e, high.span)?;
                Ok(negate(Expr::bool(Kind::And(vec![ge, le])), *negated))
            }
            ExprKind::InList { expr, list, negated } => {
                let mut value = self.bind_expr(expr, ctx)?;
                let mut items = Vec::new();
                for item in list {
                    let bound = self.bind_expr(item, ctx)?;
                    // Widen the tested value until it fits every item.
                    let (v, bound) = unify(value, expr.span, bound, item.span, "compare")?;
                    value = v;
                    items.push((bound, item.span));
                }
                let ty = value.ty;
                let items = items.into_iter().map(|(b, span)| coerce(b, ty, span)).collect::<Result<_>>()?;
                Ok(negate(Expr::bool(Kind::InList(Box::new(value), items)), *negated))
            }
            ExprKind::Like { expr, pattern, negated, ignore_case } => {
                let mut sides = Vec::new();
                for side in [expr, pattern] {
                    let bound = self.bind_expr(side, ctx)?;
                    if !matches!(bound.ty, Type::Text | Type::Unknown) {
                        return Err(Error::bind(format!("LIKE works on TEXT, not {}", bound.ty.name()), side.span)
                            .hint("Convert it with CAST(… AS TEXT)."));
                    }
                    sides.push(Box::new(bound));
                }
                let (Some(pattern), Some(expr)) = (sides.pop(), sides.pop()) else { unreachable!("two sides") };
                Ok(negate(Expr::bool(Kind::Like { expr, pattern, ignore_case: *ignore_case }), *negated))
            }
            ExprKind::Case { operand, whens, otherwise } => {
                self.bind_case(operand.as_deref(), whens, otherwise.as_deref(), ctx)
            }
            ExprKind::Cast { expr, to } => {
                let bound = self.bind_expr(expr, ctx)?;
                let allowed = match (bound.ty, *to) {
                    (a, b) if a == b => true,
                    (Type::Unknown | Type::Text, _) | (_, Type::Text) => true,
                    (Type::Bool, t) => matches!(t, Type::Int | Type::Decimal { .. }),
                    (Type::Int, Type::Bool) => true,
                    (a, b) => a.is_numeric() && b.is_numeric(),
                };
                if !allowed {
                    return Err(Error::bind(format!("Cannot convert {} to {}", bound.ty.name(), to.name()), e.span));
                }
                coerce(bound, *to, e.span)
            }
            ExprKind::InQuery { .. } | ExprKind::Exists { .. } => Err(semi_context_error(e.span)),
            ExprKind::Scalar(query) => {
                let plan = self.bind_closed(query)?;
                if plan.width() != 1 {
                    return Err(Error::bind("A subquery used as a value must return one column", e.span));
                }
                if !returns_one_row(&plan) {
                    return Err(Error::bind("A subquery used as a value must return exactly one row", e.span)
                        .hint("Aggregate without GROUP BY, for example `(SELECT max(x) FROM t)`."));
                }
                let ty = plan.fields[0].ty;
                let after = ctx.aggregation.is_some() && !ctx.in_aggregate;
                let list = if after { &mut ctx.scalars_after } else { &mut ctx.scalars_before };
                let i = list.iter().position(|p| *p == plan).unwrap_or_else(|| {
                    list.push(plan);
                    list.len() - 1
                });
                Ok(Expr::column(SCALAR + i, ty))
            }
            ExprKind::Call { .. } => self.bind_call(e, ctx),
        }
    }

    fn bind_case(
        &mut self,
        operand: Option<&ast::Expr>,
        whens: &[(ast::Expr, ast::Expr)],
        otherwise: Option<&ast::Expr>,
        ctx: &mut Context,
    ) -> Result<Expr> {
        let operand = operand.map(|o| Ok((self.bind_expr(o, ctx)?, o.span))).transpose()?;
        let mut conditions = Vec::new();
        let mut results = Vec::new();
        for (when, then) in whens {
            let bound = self.bind_expr(when, ctx)?;
            conditions.push(match &operand {
                Some((o, span)) => bind_binary(BinOp::Eq, o.clone(), *span, bound, when.span)?,
                None => expect_bool(bound, when.span, "WHEN")?,
            });
            results.push((self.bind_expr(then, ctx)?, then.span));
        }
        results.push(match otherwise {
            Some(e) => (self.bind_expr(e, ctx)?, e.span),
            None => (Expr::literal(Value::Null, Type::Unknown), Span::default()),
        });
        let (mut results, ty) = same_type(results, "CASE")?;
        let otherwise = Box::new(results.pop().expect("ELSE was pushed"));
        Ok(Expr { kind: Kind::Case { whens: conditions.into_iter().zip(results).collect(), otherwise }, ty })
    }

    fn bind_call(&mut self, e: &ast::Expr, ctx: &mut Context) -> Result<Expr> {
        let ExprKind::Call { name, args, star, distinct, filter, over } = &e.kind else {
            unreachable!("caller matched")
        };
        let agg = match name.name.as_str() {
            "count" => Some(AggFunc::Count),
            "sum" => Some(AggFunc::Sum),
            "avg" => Some(AggFunc::Avg),
            "min" => Some(AggFunc::Min),
            "max" => Some(AggFunc::Max),
            _ => None,
        };
        if let Some(over) = over {
            return self.bind_window(e, agg, over, ctx);
        }
        if let Some(func) = agg {
            if ctx.in_aggregate {
                return Err(Error::bind("Aggregates cannot be nested", e.span).hint("Aggregate in a subquery first."));
            }
            if ctx.aggregation.is_none() {
                let err = Error::bind(format!("{}() is not allowed in {}", name.name, ctx.clause), e.span);
                return Err(if ctx.clause == "WHERE" {
                    err.hint("Conditions on aggregates go into HAVING.")
                } else {
                    err
                });
            }
            ctx.in_aggregate = true;
            let bound = self.bind_agg_arg(name, args, *star, filter.as_deref(), func, ctx);
            ctx.in_aggregate = false;
            let (arg, ty) = bound?;
            // DISTINCT changes nothing for MIN and MAX.
            let distinct = *distinct && !matches!(func, AggFunc::Min | AggFunc::Max);
            let agg = Agg { func, arg, distinct, ty };
            let aggregation = ctx.aggregation.as_mut().expect("checked above");
            let i = aggregation.aggs.iter().position(|a| *a == agg).unwrap_or_else(|| {
                aggregation.aggs.push(agg);
                aggregation.aggs.len() - 1
            });
            return Ok(Expr::column(aggregation.groups.len() + i, ty));
        }
        if matches!(name.name.as_str(), "row_number" | "rank" | "dense_rank" | "lag" | "lead") {
            return Err(Error::bind(format!("{}() needs a window", name.name), e.span)
                .hint(format!("Write `{}() OVER (ORDER BY …)`.", name.name)));
        }
        if *star || *distinct || filter.is_some() {
            return Err(Error::bind(format!("`{}` is not an aggregate", name.name), e.span));
        }
        let mut bound = Vec::new();
        for arg in args {
            bound.push((self.bind_expr(arg, ctx)?, arg.span));
        }
        bind_function(name, bound, e.span)
    }

    fn bind_agg_arg(
        &mut self,
        name: &Ident,
        args: &[ast::Expr],
        star: bool,
        filter: Option<&ast::Expr>,
        func: AggFunc,
        ctx: &mut Context,
    ) -> Result<(Option<Expr>, Type)> {
        let mut arg = match args {
            [] if func == AggFunc::Count => None,
            [e] => Some(self.bind_expr(e, ctx)?),
            _ => return Err(Error::bind(format!("{}() takes one argument", name.name), name.span)),
        };
        if star && func != AggFunc::Count {
            return Err(Error::bind(format!("{}(*) does not exist", name.name), name.span).hint("Name a column."));
        }
        let arg_ty = arg.as_ref().map_or(Type::Int, |a| a.ty);
        let ty = match func {
            AggFunc::Count => Type::Int,
            AggFunc::Min | AggFunc::Max => arg_ty,
            AggFunc::Sum | AggFunc::Avg => match arg_ty {
                Type::Double => {
                    return Err(Error::bind(format!("{}() over DOUBLE is not supported", name.name), name.span)
                        .hint("Floating point sums drift when rows are removed. Use CAST(… AS DECIMAL(18,4))."));
                }
                Type::Int | Type::Unknown if func == AggFunc::Sum => Type::Int,
                Type::Decimal { scale, .. } if func == AggFunc::Sum => Type::Decimal { precision: 38, scale },
                Type::Int | Type::Decimal { .. } | Type::Unknown => Type::Double,
                _ => {
                    return Err(Error::bind(
                        format!("{}() needs numbers, not {}", name.name, arg_ty.name()),
                        name.span,
                    ));
                }
            },
        };
        if let Some(filter) = filter {
            // FILTER is a CASE that turns skipped rows into NULL, which every aggregate ignores.
            let bound = self.bind_expr(filter, ctx)?;
            let condition = expect_bool(bound, filter.span, "FILTER")?;
            let value = arg.unwrap_or_else(|| Expr::literal(Datum::Int(1), Type::Int));
            let otherwise = Box::new(Expr::literal(Value::Null, value.ty));
            arg = Some(Expr { ty: value.ty, kind: Kind::Case { whens: vec![(condition, value)], otherwise } });
        }
        Ok((arg, ty))
    }

    fn bind_window(
        &mut self,
        e: &ast::Expr,
        agg: Option<AggFunc>,
        over: &ast::WindowSpec,
        ctx: &mut Context,
    ) -> Result<Expr> {
        let ExprKind::Call { name, args, star, distinct, filter, .. } = &e.kind else { unreachable!("caller matched") };
        if !ctx.allow_windows {
            let err = Error::bind(format!("Window functions are not allowed in {}", ctx.clause), e.span);
            return Err(if ctx.clause == "WHERE" { err.hint("Filter window results with QUALIFY.") } else { err });
        }
        if *distinct {
            return Err(Error::bind("DISTINCT is not supported in window functions", e.span));
        }
        let mut partition = Vec::new();
        for p in &over.partition_by {
            partition.push(self.bind_expr(p, ctx)?);
        }
        let mut order = Vec::new();
        for o in &over.order_by {
            let expr = self.bind_expr(&o.expr, ctx)?;
            order.push(SortKey { expr, desc: o.desc, nulls_first: o.nulls_first });
        }
        let default_frame = if order.is_empty() { Frame::Whole } else { Frame::RangeToCurrent };
        let frame = over.frame.unwrap_or(default_frame);
        let (func, arg, ty) = match (name.name.as_str(), agg) {
            (_, Some(func)) => {
                let (arg, ty) = self.bind_agg_arg(name, args, *star, filter.as_deref(), func, ctx)?;
                (WindowFunc::Agg(func), arg, ty)
            }
            ("row_number", _) => (WindowFunc::RowNumber, None, Type::Int),
            ("rank", _) => (WindowFunc::Rank, None, Type::Int),
            ("dense_rank", _) => (WindowFunc::DenseRank, None, Type::Int),
            ("lag" | "lead", _) => {
                let offset = match args.get(1).map(|a| &a.kind) {
                    None => 1,
                    Some(ExprKind::Number(n)) => {
                        n.parse::<u32>().map_err(|_| Error::bind("The offset must be a whole number", args[1].span))?
                    }
                    Some(_) => return Err(Error::bind("The offset must be a constant", args[1].span)),
                };
                let [value] = &args[..args.len().min(1)] else {
                    return Err(Error::bind(format!("{}() needs a column", name.name), e.span));
                };
                if args.len() > 2 {
                    return Err(Error::bind(format!("{}() with a default is not supported", name.name), args[2].span)
                        .hint("Wrap it in COALESCE."));
                }
                let arg = self.bind_expr(value, ctx)?;
                let ty = arg.ty;
                let offset = i64::from(offset);
                (WindowFunc::Shift(if name.name == "lag" { -offset } else { offset }), Some(arg), ty)
            }
            _ => {
                return Err(Error::bind(format!("`{}` is not a window function", name.name), name.span)
                    .suggest(&name.name, FUNCTIONS));
            }
        };
        if agg.is_none() && (*star || filter.is_some()) {
            return Err(Error::bind(format!("{}() takes neither * nor FILTER", name.name), e.span));
        }
        if agg.is_none() && order.is_empty() {
            return Err(Error::bind(format!("{}() needs ORDER BY in its window", name.name), e.span)
                .hint("Without an order the result would be arbitrary."));
        }
        ctx.windows.push(WindowSlot { partition, order, call: WindowCall { func, arg, frame, ty } });
        Ok(Expr::column(WINDOW + ctx.windows.len() - 1, ty))
    }
}

// --- helpers ---

fn is_not_in(e: &ast::Expr) -> bool {
    matches!(e.kind, ExprKind::InQuery { negated: true, .. })
}

fn scope_of(plan: &Plan, table: &str) -> Scope {
    let columns = plan
        .fields
        .iter()
        .enumerate()
        .map(|(i, f)| ScopeColumn {
            table: Some(table.to_string()),
            name: f.name.clone(),
            expr: Expr::column(i, f.ty),
            merged: None,
            duplicate: false,
        })
        .collect();
    Scope { columns, outer: vec![] }
}

fn unqualified(c: &ScopeColumn) -> Expr {
    c.merged.clone().unwrap_or_else(|| c.expr.clone())
}

fn find_using(columns: &[ScopeColumn], name: &Ident, side: &str) -> Result<usize> {
    let hits: Vec<usize> =
        (0..columns.len()).filter(|i| columns[*i].name == name.name && !columns[*i].duplicate).collect();
    match hits.as_slice() {
        [i] => Ok(*i),
        [] => Err(Error::bind(format!("The {side} side of the join has no column `{}`", name.name), name.span)
            .suggest(&name.name, columns.iter().map(|c| c.name.as_str()))),
        _ => Err(Error::bind(format!("`{}` is ambiguous on the {side} side of the join", name.name), name.span)),
    }
}

fn rename(mut plan: Plan, columns: &[Ident], span: Span) -> Result<Plan> {
    if columns.is_empty() {
        return Ok(plan);
    }
    if columns.len() != plan.width() {
        return Err(Error::bind(format!("{} column names for {} columns", columns.len(), plan.width()), span));
    }
    for (field, name) in plan.fields.iter_mut().zip(columns) {
        field.name = name.name.clone();
    }
    Ok(plan)
}

pub fn visible_only(q: Query) -> Plan {
    if q.visible == q.plan.width() {
        return q.plan;
    }
    let exprs = (0..q.visible).map(|i| q.plan.column(i)).collect();
    let names = q.plan.fields[..q.visible].iter().map(|f| f.name.clone()).collect();
    q.plan.project(exprs, names)
}

fn cast_columns(plan: Plan, types: &[Type]) -> Plan {
    if plan.fields.iter().zip(types).all(|(f, t)| f.ty == *t) {
        return plan;
    }
    let exprs = types.iter().enumerate().map(|(i, t)| plan.column(i).cast(*t)).collect();
    let names = plan.fields.iter().map(|f| f.name.clone()).collect();
    plan.project(exprs, names)
}

fn ordinal(n: &str, width: usize, span: Span) -> Result<usize> {
    match n.parse::<usize>() {
        Ok(i) if (1..=width).contains(&i) => Ok(i - 1),
        _ => Err(Error::bind(format!("There is no column {n}; the list has {width}"), span)),
    }
}

fn patch(e: Expr, range: usize, f: impl Fn(usize) -> usize) -> Expr {
    e.map_columns(&mut |i, ty| Expr::column(if (range..range + (1 << 24)).contains(&i) { f(i - range) } else { i }, ty))
}

/// Moves inner columns behind the outer ones and resolves outer placeholders.
fn shift_inner(e: Expr, by: usize) -> Expr {
    e.map_columns(&mut |i, ty| Expr::column(if i >= OUTER { i - OUTER } else { i + by }, ty))
}

fn patch_window(w: &mut WindowSlot, f: &impl Fn(Expr) -> Expr) {
    let take = |e: &mut Expr| *e = f(std::mem::replace(e, Expr::literal(Value::Null, Type::Unknown)));
    w.partition.iter_mut().for_each(take);
    w.order.iter_mut().for_each(|k| take(&mut k.expr));
    w.call.arg.iter_mut().for_each(take);
}

/// Cross joins one-row subqueries onto the plan.
fn attach_scalars(mut plan: Plan, scalars: Vec<Plan>) -> Plan {
    for s in scalars {
        plan = Plan::join(plan, s, JoinKind::Inner, vec![]);
    }
    plan
}

fn nested_outer(span: Span) -> Error {
    Error::bind("A subquery inside a subquery can only use columns of the query right around it", span)
}

/// Partition, order and the numbered calls that share them.
type WindowNode = (Vec<Expr>, Vec<SortKey>, Vec<(usize, WindowCall)>);

/// Adds window operators (one per distinct partitioning and order), then QUALIFY.
fn finish(mut plan: Plan, windows: Vec<WindowSlot>, qualify: Vec<Expr>, exprs: &mut Vec<Expr>) -> Plan {
    let mut positions = vec![0; windows.len()];
    let mut nodes: Vec<WindowNode> = Vec::new();
    for (i, w) in windows.into_iter().enumerate() {
        match nodes.iter_mut().find(|(p, o, _)| *p == w.partition && *o == w.order) {
            Some(node) => node.2.push((i, w.call)),
            None => nodes.push((w.partition, w.order, vec![(i, w.call)])),
        }
    }
    for (partition, order, calls) in nodes {
        let mut fields = plan.fields.clone();
        for (offset, (i, call)) in calls.iter().enumerate() {
            positions[*i] = plan.width() + offset;
            fields.push(Field { name: format!("w{}", i + 1), ty: call.ty });
        }
        let calls = calls.into_iter().map(|(_, c)| c).collect();
        plan = Plan { node: Node::Window { input: Box::new(plan), partition, order, calls }, fields };
    }
    let fix = |e: Expr| patch(e, WINDOW, |i| positions[i]);
    *exprs = std::mem::take(exprs).into_iter().map(fix).collect();
    plan.filter(qualify.into_iter().map(fix).collect())
}

fn returns_one_row(plan: &Plan) -> bool {
    match &plan.node {
        Node::OneRow => true,
        Node::Aggregate { groups, .. } => groups.is_empty(),
        Node::Project { input, .. } | Node::Window { input, .. } => returns_one_row(input),
        Node::Join { left, right, kind: JoinKind::Inner, on } => {
            on.is_empty() && returns_one_row(left) && returns_one_row(right)
        }
        _ => false,
    }
}

/// Output aliases may be used inside QUALIFY and ORDER BY expressions when no input column has that name.
fn substitute_aliases(e: &ast::Expr, items: &[(ast::Expr, String)], scope: &Scope) -> ast::Expr {
    if let ExprKind::Column { table: None, name } = &e.kind
        && !scope.columns.iter().any(|c| c.name == name.name)
        && let Some((source, _)) = items.iter().find(|(_, n)| *n == name.name)
    {
        return source.clone();
    }
    let sub = |e: &ast::Expr| Box::new(substitute_aliases(e, items, scope));
    let kind = match &e.kind {
        ExprKind::Neg(x) => ExprKind::Neg(sub(x)),
        ExprKind::Not(x) => ExprKind::Not(sub(x)),
        ExprKind::Binary { op, left, right } => ExprKind::Binary { op: *op, left: sub(left), right: sub(right) },
        ExprKind::IsNull { expr, negated } => ExprKind::IsNull { expr: sub(expr), negated: *negated },
        ExprKind::Between { expr, low, high, negated } => {
            ExprKind::Between { expr: sub(expr), low: sub(low), high: sub(high), negated: *negated }
        }
        ExprKind::Cast { expr, to } => ExprKind::Cast { expr: sub(expr), to: *to },
        _ => return e.clone(),
    };
    ast::Expr { kind, span: e.span }
}

fn negate(e: Expr, negated: bool) -> Expr {
    if negated { Expr::bool(Kind::Not(Box::new(e))) } else { e }
}

fn bind_number(n: &str, span: Span) -> Result<Expr> {
    let scale = n.split_once('.').map_or(0, |(_, frac)| frac.len());
    let value = if scale <= 38 { types::parse_decimal(n, scale as u8) } else { None };
    let digits = n.bytes().filter(u8::is_ascii_digit).count();
    match value {
        Some(v) if digits <= 38 => {
            let ty = if n.contains('.') || i64::try_from(v).is_err() {
                Type::Decimal { precision: digits as u8, scale: scale as u8 }
            } else {
                Type::Int
            };
            Ok(Expr::literal(Datum::Int(v), ty))
        }
        _ => Err(Error::bind("This number has more than 38 digits", span)),
    }
}

fn bind_column(table: Option<&Ident>, name: &Ident, span: Span, ctx: &Context) -> Result<Expr> {
    let lookup = |columns: &[ScopeColumn]| -> Vec<Expr> {
        columns
            .iter()
            .filter(|c| c.name == name.name)
            .filter_map(|c| match table {
                Some(t) => (c.table.as_ref() == Some(&t.name)).then(|| c.expr.clone()),
                None => (!c.duplicate).then(|| unqualified(c)),
            })
            .collect()
    };
    let mut hits = lookup(&ctx.scope.columns);
    if hits.is_empty() {
        hits = lookup(&ctx.scope.outer)
            .into_iter()
            .map(|e| e.map_columns(&mut |i, ty| Expr::column(OUTER + i, ty)))
            .collect();
    }
    let columns = || ctx.scope.columns.iter().chain(&ctx.scope.outer);
    match hits.len() {
        1 => {
            if ctx.aggregation.is_some() && !ctx.in_aggregate {
                let shown = &name.name;
                return Err(Error::bind(format!("`{shown}` is neither grouped nor aggregated"), span)
                    .hint(format!("Add `{shown}` to GROUP BY or wrap it, for example max({shown}).")));
            }
            Ok(hits.remove(0))
        }
        0 => {
            if let Some(t) = table
                && !columns().any(|c| c.table.as_ref() == Some(&t.name))
            {
                return Err(Error::bind(format!("Unknown table `{}`", t.name), t.span)
                    .suggest(&t.name, columns().filter_map(|c| c.table.as_deref())));
            }
            let candidates = columns().filter(|c| table.is_none_or(|t| c.table.as_ref() == Some(&t.name)));
            Err(Error::bind(format!("Unknown column `{}`", name.name), name.span)
                .suggest(&name.name, candidates.map(|c| c.name.as_str())))
        }
        _ => {
            let table = columns().find(|c| c.name == name.name).and_then(|c| c.table.clone()).unwrap_or_default();
            Err(Error::bind(format!("`{}` exists in more than one table", name.name), span)
                .hint(format!("Say which one, for example `{table}.{}`.", name.name)))
        }
    }
}

fn bind_binary(op: BinOp, a: Expr, a_span: Span, b: Expr, b_span: Span) -> Result<Expr> {
    use BinOp::*;
    let span = a_span.to(b_span);
    let node = |op, a, b, ty| Ok(Expr { kind: Kind::Binary(op, Box::new(a), Box::new(b)), ty });
    match op {
        And | Or => {
            let parts = vec![expect_bool(a, a_span, "AND/OR")?, expect_bool(b, b_span, "AND/OR")?];
            return Ok(Expr::bool(if op == And { Kind::And(parts) } else { Kind::Or(parts) }));
        }
        Eq | Ne | Lt | Le | Gt | Ge => {
            let (a, b) = unify(a, a_span, b, b_span, "compare")?;
            return node(op, a, b, Type::Bool);
        }
        Concat => {
            if a.ty != Type::Text && b.ty != Type::Text {
                return Err(Error::bind("|| joins TEXT values", span).hint("Convert one side with CAST(… AS TEXT)."));
            }
            return node(op, a.cast(Type::Text), b.cast(Type::Text), Type::Text);
        }
        _ => {}
    }
    match (a.ty, b.ty, op) {
        (Type::Date, Type::Int, Add | Sub) | (Type::Int, Type::Date, Add) => return node(op, a, b, Type::Date),
        (Type::Date, Type::Date, Sub) => return node(op, a, b, Type::Int),
        _ => {}
    }
    let fits = |t: Type| t.is_numeric() || t == Type::Unknown;
    if !fits(a.ty) || !fits(b.ty) {
        return Err(Error::bind(format!("Cannot calculate with {} and {}", a.ty.name(), b.ty.name()), span));
    }
    if a.ty == Type::Unknown && b.ty == Type::Unknown {
        return Ok(a.cast(Type::Int));
    }
    match op {
        Div => node(op, a.cast(Type::Double), b.cast(Type::Double), Type::Double),
        Mul if a.ty != Type::Double && b.ty != Type::Double => {
            let scale = a.ty.scale() + b.ty.scale();
            if scale > 38 {
                return Err(Error::bind("The result would need more than 38 decimal places", span)
                    .hint("Round or cast one side first."));
            }
            let ty = if scale == 0
                && a.ty.scale() == 0
                && !matches!((a.ty, b.ty), (Type::Decimal { .. }, _) | (_, Type::Decimal { .. }))
            {
                Type::Int
            } else {
                Type::Decimal { precision: 38, scale }
            };
            let fix = |e: Expr| if e.ty == Type::Unknown { e.cast(Type::Int) } else { e };
            node(op, fix(a), fix(b), ty)
        }
        IntDiv if a.ty.common(b.ty).is_some_and(|t| t.scale() > 0) => {
            Err(Error::bind("`//` divides whole numbers", span).hint("Use `/` or ROUND."))
        }
        _ => {
            let (a, b) = unify(a, a_span, b, b_span, "calculate")?;
            let ty = a.ty;
            node(op, a, b, ty)
        }
    }
}

/// Casts a list of results (CASE branches, COALESCE arguments) to their common type.
fn same_type(list: Vec<(Expr, Span)>, what: &str) -> Result<(Vec<Expr>, Type)> {
    let mut ty = Type::Unknown;
    for (e, span) in &list {
        if is_text_literal(e) && !matches!(ty, Type::Unknown | Type::Text) {
            continue;
        }
        ty = ty
            .common(e.ty)
            .ok_or_else(|| Error::bind(format!("{what} mixes {} and {}", ty.name(), e.ty.name()), *span))?;
    }
    let list = list.into_iter().map(|(e, span)| coerce(e, ty, span)).collect::<Result<_>>()?;
    Ok((list, ty))
}

fn bind_function(name: &Ident, args: Vec<(Expr, Span)>, span: Span) -> Result<Expr> {
    let count = |allowed: std::ops::RangeInclusive<usize>| {
        if allowed.contains(&args.len()) {
            return Ok(());
        }
        let wanted = if allowed.start() == allowed.end() {
            allowed.start().to_string()
        } else {
            format!("{} to {}", allowed.start(), allowed.end())
        };
        Err(Error::bind(format!("{}() takes {wanted} arguments, not {}", name.name, args.len()), span))
    };
    // Checks one argument type; text literals adapt, so year('2026-01-01') works.
    let need = |i: usize, ty: Type| -> Result<Expr> {
        let (e, span) = &args[i];
        if e.ty == ty || e.ty == Type::Unknown || is_text_literal(e) {
            return coerce(e.clone(), ty, *span);
        }
        Err(Error::bind(format!("{}() needs {} here, not {}", name.name, ty.name(), e.ty.name()), *span))
    };
    let call = |f: Func, args: Vec<Expr>, ty: Type| Ok(Expr { kind: Kind::Call(f, args), ty });
    match name.name.as_str() {
        "abs" => {
            count(1..=1)?;
            let e = args[0].0.clone();
            if !e.ty.is_numeric() {
                return Err(Error::bind(format!("abs() needs a number, not {}", e.ty.name()), args[0].1));
            }
            let ty = e.ty;
            call(Func::Abs, vec![e], ty)
        }
        "upper" | "lower" | "trim" => {
            count(1..=1)?;
            let f = match name.name.as_str() {
                "upper" => Func::Upper,
                "lower" => Func::Lower,
                _ => Func::Trim,
            };
            call(f, vec![need(0, Type::Text)?], Type::Text)
        }
        "length" | "len" => {
            count(1..=1)?;
            call(Func::Length, vec![need(0, Type::Text)?], Type::Int)
        }
        "substr" | "substring" => {
            count(2..=3)?;
            let mut list = vec![need(0, Type::Text)?, need(1, Type::Int)?];
            if args.len() == 3 {
                list.push(need(2, Type::Int)?);
            }
            call(Func::Substr, list, Type::Text)
        }
        "replace" => {
            count(3..=3)?;
            call(Func::Replace, vec![need(0, Type::Text)?, need(1, Type::Text)?, need(2, Type::Text)?], Type::Text)
        }
        "starts_with" => {
            count(2..=2)?;
            call(Func::StartsWith, vec![need(0, Type::Text)?, need(1, Type::Text)?], Type::Bool)
        }
        "round" => {
            count(1..=2)?;
            let e = args[0].0.clone();
            let digits = match args.get(1).map(|(e, _)| &e.kind) {
                None => 0,
                Some(Kind::Literal(Datum::Int(n))) if (0..=15).contains(n) => *n as u8,
                Some(_) => return Err(Error::bind("round() needs a constant from 0 to 15 as digits", args[1].1)),
            };
            match e.ty {
                Type::Double => {
                    let digits = Expr::literal(Datum::Int(i128::from(digits)), Type::Int);
                    call(Func::Round, vec![e, digits], Type::Double)
                }
                Type::Decimal { precision, scale } if digits < scale => {
                    call(Func::Round, vec![e], Type::Decimal { precision, scale: digits })
                }
                t if t.is_numeric() => Ok(e),
                t => Err(Error::bind(format!("round() needs a number, not {}", t.name()), args[0].1)),
            }
        }
        "year" | "month" | "day" | "quarter" => {
            count(1..=1)?;
            let f = match name.name.as_str() {
                "year" => Func::Year,
                "month" => Func::Month,
                "day" => Func::Day,
                _ => Func::Quarter,
            };
            call(f, vec![need(0, Type::Date)?], Type::Int)
        }
        "date_trunc" => {
            count(2..=2)?;
            let f = match &args[0].0.kind {
                Kind::Literal(Datum::Text(t)) => match t.to_lowercase().as_str() {
                    "year" => Func::TruncYear,
                    "quarter" => Func::TruncQuarter,
                    "month" => Func::TruncMonth,
                    _ => return Err(Error::bind("date_trunc() knows 'year', 'quarter' and 'month'", args[0].1)),
                },
                _ => return Err(Error::bind("The unit must be a constant like 'month'", args[0].1)),
            };
            call(f, vec![need(1, Type::Date)?], Type::Date)
        }
        "greatest" | "least" | "coalesce" | "ifnull" => {
            if args.is_empty() {
                return Err(Error::bind(format!("{}() needs arguments", name.name), span));
            }
            let (list, ty) = same_type(args, &name.name)?;
            match name.name.as_str() {
                "greatest" => call(Func::Greatest, list, ty),
                "least" => call(Func::Least, list, ty),
                _ => Ok(Expr { kind: Kind::Coalesce(list), ty }),
            }
        }
        "nullif" => {
            count(2..=2)?;
            let (value, ty) = (args[0].0.clone(), args[0].0.ty);
            let equal = bind_binary(BinOp::Eq, value.clone(), args[0].1, args[1].0.clone(), args[1].1)?;
            let null = Expr::literal(Value::Null, ty);
            Ok(Expr { kind: Kind::Case { whens: vec![(equal, null)], otherwise: Box::new(value) }, ty })
        }
        "if" | "iif" => {
            count(3..=3)?;
            let condition = expect_bool(args[0].0.clone(), args[0].1, "IF")?;
            let (mut list, ty) = same_type(args[1..].to_vec(), "IF")?;
            let otherwise = Box::new(list.remove(1));
            Ok(Expr { kind: Kind::Case { whens: vec![(condition, list.remove(0))], otherwise }, ty })
        }
        "concat" => {
            // Unlike ||, concat() skips NULLs.
            let empty = || Expr::literal(Datum::Text("".into()), Type::Text);
            let mut out = empty();
            for (e, _) in args {
                let part = Expr { kind: Kind::Coalesce(vec![e.cast(Type::Text), empty()]), ty: Type::Text };
                out = Expr { kind: Kind::Binary(BinOp::Concat, Box::new(out), Box::new(part)), ty: Type::Text };
            }
            Ok(out)
        }
        _ => Err(Error::bind(format!("Unknown function `{}`", name.name), name.span).suggest(&name.name, FUNCTIONS)),
    }
}
