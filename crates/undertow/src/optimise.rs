//! Rewrites a logical plan into an equivalent one with less state and smaller deltas.
//!
//! 1. Fold constants.
//! 2. Push predicates towards the tables, turn comma joins into keyed joins, and outer joins into inner ones where a
//!    predicate rejects the padded rows anyway.
//! 3. Reorder inner joins that would otherwise build a cross product.
//! 4. Drop columns nobody reads, so that joins store less.

use crate::codec::Row;
use crate::expr::{Expr, Kind};
use crate::plan::{Agg, Node, Plan, Query, SortKey, WindowCall, WindowFunc};
use crate::sql::ast::{BinOp, Frame, JoinKind, SetOp};
use crate::types::{Datum, Type, Value};

pub fn optimise(query: Query) -> Query {
    let Query { plan, visible, order } = query;
    let plan = push(fold_plan(plan), vec![]);
    let plan = reorder(plan);
    let all: Vec<usize> = (0..plan.width()).collect();
    Query { plan: prune(plan, &all), visible, order }
}

// --- constant folding ---

fn fold(e: Expr) -> Expr {
    e.transform(&mut |e| {
        if matches!(e.kind, Kind::Literal(_) | Kind::Column(_)) {
            return e;
        }
        if e.children().iter().all(|c| matches!(c.kind, Kind::Literal(_))) {
            let mut ends = Vec::new();
            // A failing constant (1e38 * 10) stays: it must only fail if a row reaches it.
            if let Ok(value) = e.eval(Row::split(&[], &mut ends)) {
                let value = value.into_owned();
                return Expr::literal(value, e.ty);
            }
            return e;
        }
        match e.kind {
            Kind::And(parts) => simplify(parts, true),
            Kind::Or(parts) => simplify(parts, false),
            kind => Expr { kind, ty: e.ty },
        }
    })
}

/// Drops neutral operands of AND (`neutral` = true) and OR, and short-circuits on the dominant one.
fn simplify(parts: Vec<Expr>, neutral: bool) -> Expr {
    let is = |e: &Expr, b: bool| e.kind == Kind::Literal(Value::Bool(b));
    if parts.iter().any(|e| is(e, !neutral)) {
        return Expr::literal(Value::Bool(!neutral), Type::Bool);
    }
    let mut parts: Vec<Expr> = parts.into_iter().filter(|e| !is(e, neutral)).collect();
    match parts.len() {
        0 => Expr::literal(Value::Bool(neutral), Type::Bool),
        1 => parts.remove(0),
        _ => Expr::bool(if neutral { Kind::And(parts) } else { Kind::Or(parts) }),
    }
}

fn map_inputs(plan: Plan, f: &mut impl FnMut(Plan) -> Plan) -> Plan {
    let mut one = |p: Box<Plan>| Box::new(f(*p));
    let node = match plan.node {
        n @ (Node::Scan { .. } | Node::OneRow) => n,
        Node::Filter { input, predicate } => Node::Filter { input: one(input), predicate },
        Node::Project { input, exprs } => Node::Project { input: one(input), exprs },
        Node::Join { left, right, kind, on } => Node::Join { left: one(left), right: one(right), kind, on },
        Node::Aggregate { input, groups, aggs } => Node::Aggregate { input: one(input), groups, aggs },
        Node::Set { op, all, left, right } => Node::Set { op, all, left: one(left), right: one(right) },
        Node::Distinct { input } => Node::Distinct { input: one(input) },
        Node::TopK { input, keys, limit, offset } => Node::TopK { input: one(input), keys, limit, offset },
        Node::Window { input, partition, order, calls } => Node::Window { input: one(input), partition, order, calls },
    };
    Plan { node, fields: plan.fields }
}

fn fold_plan(plan: Plan) -> Plan {
    let plan = map_inputs(plan, &mut fold_plan);
    let node = match plan.node {
        Node::Filter { input, predicate } => Node::Filter { input, predicate: fold(predicate) },
        Node::Project { input, exprs } => Node::Project { input, exprs: exprs.into_iter().map(fold).collect() },
        Node::Join { left, right, kind, on } => {
            Node::Join { left, right, kind, on: on.into_iter().flat_map(|e| fold(e).conjuncts()).collect() }
        }
        n => n,
    };
    Plan { node, fields: plan.fields }
}

// --- predicate pushdown ---

fn columns(e: &Expr) -> Vec<usize> {
    let mut out = Vec::new();
    e.columns(&mut out);
    out
}

