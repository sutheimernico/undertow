//! Turns a logical plan into a dataflow. Structurally equal operators are shared, so a CTE used twice or a self join
//! keeps its state only once.

use std::collections::HashMap;

use crate::batch::Batch;
use crate::expr::{Expr, Kind};
use crate::flow::*;
use crate::plan::{self, Field, Node as P, Plan, SortKey};
use crate::sql::ast::{BinOp, JoinKind, SetOp};

pub fn lower(query: &plan::Query) -> Flow {
    let mut b = Builder::default();
    let input = b.lower(&query.plan);
    let order =
        query.order.iter().map(|k| sort_column(k, |e| e.as_column().expect("sort keys are output columns"))).collect();
    b.nodes.push(Node {
        op: Op::Output(Output::new(order)),
        inputs: vec![input],
        label: "Result".into(),
        fields: query.plan.fields.clone(),
        out: Batch::default(),
        stats: Stats::default(),
    });
    Flow::new(b.nodes, b.relations)
}

#[derive(Default)]
struct Builder {
    nodes: Vec<Node>,
    relations: Vec<usize>,
    shared: HashMap<String, usize>,
}

fn sort_column(k: &SortKey, column: impl Fn(&Expr) -> usize) -> SortColumn {
    SortColumn { column: column(&k.expr), desc: k.desc, nulls_first: k.nulls_first }
}

/// Positions of plain column references, if all expressions are.
fn plain_columns(exprs: &[Expr]) -> Option<Vec<usize>> {
    exprs.iter().map(Expr::as_column).collect()
}

fn named(exprs: &[Expr], fields: &[Field]) -> Vec<Field> {
    exprs.iter().map(|e| Field { name: plan::show(e, fields), ty: e.ty }).collect()
}

impl Builder {
    /// `signature` must describe the operator completely; equal signatures over equal inputs share one node.
    fn add(&mut self, signature: String, op: Op, inputs: Vec<Input>, label: String) -> Input {
        let key = format!("{inputs:?} {signature}");
        if let Some(i) = self.shared.get(&key) {
            return Input::Node(*i);
        }
        self.nodes.push(Node { op, inputs, label, fields: vec![], out: Batch::default(), stats: Stats::default() });
        self.shared.insert(key, self.nodes.len() - 1);
        Input::Node(self.nodes.len() - 1)
    }

    /// Names the output columns of a node, unless an equal node already did.
    fn describe(&mut self, input: Input, fields: impl FnOnce() -> Vec<Field>) -> Input {
        if let Input::Node(n) = input
            && self.nodes[n].fields.is_empty()
        {
            self.nodes[n].fields = fields();
        }
        input
    }

    fn map(&mut self, input: Input, predicate: Option<&Expr>, exprs: Option<&[Expr]>, label: String) -> Input {
        let signature = format!("map {predicate:?} {exprs:?}");
        let op = Op::Map(Map { predicate: predicate.cloned(), exprs: exprs.map(<[Expr]>::to_vec) });
        self.add(signature, op, vec![input], label)
    }

    /// Makes sure every expression is a column of the returned input, appending computed ones where needed.
    fn columns_for(&mut self, input: Input, fields: &[Field], exprs: &[&Expr]) -> (Input, Vec<usize>) {
        let mut all: Vec<Expr> = fields.iter().enumerate().map(|(i, f)| Expr::column(i, f.ty)).collect();
        let positions = exprs
            .iter()
            .map(|e| {
                all.iter().position(|x| x == *e).unwrap_or_else(|| {
                    all.push((*e).clone());
                    all.len() - 1
                })
            })
            .collect();
        if all.len() == fields.len() {
            return (input, positions);
        }
        let added: Vec<String> = all[fields.len()..].iter().map(|e| plan::show(e, fields)).collect();
        let node = self.map(input, None, Some(&all), format!("compute {}", added.join(", ")));
        (self.describe(node, || named(&all, fields)), positions)
    }

    fn lower(&mut self, plan: &Plan) -> Input {
        let node = self.lower_node(plan);
        self.describe(node, || plan.fields.clone())
    }