fn substitute(e: Expr, exprs: &[Expr]) -> Expr {
    e.map_columns(&mut |i, _| exprs[i].clone())
}

/// Pushes `preds` (conjuncts over the plan's output) as deep as they go.
fn push(plan: Plan, preds: Vec<Expr>) -> Plan {
    // A predicate that can fail stays put: further down it might see rows that would have been filtered out.
    let (stay, mut preds): (Vec<_>, Vec<_>) = preds.into_iter().partition(Expr::can_fail);
    let Plan { node, fields } = plan;
    let wrap = |node, above: Vec<Expr>| Plan { node, fields: fields.clone() }.filter(above);
    let out = match node {
        Node::Filter { input, predicate } => {
            preds.extend(predicate.conjuncts());
            push(*input, preds)
        }
        Node::Project { input, exprs } => {
            let (down, above): (Vec<Expr>, Vec<Expr>) =
                preds.into_iter().partition(|p| !substitute(p.clone(), &exprs).can_fail());
            let down = down.into_iter().map(|p| fold(substitute(p, &exprs))).collect();
            wrap(Node::Project { input: Box::new(push(*input, down)), exprs }, above)
        }
        Node::Join { left, right, kind, on } => return push_join(*left, *right, kind, on, preds, fields).filter(stay),
        Node::Aggregate { input, groups, aggs } => {
            // Only conditions on group columns; and never below a global aggregate, which returns a row regardless.
            let (down, above): (Vec<Expr>, Vec<Expr>) = preds.into_iter().partition(|p| {
                let c = columns(p);
                !c.is_empty() && c.iter().all(|i| *i < groups.len()) && !substitute_ok(p, &groups).can_fail()
            });
            let down = down.into_iter().map(|p| fold(substitute_ok(&p, &groups))).collect();
            wrap(Node::Aggregate { input: Box::new(push(*input, down)), groups, aggs }, above)
        }
        Node::Set { op, all, left, right } => {
            let left = Box::new(push(*left, preds.clone()));
            wrap(Node::Set { op, all, left, right: Box::new(push(*right, preds)) }, vec![])
        }
        Node::Distinct { input } => wrap(Node::Distinct { input: Box::new(push(*input, preds)) }, vec![]),
        Node::TopK { input, keys, limit, offset } => {
            wrap(Node::TopK { input: Box::new(push(*input, vec![])), keys, limit, offset }, preds)
        }
        Node::Window { input, partition, order, calls } => {
            // A condition on partition columns removes whole partitions, so it may run first.
            let by: Vec<usize> = partition.iter().filter_map(Expr::as_column).collect();
            let (down, above): (Vec<Expr>, Vec<Expr>) = preds.into_iter().partition(|p| {
                let c = columns(p);
                !c.is_empty() && c.iter().all(|i| by.contains(i))
            });
            wrap(Node::Window { input: Box::new(push(*input, down)), partition, order, calls }, above)
        }
        n @ (Node::Scan { .. } | Node::OneRow) => wrap(n, preds),
    };
    out.filter(stay)
}

fn substitute_ok(e: &Expr, exprs: &[Expr]) -> Expr {
    substitute(e.clone(), exprs)
}

fn push_join(
    left: Plan,
    right: Plan,
    mut kind: JoinKind,
    on: Vec<Expr>,
    preds: Vec<Expr>,
    fields: Vec<crate::plan::Field>,
) -> Plan {
    let split = left.width();
    let width = split + right.width();
    // Outer joins whose padded rows cannot survive the WHERE clause are simpler joins.
    let rejects = |range: std::ops::Range<usize>| preds.iter().any(|p| never_true_if_null(p, &range));
    if matches!(kind, JoinKind::Left | JoinKind::Full) && rejects(split..width) {
        kind = if kind == JoinKind::Full { JoinKind::Right } else { JoinKind::Inner };
    }
    if matches!(kind, JoinKind::Right | JoinKind::Full) && rejects(0..split) {
        kind = if kind == JoinKind::Full { JoinKind::Left } else { JoinKind::Inner };
    }
    let only_left = |e: &Expr| columns(e).iter().all(|i| *i < split);
    let only_right = |e: &Expr| columns(e).iter().all(|i| *i >= split);
    let (mut to_left, mut to_right, mut keep, mut above) = (vec![], vec![], vec![], vec![]);
    for p in preds {
        if kind == JoinKind::Inner {
            if only_left(&p) {
                to_left.push(p);
            } else if only_right(&p) {
                to_right.push(p);
            } else {
                keep.push(p);
            }
        } else if only_left(&p) && matches!(kind, JoinKind::Left | JoinKind::Semi | JoinKind::Anti) {
            to_left.push(p);
        } else if only_right(&p) && kind == JoinKind::Right {
            to_right.push(p);
        } else {
            above.push(p);
        }
    }
    for e in on {
        // ON of an outer join decides about matching, not about which rows of the preserved side survive.
        let left_ok = matches!(kind, JoinKind::Inner | JoinKind::Right | JoinKind::Semi);
        let right_ok = !matches!(kind, JoinKind::Right | JoinKind::Full);
        if e.can_fail() {
            keep.push(e);
        } else if only_right(&e) && right_ok {
            to_right.push(e);
        } else if only_left(&e) && left_ok {
            to_left.push(e);
        } else {
            keep.push(e);
        }
    }
    let to_right = to_right.into_iter().map(|e| e.shift(-(split as isize))).collect();
    let node =
        Node::Join { left: Box::new(push(left, to_left)), right: Box::new(push(right, to_right)), kind, on: keep };
    Plan { node, fields }.filter(above)
}

/// Whether the predicate cannot be true when all columns in `range` are NULL.
fn never_true_if_null(p: &Expr, range: &std::ops::Range<usize>) -> bool {
    let nulled = p.clone().map_columns(&mut |i, ty| {
        if range.contains(&i) { Expr::literal(Value::Null, ty) } else { Expr::column(i, ty) }
    });
    fn always_null(e: &Expr) -> bool {
        match &e.kind {
            Kind::Literal(v) => v.is_null(),
            Kind::Cast(e) | Kind::Not(e) | Kind::Neg(e) => always_null(e),
            Kind::Binary(_, a, b) => always_null(a) || always_null(b),
            Kind::InList(e, _) => always_null(e),
            Kind::Like { expr, pattern, .. } => always_null(expr) || always_null(pattern),
            _ => false,
        }
    }
    fn never_true(e: &Expr) -> bool {
        always_null(e)
            || match &e.kind {
                Kind::Literal(v) => *v != Datum::Bool(true),
                Kind::And(parts) => parts.iter().any(never_true),
                Kind::Or(parts) => parts.iter().all(never_true),
                Kind::Not(inner) => matches!(&inner.kind, Kind::IsNull(x) if always_null(x)),
                _ => false,
            }
    }
    never_true(&nulled)
}

// --- join order ---

fn is_equi(e: &Expr, a: &dyn Fn(usize) -> bool, b: &dyn Fn(usize) -> bool) -> bool {
    let Kind::Binary(BinOp::Eq, l, r) = &e.kind else { return false };
    let side = |e: &Expr, f: &dyn Fn(usize) -> bool| {
        let c = columns(e);
        !c.is_empty() && c.into_iter().all(f)
    };
    (side(l, a) && side(r, b)) || (side(l, b) && side(r, a))
}

/// Collects the leaves of a tree of inner joins together with all conditions, in global column numbers.
fn flatten(plan: Plan, offset: usize, leaves: &mut Vec<(usize, Plan)>, on: &mut Vec<Expr>) {
    match plan.node {
        Node::Join { left, right, kind: JoinKind::Inner, on: conjuncts } => {
            on.extend(conjuncts.into_iter().map(|e| e.shift(offset as isize)));
            let split = left.width();
            flatten(*left, offset, leaves, on);
            flatten(*right, offset + split, leaves, on);
        }
        node => leaves.push((offset, Plan { node, fields: plan.fields })),
    }
}

fn has_cross_join(plan: &Plan) -> bool {
    let Node::Join { left, right, kind: JoinKind::Inner, on } = &plan.node else { return false };
    let split = left.width();
    !on.iter().any(|e| is_equi(e, &|i| i < split, &|i| i >= split)) || has_cross_join(left) || has_cross_join(right)
}