    fn lower_node(&mut self, plan: &Plan) -> Input {
        match &plan.node {
            P::Scan { relation, .. } => {
                let i = self.relations.iter().position(|r| r == relation).unwrap_or_else(|| {
                    self.relations.push(*relation);
                    self.relations.len() - 1
                });
                Input::Relation(i)
            }
            P::OneRow => self.add("one".into(), Op::One { emitted: false }, vec![], "one row".into()),
            P::Filter { input, predicate } => {
                let label = plan::show(predicate, &input.fields);
                let input = self.lower(input);
                self.map(input, Some(predicate), None, label)
            }
            P::Project { input, exprs } => self.lower_project(input, exprs),
            P::Join { left, right, kind, on } => self.lower_join(left, right, *kind, on, None),
            P::Aggregate { input, groups, aggs } => {
                let fields = &input.fields;
                let label = plan.label().trim_start_matches("Aggregate ").to_string();
                // Lay the input out as group columns followed by the distinct arguments.
                let mut exprs = groups.clone();
                let mut specs = Vec::new();
                for agg in aggs {
                    let arg = agg.arg.as_ref().map(|e| {
                        exprs[groups.len()..].iter().position(|x| x == e).map_or_else(
                            || {
                                exprs.push(e.clone());
                                exprs.len() - 1
                            },
                            |i| i + groups.len(),
                        )
                    });
                    let scale = agg.arg.as_ref().map_or(0, |e| e.ty.scale());
                    specs.push(AggSpec { func: agg.func, arg, distinct: agg.distinct, scale });
                }
                let same =
                    exprs.len() == fields.len() && exprs.iter().enumerate().all(|(i, e)| e.as_column() == Some(i));
                let input = if same {
                    self.lower(input)
                } else {
                    let node = self.lower_project(input, &exprs);
                    self.describe(node, || named(&exprs, fields))
                };
                let signature = format!("aggregate {} {specs:?}", groups.len());
                self.add(signature, Op::Aggregate(Box::new(Aggregate::new(groups.len(), specs))), vec![input], label)
            }
            P::Set { op, all, left, right } => {
                let inputs = vec![self.lower(left), self.lower(right)];
                if *op == SetOp::Union {
                    let both = self.add("plus".into(), Op::Plus, inputs, "union all".into());
                    self.describe(both, || plan.fields.clone());
                    return if *all { both } else { self.distinct(both) };
                }
                let name = format!("{op:?}{}", if *all { " all" } else { "" }).to_lowercase();
                self.add(name.clone(), Op::Threshold(Threshold::new(Some((*op, *all)))), inputs, name)
            }
            P::Distinct { input } => {
                let input = self.lower(input);
                self.distinct(input)
            }
            P::TopK { input, keys, limit, offset } => {
                let label = plan.label().trim_start_matches("Top ").to_string();
                let source = self.lower(input);
                let exprs: Vec<&Expr> = keys.iter().map(|k| &k.expr).collect();
                let (source, positions) = self.columns_for(source, &input.fields, &exprs);
                let order: Vec<SortColumn> = keys.iter().zip(&positions).map(|(k, p)| sort_column(k, |_| *p)).collect();
                let signature = format!("top {order:?} {limit:?} {offset}");
                let top = self.add(signature, Op::TopK(TopK::new(order, *limit, *offset)), vec![source], label);
                self.inherit(top, source, &input.fields);
                self.trim(top, &positions, &input.fields)
            }
            P::Window { input, partition, order, calls } => {
                let label = plan.label().trim_start_matches("Window ").to_string();
                let source = self.lower(input);
                let width = input.fields.len();
                let mut exprs: Vec<&Expr> = partition.iter().collect();
                exprs.extend(order.iter().map(|k| &k.expr));
                exprs.extend(calls.iter().filter_map(|c| c.arg.as_ref()));
                let (source, positions) = self.columns_for(source, &input.fields, &exprs);
                let (by, rest) = positions.split_at(partition.len());
                let (sort, args) = rest.split_at(order.len());
                let order: Vec<SortColumn> = order.iter().zip(sort).map(|(k, p)| sort_column(k, |_| *p)).collect();
                let mut args = args.iter().copied();
                let spec = |c: &plan::WindowCall| WindowSpec {
                    func: c.func,
                    arg: c.arg.as_ref().and_then(|_| args.next()),
                    frame: c.frame,
                    scale: c.arg.as_ref().map_or(0, |e| e.ty.scale()),
                };
                let specs: Vec<WindowSpec> = calls.iter().map(spec).collect();
                let partition = by.to_vec();
                let signature = format!("window {partition:?} {order:?} {specs:?}");
                let window = self.add(signature, Op::Window(Window::new(partition, order, specs)), vec![source], label);
                let source_width = positions.iter().map(|p| p + 1).max().unwrap_or(0).max(width);
                if source_width == width {
                    return window;
                }
                self.inherit(window, source, &input.fields);
                if let Input::Node(n) = window {
                    self.nodes[n].fields.extend_from_slice(&plan.fields[width..]);
                }
                // Drop the computed helper columns between the input and the window results.
                let keep: Vec<Expr> = plan
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| Expr::column(if i < width { i } else { i - width + source_width }, f.ty))
                    .collect();
                self.map(window, None, Some(&keep), "keep result columns".into())
            }
        }
    }

    /// The node passes on the columns of its source.
    fn inherit(&mut self, node: Input, source: Input, relation_fields: &[Field]) {
        let fields = match source {
            Input::Node(n) => self.nodes[n].fields.clone(),
            Input::Relation(_) => relation_fields.to_vec(),
        };
        self.describe(node, || fields);
    }

    /// Removes helper columns that `columns_for` appended.
    fn trim(&mut self, input: Input, positions: &[usize], fields: &[Field]) -> Input {
        if positions.iter().all(|p| *p < fields.len()) {
            return input;
        }
        let keep: Vec<Expr> = fields.iter().enumerate().map(|(i, f)| Expr::column(i, f.ty)).collect();
        self.map(input, None, Some(&keep), "drop sort columns".into())
    }

    fn distinct(&mut self, input: Input) -> Input {
        self.add("distinct".into(), Op::Threshold(Threshold::new(None)), vec![input], "distinct rows".into())
    }

    fn lower_project(&mut self, input: &Plan, exprs: &[Expr]) -> Input {
        let names = exprs.iter().map(|e| plan::show(e, &input.fields)).collect::<Vec<_>>().join(", ");
        // A join picks its output columns itself, and a filter can project in the same pass.
        match &input.node {
            P::Join { left, right, kind, on } => {
                if let Some(columns) = plain_columns(exprs) {
                    return self.lower_join(left, right, *kind, on, Some(&columns));
                }
            }
            P::Filter { input: inner, predicate } => {
                let label = format!("{} → {names}", plan::show(predicate, &inner.fields));
                let source = self.lower(inner);
                return self.map(source, Some(predicate), Some(exprs), label);
            }
            _ => {}
        }
        let source = self.lower(input);
        self.map(source, None, Some(exprs), names)
    }

    fn lower_join(
        &mut self,
        left: &Plan,
        right: &Plan,
        kind: JoinKind,
        on: &[Expr],
        output: Option<&[usize]>,
    ) -> Input {
        let split = left.width();
        let is_left = |e: &Expr| {
            let mut c = Vec::new();
            e.columns(&mut c);
            !c.is_empty() && c.iter().all(|i| *i < split)
        };
        let is_right = |e: &Expr| {
            let mut c = Vec::new();
            e.columns(&mut c);
            !c.is_empty() && c.iter().all(|i| *i >= split)
        };
        let (mut left_keys, mut right_keys, mut residual) = (Vec::new(), Vec::new(), Vec::new());
        for e in on {
            match &e.kind {
                Kind::Binary(BinOp::Eq, a, b) if is_left(a) && is_right(b) => {
                    left_keys.push((**a).clone());
                    right_keys.push((**b).clone().shift(-(split as isize)));
                }
                Kind::Binary(BinOp::Eq, a, b) if is_right(a) && is_left(b) => {
                    left_keys.push((**b).clone());
                    right_keys.push((**a).clone().shift(-(split as isize)));
                }
                _ => residual.push(e.clone()),
            }
        }
        let semi = matches!(kind, JoinKind::Semi | JoinKind::Anti);
        let width = if semi { split } else { split + right.width() };
        let output: Vec<usize> = output.map_or_else(|| (0..width).collect(), <[usize]>::to_vec);

        // Store only what the output or the residual condition reads.
        let mut used = output.clone();
        residual.iter().for_each(|e| e.columns(&mut used));
        let keep = |range: std::ops::Range<usize>| -> Vec<usize> {
            range.clone().filter(|i| used.contains(i)).map(|i| i - range.start).collect()
        };
        let (keep_left, keep_right) = (keep(0..split), keep(split..split + right.width()));
        let outer_left = matches!(kind, JoinKind::Left | JoinKind::Full | JoinKind::Anti);
        let outer_right = matches!(kind, JoinKind::Right | JoinKind::Full);
        let l = self.arrange(left, &left_keys, &keep_left, outer_left);
        let r = self.arrange(right, &right_keys, &keep_right, outer_right);

        type Wrap = fn(usize) -> Pick;
        let find = |i: usize| -> Pick {
            let (side, i, field, key): (_, _, Wrap, Wrap) = if i < split {
                (&l, i, Pick::Left, Pick::LeftKey)
            } else {
                (&r, i - split, Pick::Right, Pick::RightKey)
            };
            let column = side.below[i];
            match side.value.iter().position(|v| *v == column) {
                Some(p) => field(p),
                None => key(side.key.iter().position(|k| *k == column).expect("column is stored")),
            }
        };
        let emit: Vec<Pick> = output.iter().map(|i| find(*i)).collect();
        let position = |i: usize| match find(i) {
            Pick::LeftKey(k) | Pick::RightKey(k) => k,
            Pick::Left(v) => l.key.len() + v,
            Pick::Right(v) => l.key.len() + l.value.len() + v,
        };
        let residual =
            (!residual.is_empty()).then(|| Expr::and(residual).map_columns(&mut |i, ty| Expr::column(position(i), ty)));

        let fields: Vec<Field> = left.fields.iter().chain(&right.fields).cloned().collect();
        let shown = on.iter().map(|e| plan::show(e, &fields)).collect::<Vec<_>>().join(" and ");
        let label = if shown.is_empty() { "every combination".into() } else { shown };
        let signature = format!("join {kind:?} {residual:?} {emit:?}");
        self.add(
            signature,
            Op::Join(Box::new(Join::new(kind, residual, emit))),
            vec![l.node, r.node],
            format!("{kind:?}|{label}"),
        )
    }

    /// Indexes one join input by `keys`, storing the plan columns `keep` next to them.
    fn arrange(&mut self, plan: &Plan, keys: &[Expr], keep: &[usize], keep_nulls: bool) -> Arranged {
        // A pure column selection needs no operator of its own: read the columns from below it.
        let selection = match &plan.node {
            P::Project { input, exprs } if !matches!(input.node, P::Join { .. } | P::Filter { .. }) => {
                plain_columns(exprs).map(|columns| (&**input, columns))
            }
            _ => None,
        };
        let (source, below) = selection.unwrap_or_else(|| (plan, (0..plan.width()).collect()));
        let fields = &source.fields;
        let source = self.lower(source);
        let keys: Vec<Expr> =
            keys.iter().map(|k| k.clone().map_columns(&mut |i, ty| Expr::column(below[i], ty))).collect();
        let (source, key) = self.columns_for(source, fields, &keys.iter().collect::<Vec<_>>());
        // Key columns are not stored twice.
        let mut value: Vec<usize> = Vec::new();
        for column in keep.iter().map(|i| below[*i]) {
            if !key.contains(&column) && !value.contains(&column) {
                value.push(column);
            }
        }
        let by: Vec<String> = keys.iter().map(|k| plan::show(k, fields)).collect();
        let label = if by.is_empty() { "all rows".into() } else { format!("by {}", by.join(", ")) };
        let signature = format!("arrange {key:?} {value:?} {keep_nulls}");
        let op = Op::Arrange(Arrange::new(key.clone(), value.clone(), keep_nulls));
        let node = self.add(signature, op, vec![source], label);
        // An index shows its state: key columns, then the stored ones.
        let mut all: Vec<Field> = fields.to_vec();
        if let Input::Node(n) = source {
            all.clone_from(&self.nodes[n].fields);
        }
        self.describe(node, || key.iter().chain(&value).map(|i| all[*i].clone()).collect());
        Arranged { node, key, value, below }
    }
}

struct Arranged {
    node: Input,
    /// Source columns stored as key and value.
    key: Vec<usize>,
    value: Vec<usize>,
    /// Plan column to source column.
    below: Vec<usize>,
}