/// Joins that already have an equality condition keep the order the user wrote.
fn reorder(plan: Plan) -> Plan {
    if !has_cross_join(&plan) {
        return map_inputs(plan, &mut reorder);
    }
    let fields = plan.fields.clone();
    let (mut leaves, mut on) = (Vec::new(), Vec::new());
    flatten(plan, 0, &mut leaves, &mut on);
    let mut leaves: Vec<(usize, Plan)> = leaves.into_iter().map(|(o, p)| (o, reorder(p))).collect();
    let (first_offset, mut joined) = leaves.remove(0);
    // position[i] = original global column at output position i
    let mut positions: Vec<usize> = (first_offset..first_offset + joined.width()).collect();
    while !leaves.is_empty() {
        let connected = leaves.iter().position(|(offset, p)| {
            let range = *offset..offset + p.width();
            on.iter().any(|e| is_equi(e, &|i| positions.contains(&i), &|i| range.contains(&i)))
        });
        let (offset, leaf) = leaves.remove(connected.unwrap_or(0));
        positions.extend(offset..offset + leaf.width());
        let ready = |e: &Expr| columns(e).iter().all(|i| positions.contains(i));
        let (now, later): (Vec<Expr>, Vec<Expr>) = on.into_iter().partition(ready);
        on = later;
        joined = Plan::join(joined, leaf, JoinKind::Inner, now.into_iter().map(|e| remap(e, &positions)).collect());
    }
    let back: Vec<Expr> = (0..fields.len())
        .map(|i| Expr::column(positions.iter().position(|p| *p == i).expect("every column is joined"), fields[i].ty))
        .collect();
    Plan { node: Node::Project { input: Box::new(joined), exprs: back }, fields }
}

// --- column pruning ---

/// Rewrites column numbers to positions within `kept`.
fn remap(e: Expr, kept: &[usize]) -> Expr {
    e.map_columns(&mut |i, ty| Expr::column(kept.iter().position(|k| *k == i).expect("column was kept"), ty))
}

/// Projects `plan`, whose columns are `have`, to `want`.
fn select(plan: Plan, have: &[usize], want: &[usize]) -> Plan {
    if have == want {
        return plan;
    }
    let at: Vec<usize> =
        want.iter().map(|w| have.iter().position(|h| h == w).expect("wanted columns are kept")).collect();
    let names = at.iter().map(|i| plan.fields[*i].name.clone()).collect();
    if let Node::Project { input, exprs } = plan.node {
        let exprs = at.iter().map(|i| exprs[*i].clone()).collect();
        return input.project(exprs, names);
    }
    let exprs = at.iter().map(|i| plan.column(*i)).collect();
    plan.project(exprs, names)
}

fn union(want: &[usize], exprs: &[&Expr], limit: usize) -> Vec<usize> {
    let mut all: Vec<usize> = want.to_vec();
    exprs.iter().for_each(|e| e.columns(&mut all));
    all.retain(|i| *i < limit);
    all.sort_unstable();
    all.dedup();
    all
}

/// Returns an equivalent plan whose output is exactly the columns `want`.
fn prune(plan: Plan, want: &[usize]) -> Plan {
    let width = plan.width();
    let all: Vec<usize> = (0..width).collect();
    let fields = plan.fields;
    let pick = |kept: &[usize]| kept.iter().map(|i| fields[*i].clone()).collect::<Vec<_>>();
    match plan.node {
        node @ (Node::Scan { .. } | Node::OneRow) => select(Plan { node, fields }, &all, want),
        Node::Filter { input, predicate } => {
            let kept = union(want, &[&predicate], width);
            let node = Node::Filter { predicate: remap(predicate, &kept), input: Box::new(prune(*input, &kept)) };
            select(Plan { node, fields: pick(&kept) }, &kept, want)
        }
        Node::Project { input, exprs } => {
            let exprs: Vec<Expr> = want.iter().map(|i| exprs[*i].clone()).collect();
            let kept = union(&[], &exprs.iter().collect::<Vec<_>>(), input.width());
            let input = prune(*input, &kept);
            let exprs: Vec<Expr> = exprs.into_iter().map(|e| remap(e, &kept)).collect();
            // Column selections on top of another projection collapse into it.
            if let Node::Project { input: inner, exprs: below } = &input.node
                && (exprs.iter().all(|e| e.as_column().is_some()) || below.iter().all(|e| e.as_column().is_some()))
            {
                let exprs = exprs.into_iter().map(|e| substitute(e, below)).collect();
                return Plan { node: Node::Project { input: inner.clone(), exprs }, fields: pick(want) };
            }
            Plan { node: Node::Project { input: Box::new(input), exprs }, fields: pick(want) }
        }
        Node::Join { left, right, kind, on } => {
            let split = left.width();
            let total = split + right.width();
            let kept = union(want, &on.iter().collect::<Vec<_>>(), total);
            let (l, r): (Vec<usize>, Vec<usize>) = kept.iter().partition(|i| **i < split);
            let right_columns: Vec<usize> = r.iter().map(|i| i - split).collect();
            let on = on.into_iter().map(|e| remap(e, &kept)).collect();
            let joined = Plan::join(prune(*left, &l), prune(*right, &right_columns), kind, on);
            let have = if matches!(kind, JoinKind::Semi | JoinKind::Anti) { l } else { kept };
            let mut joined = joined;
            for (f, i) in joined.fields.iter_mut().zip(&have) {
                f.name = fields[*i].name.clone();
            }
            select(joined, &have, want)
        }
        Node::Aggregate { input, groups, aggs } => {
            let n = groups.len();
            let mut kept: Vec<usize> = (0..n).collect();
            kept.extend((n..width).filter(|i| want.contains(i)));
            let aggs: Vec<Agg> = kept[n..].iter().map(|i| aggs[i - n].clone()).collect();
            let read: Vec<&Expr> = groups.iter().chain(aggs.iter().filter_map(|a| a.arg.as_ref())).collect();
            let below = union(&[], &read, input.width());
            let groups = groups.into_iter().map(|e| remap(e, &below)).collect();
            let aggs = aggs.into_iter().map(|a| Agg { arg: a.arg.map(|e| remap(e, &below)), ..a }).collect();
            let node = Node::Aggregate { input: Box::new(prune(*input, &below)), groups, aggs };
            select(Plan { node, fields: pick(&kept) }, &kept, want)
        }
        Node::Set { op: SetOp::Union, all: true, left, right } => {
            let (left, right) = (Box::new(prune(*left, want)), Box::new(prune(*right, want)));
            Plan { node: Node::Set { op: SetOp::Union, all: true, left, right }, fields: pick(want) }
        }
        Node::Set { op, all: keep_all, left, right } => {
            let (left, right) = (Box::new(prune(*left, &all)), Box::new(prune(*right, &all)));
            select(Plan { node: Node::Set { op, all: keep_all, left, right }, fields }, &all, want)
        }
        Node::Distinct { input } => {
            let node = Node::Distinct { input: Box::new(prune(*input, &all)) };
            select(Plan { node, fields }, &all, want)
        }
        Node::TopK { input, keys, limit, offset } => {
            let kept = union(want, &keys.iter().map(|k| &k.expr).collect::<Vec<_>>(), width);
            let keys = keys.into_iter().map(|k| SortKey { expr: remap(k.expr, &kept), ..k }).collect();
            let node = Node::TopK { input: Box::new(prune(*input, &kept)), keys, limit, offset };
            select(Plan { node, fields: pick(&kept) }, &kept, want)
        }
        Node::Window { input, partition, order, calls } => {
            let base = input.width();
            let used: Vec<usize> = (base..width).filter(|i| want.contains(i)).collect();
            let calls: Vec<WindowCall> = used.iter().map(|i| calls[i - base].clone()).collect();
            if calls.is_empty() {
                return prune(*input, want);
            }
            let kept = if calls.iter().any(|c| depends_on_ties(c)) {
                // Rows with equal sort keys are ordered by the whole input row, so the row must stay whole.
                (0..base).collect()
            } else {
                let mut read: Vec<&Expr> = partition.iter().collect();
                read.extend(order.iter().map(|k| &k.expr));
                read.extend(calls.iter().filter_map(|c| c.arg.as_ref()));
                union(want, &read, base)
            };
            let fix = |e: Expr| remap(e, &kept);
            let partition = partition.into_iter().map(fix).collect();
            let order = order.into_iter().map(|k| SortKey { expr: fix(k.expr), ..k }).collect();
            let calls = calls.into_iter().map(|c| WindowCall { arg: c.arg.map(fix), ..c }).collect();
            let have: Vec<usize> = kept.iter().chain(&used).copied().collect();
            let node = Node::Window { input: Box::new(prune(*input, &kept)), partition, order, calls };
            select(Plan { node, fields: pick(&have) }, &have, want)
        }
    }
}

fn depends_on_ties(c: &WindowCall) -> bool {
    match c.func {
        WindowFunc::Rank | WindowFunc::DenseRank => false,
        WindowFunc::RowNumber | WindowFunc::Shift(_) => true,
        WindowFunc::Agg(_) => matches!(c.frame, Frame::RowsToCurrent | Frame::RowsPreceding(_)),
    }
}
