//! The dataflow of one view: operators that turn input deltas into output deltas.
//!
//! This follows DBSP (Budiu et al., VLDB 2023): every relation is a Z-set, linear operators work on the delta alone,
//! and the join is bilinear, so with A and B the state before the change
//!
//! ```text
//! Δ(A ⋈ B) = ΔA ⋈ B  +  A ⋈ ΔB  +  ΔA ⋈ ΔB
//! ```
//!
//! Every stateful operator reads its old state plus the incoming delta and keeps the change pending. `commit` applies
//! the pending changes once the whole graph has succeeded, `abort` drops them, so a failed transaction leaves no trace.

use std::collections::BTreeSet;

use crate::batch::Batch;
use crate::codec::{Row, encode, encode_null, encode_sort};
use crate::error::{Error, Result};
use crate::expr::{Expr, to_double};
use crate::plan::{AggFunc, Field, WindowFunc};
use crate::sql::ast::{Frame, JoinKind, SetOp};
use crate::store::{Index, KeyMap, Ordered, Weights, merge};
use crate::types::{Datum, Wide, overflow, pow10};

/// Where an operator takes a delta from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input {
    /// Another operator of the same flow.
    Node(usize),
    /// A table or view, by position in `Flow::relations`.
    Relation(usize),
}

/// How a tick treats operators whose output would churn during a bulk load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Normal operation: emit the output delta.
    Live,
    /// Part of the first load: absorb the input, emit nothing yet.
    Absorb,
    /// End of the first load: emit the full output once.
    Flush,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub rows_in: usize,
    pub rows_out: usize,
    /// State entries read to compute the output.
    pub probed: usize,
    pub nanos: u64,
}

pub struct Node {
    pub op: Op,
    pub inputs: Vec<Input>,
    pub label: String,
    /// Columns of the output, or of the stored rows for an index.
    pub fields: Vec<Field>,
    pub out: Batch,
    pub stats: Stats,
}

/// A graph has a few dozen nodes, so the size of the largest variant does not matter.
#[allow(clippy::large_enum_variant)]
pub enum Op {
    Map(Map),
    Plus,
    Arrange(Arrange),
    Join(Box<Join>),
    Aggregate(Box<Aggregate>),
    Threshold(Threshold),
    TopK(TopK),
    Window(Window),
    Output(Output),
    /// One constant row, emitted on the first tick.
    One {
        emitted: bool,
    },
    /// Placeholder while an operator runs, so that it can read its neighbours.
    Taken,
}

pub struct Flow {
    pub nodes: Vec<Node>,
    /// Catalog ids of the tables and views this flow reads.
    pub relations: Vec<usize>,
    initialised: bool,
    ends: Vec<u32>,
}

impl Flow {
    pub fn new(nodes: Vec<Node>, relations: Vec<usize>) -> Self {
        Flow { nodes, relations, initialised: false, ends: vec![] }
    }

    /// The last node is always the output.
    pub fn output(&self) -> &Output {
        match self.nodes.last().map(|n| &n.op) {
            Some(Op::Output(o)) => o,
            _ => unreachable!("lowering ends every flow with an output"),
        }
    }

    pub fn delta(&self) -> &Batch {
        &self.nodes.last().expect("a flow has an output").out
    }

    /// Runs one tick. On error nothing has been committed and the caller must call `abort`.
    pub fn step(&mut self, sources: &[&Batch], mode: Mode, clock: fn() -> u64) -> Result<()> {
        for i in 0..self.nodes.len() {
            let mut op = std::mem::replace(&mut self.nodes[i].op, Op::Taken);
            let mut out = std::mem::take(&mut self.nodes[i].out);
            out.clear();
            let started = clock();
            let nodes = &self.nodes;
            let batch = |input: &Input| match *input {
                Input::Node(n) => &nodes[n].out,
                Input::Relation(r) => sources[r],
            };
            let inputs: Vec<&Batch> = nodes[i].inputs.iter().map(batch).collect();
            // An index has no output of its own; its reader takes the delta straight from it.
            let handed_on = |input: &Input| match input {
                Input::Node(n) if matches!(nodes[*n].op, Op::Arrange(_)) => nodes[*n].stats.rows_in,
                input => batch(input).len(),
            };
            let rows_in = nodes[i].inputs.iter().map(handed_on).sum();
            let mut run =
                Run { inputs: &inputs, nodes, mode, first: !self.initialised, probed: 0, ends: &mut self.ends };
            let result = op.step(&mut run, &nodes[i].inputs, &mut out).and_then(|()| out.check());
            let probed = run.probed;
            let node = &mut self.nodes[i];
            node.op = op;
            node.stats = Stats { rows_in, rows_out: out.len(), probed, nanos: clock().saturating_sub(started) };
            node.out = out;
            result?;
        }
        Ok(())
    }

    pub fn commit(&mut self) {
        for node in &mut self.nodes {
            node.op.commit(&node.out);
        }
        self.initialised = true;
    }

    pub fn abort(&mut self) {
        for node in &mut self.nodes {
            node.op.abort();
            node.out.clear();
        }
    }
}

/// Everything an operator may look at during a tick.
struct Run<'a> {
    inputs: &'a [&'a Batch],
    nodes: &'a [Node],
    mode: Mode,
    /// First tick of this flow.
    first: bool,
    probed: usize,
    ends: &'a mut Vec<u32>,
}

impl Op {
    fn step(&mut self, run: &mut Run, inputs: &[Input], out: &mut Batch) -> Result<()> {
        let idle = run.inputs.iter().all(|b| b.is_empty());
        match self {
            Op::Map(op) => op.step(run, out),
            Op::Plus | Op::Output(_) => {
                for input in run.inputs {
                    for (row, w) in input.iter() {
                        out.push(row, w);
                    }
                }
                out.consolidate();
                Ok(())
            }
            Op::Arrange(op) => op.step(run),
            Op::Join(op) => {
                let side = |i: usize| match inputs[i] {
                    Input::Node(n) => match &run.nodes[n].op {
                        Op::Arrange(a) => a,
                        _ => unreachable!("joins read arrangements"),
                    },
                    Input::Relation(_) => unreachable!("joins read arrangements"),
                };
                let (left, right) = (side(0), side(1));
                op.step(left, right, &mut run.probed, out)
            }
            Op::Aggregate(op) if !idle || run.first || run.mode == Mode::Flush => op.step(run, out),
            Op::Threshold(op) if !idle || run.mode == Mode::Flush => op.step(run, out),
            Op::TopK(op) if !idle || run.mode == Mode::Flush => op.step(run, out),
            Op::Window(op) if !idle || run.mode == Mode::Flush => op.step(run, out),
            Op::Aggregate(_) | Op::Threshold(_) | Op::TopK(_) | Op::Window(_) => Ok(()),
            Op::One { emitted } => {
                if !*emitted {
                    out.push(&[], 1);
                }
                Ok(())
            }
            Op::Taken => unreachable!("operators are put back after every step"),
        }
    }

    fn commit(&mut self, out: &Batch) {
        match self {
            Op::Arrange(op) => op.commit(),
            Op::Join(op) => op.commit(),
            Op::Aggregate(op) => op.commit(),
            Op::Threshold(op) => op.commit(),
            Op::TopK(op) => op.commit(),
            Op::Window(op) => op.commit(),
            Op::Output(op) => op.commit(out),
            Op::One { emitted } => *emitted = true,
            Op::Map(_) | Op::Plus | Op::Taken => {}
        }
    }

    fn abort(&mut self) {
        match self {
            Op::Arrange(op) => {
                op.delta.clear();
                op.nulls.clear();
            }
            Op::Join(op) => op.pending.clear(),
            Op::Aggregate(op) => op.clear_pending(),
            Op::Threshold(op) => {
                op.delta.clear();
                op.pending.clear();
            }
            Op::TopK(op) => op.delta.clear(),
            Op::Window(op) => op.delta.clear(),
            Op::Map(_) | Op::Plus | Op::One { .. } | Op::Output(_) | Op::Taken => {}
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Op::Map(m) if m.exprs.is_none() => "filter",
            Op::Map(m) if m.predicate.is_none() => "project",
            Op::Map(_) => "map",
            Op::Plus => "union",
            Op::Arrange(_) => "index",
            Op::Join(_) => "join",
            Op::Aggregate(_) => "aggregate",
            Op::Threshold(t) if t.set.is_none() => "distinct",
            Op::Threshold(_) => "set",
            Op::TopK(_) => "topk",
            Op::Window(_) => "window",
            Op::Output(_) => "output",
            Op::One { .. } => "constant",
            Op::Taken => "",
        }
    }

    /// Some of the rows this operator remembers, with their weights. Column names are in `Node::fields`.
    pub fn sample(&self, limit: usize) -> Vec<(Vec<u8>, i64)> {
        let once = |rows: Vec<Vec<u8>>| rows.into_iter().map(|r| (r, 1)).collect();
        match self {
            Op::Arrange(a) => a.state.iter().take(limit).map(|(k, r, w)| ([k, r].concat(), w)).collect(),
            Op::Aggregate(a) => once(a.sample(limit)),
            Op::Threshold(t) => t.state.iter().take(limit).map(|(r, w)| (r.to_vec(), w[0])).collect(),
            Op::TopK(t) => t.state.iter().take(limit).map(|(e, w)| (split_entry(e).1.to_vec(), w)).collect(),
            Op::Window(t) => t.state.iter().take(limit).map(|(e, w)| (split_entry(e).1.to_vec(), w)).collect(),
            Op::Output(o) => o.iter().take(limit).map(|(r, w)| (r.to_vec(), w)).collect(),
            Op::Join(_) | Op::Map(_) | Op::Plus | Op::One { .. } | Op::Taken => vec![],
        }
    }

    /// Entries and bytes held by this operator.
    pub fn state_size(&self) -> (usize, usize) {
        match self {
            Op::Arrange(a) => (a.state.len(), a.state.bytes()),
            Op::Join(j) => (j.matches.iter().map(Weights::len).sum(), j.matches.iter().map(Weights::bytes).sum()),
            Op::Aggregate(a) => a.size(),
            Op::Threshold(t) => (t.state.len(), t.state.bytes()),
            Op::TopK(t) => (t.state.len(), t.state.bytes()),
            Op::Window(w) => (w.state.len(), w.state.bytes()),
            Op::Output(o) => (o.len(), o.bytes()),
            Op::Map(_) | Op::Plus | Op::One { .. } | Op::Taken => (0, 0),
        }
    }
}

// --- map: filter and projection, stateless ---

pub struct Map {
    pub predicate: Option<Expr>,
    /// None keeps the row as it is.
    pub exprs: Option<Vec<Expr>>,
}

impl Map {
    fn step(&self, run: &mut Run, out: &mut Batch) -> Result<()> {
        for (bytes, w) in run.inputs[0].iter() {
            let row = Row::split(bytes, run.ends);
            if let Some(p) = &self.predicate
                && !p.eval_true(row)?
            {
                continue;
            }
            match &self.exprs {
                None => out.push(bytes, w),
                Some(exprs) => {
                    for e in exprs {
                        match e.as_column() {
                            Some(i) => out.buffer().extend_from_slice(row.field(i)),
                            None => encode(&e.eval(row)?, out.buffer()),
                        }
                    }
                    out.finish(w);
                }
            }
        }
        // An update that does not touch the projected columns ends here.
        out.consolidate();
        Ok(())
    }
}

// --- arrange: the input indexed by join key ---

pub struct Arrange {
    /// Input columns that form the key, and those stored with it.
    pub key: Vec<usize>,
    pub value: Vec<usize>,
    /// Rows with a NULL key never match. Outer joins still need to see them pass by.
    pub keep_nulls: bool,
    pub state: Index,
    delta: Index,
    nulls: Index,
}

impl Arrange {
    pub fn new(key: Vec<usize>, value: Vec<usize>, keep_nulls: bool) -> Self {
        Arrange { key, value, keep_nulls, state: Index::default(), delta: Index::default(), nulls: Index::default() }
    }

    fn step(&mut self, run: &mut Run) -> Result<()> {
        let (mut key, mut value) = (Vec::new(), Vec::new());
        for (bytes, w) in run.inputs[0].iter() {
            let row = Row::split(bytes, run.ends);
            let has_null = self.key.iter().any(|i| row.is_null(*i));
            if has_null && !self.keep_nulls {
                continue;
            }
            key.clear();
            value.clear();
            self.key.iter().for_each(|i| key.extend_from_slice(row.field(*i)));
            self.value.iter().for_each(|i| value.extend_from_slice(row.field(*i)));
            if has_null { &mut self.nulls } else { &mut self.delta }.update(&key, &value, w);
        }
        Ok(())
    }

    fn commit(&mut self) {
        if self.state.is_empty() {
            std::mem::swap(&mut self.state, &mut self.delta);
        } else {
            for (key, value, w) in self.delta.iter() {
                self.state.update(key, value, w);
            }
        }
        self.delta.clear();
        self.nulls.clear();
    }
}

// --- join ---

/// Source of one output field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pick {
    /// Key field as seen from the left or right side; NULL when that side is padded.
    LeftKey(usize),
    RightKey(usize),
    Left(usize),
    Right(usize),
}

pub struct Join {
    pub kind: JoinKind,
    /// Extra ON condition over key ++ left value ++ right value.
    pub residual: Option<Expr>,
    pub emit: Vec<Pick>,
    /// With a residual, "has a match" is a property of the row, not of the key: matches per left and right row.
    matches: [Weights; 2],
    /// (side, row, new count)
    pending: Vec<(usize, Vec<u8>, i64)>,
}

#[derive(Clone, Copy)]
struct Side<'a> {
    index: usize,
    own: &'a Arrange,
    other: &'a Arrange,
}

fn times(a: i64, b: i64) -> Result<i64> {
    a.checked_mul(b).ok_or_else(|| Error::runtime("The same row comes up more than a trillion times"))
}

impl Join {
    pub fn new(kind: JoinKind, residual: Option<Expr>, emit: Vec<Pick>) -> Self {
        Join { kind, residual, emit, matches: Default::default(), pending: vec![] }
    }

    fn step(&mut self, a: &Arrange, b: &Arrange, probed: &mut usize, out: &mut Batch) -> Result<()> {
        let mut writer = Writer::new(self);
        if !matches!(self.kind, JoinKind::Semi | JoinKind::Anti) {
            for dk in a.delta.key_ids() {
                let key = a.delta.key(dk);
                for other in [&b.state, &b.delta] {
                    let Some(k) = other.find(key) else { continue };
                    if std::ptr::eq(other, &b.state) {
                        *probed += other.row_count(k);
                    }
                    for (l, wl) in a.delta.rows(dk) {
                        for (r, wr) in other.rows(k) {
                            writer.pair(key, l, r, times(wl, wr)?, out)?;
                        }
                    }
                }
            }
            for dk in b.delta.key_ids() {
                let key = b.delta.key(dk);
                let Some(k) = a.state.find(key) else { continue };
                *probed += a.state.row_count(k);
                for (l, wl) in a.state.rows(k) {
                    for (r, wr) in b.delta.rows(dk) {
                        writer.pair(key, l, r, times(wl, wr)?, out)?;
                    }
                }
            }
        }
        let left = Side { index: 0, own: a, other: b };
        let right = Side { index: 1, own: b, other: a };
        if self.kind != JoinKind::Inner && self.kind != JoinKind::Right {
            self.side(left, probed, out)?;
        }
        if matches!(self.kind, JoinKind::Right | JoinKind::Full) {
            self.side(right, probed, out)?;
        }
        out.consolidate();
        Ok(())
    }

    /// Emits the rows of one side that depend on whether a match exists: padded rows of an outer join, or the result
    /// of a semi or anti join. For each row the old and the new state are compared once.
    fn side(&mut self, side: Side, probed: &mut usize, out: &mut Batch) -> Result<()> {
        let Side { index, own, other } = side;
        let semi = self.kind == JoinKind::Semi;
        let shown = |matches: i64| (matches > 0) == semi;
        let writer = Writer::new(self);
        for k in own.nulls.key_ids() {
            for (row, w) in own.nulls.rows(k) {
                if shown(0) {
                    writer.single(index, own.nulls.key(k), row, w, out);
                }
            }
        }
        let other_only = other.delta.key_ids().map(|k| other.delta.key(k)).filter(|k| own.delta.find(k).is_none());
        let keys = own.delta.key_ids().map(|k| own.delta.key(k)).chain(other_only);
        let Some(residual) = &self.residual else {
            for key in keys {
                let weight = |i: &Index| i.find(key).map_or(0, |k| i.weight(k));
                let old = weight(&other.state);
                let new = old + weight(&other.delta);
                if shown(new)
                    && let Some(k) = own.delta.find(key)
                {
                    own.delta.rows(k).for_each(|(row, w)| writer.single(index, key, row, w, out));
                }
                if shown(old) != shown(new)
                    && let Some(k) = own.state.find(key)
                {
                    *probed += own.state.row_count(k);
                    let sign = if shown(new) { 1 } else { -1 };
                    own.state.rows(k).for_each(|(row, w)| writer.single(index, key, row, w * sign, out));
                }
            }
            return Ok(());
        };
        let mut pending = Vec::new();
        let mut buffer = Vec::new();
        let mut ends = Vec::new();
        // Weight of the rows in `from` below `key` that satisfy the condition together with `row`.
        let mut count = |from: &Index, key: &[u8], row: &[u8]| -> Result<i64> {
            let Some(k) = from.find(key) else { return Ok(0) };
            let mut total = 0;
            for (partner, w) in from.rows(k) {
                let (l, r) = if index == 0 { (row, partner) } else { (partner, row) };
                buffer.clear();
                buffer.extend_from_slice(key);
                buffer.extend_from_slice(l);
                buffer.extend_from_slice(r);
                if residual.eval_true(Row::split(&buffer, &mut ends))? {
                    total += w;
                }
            }
            Ok(total)
        };
        for key in keys {
            let stored = own.state.find(key);
            let changed = own.delta.find(key);
            let mut visit = |row: &[u8], old_w: i64, delta_w: i64| -> Result<()> {
                let id = [key, row].concat();
                let new_w = old_w + delta_w;
                let old_matches = if old_w == 0 { 0 } else { self.matches[index].get(&id) };
                let new_matches = if old_w == 0 { count(&other.state, key, row)? } else { old_matches }
                    + count(&other.delta, key, row)?;
                let w = if shown(new_matches) { new_w } else { 0 } - if shown(old_matches) { old_w } else { 0 };
                if w != 0 {
                    writer.single(index, key, row, w, out);
                }
                pending.push((index, id, if new_w == 0 { 0 } else { new_matches }));
                Ok(())
            };
            // Old rows are only affected if the other side changed.
            if let Some(k) = stored
                && other.delta.find(key).is_some()
            {
                *probed += own.state.row_count(k);
                for (row, w) in own.state.rows(k) {
                    visit(row, w, changed.map_or(0, |d| own.delta.row_weight(d, row)))?;
                }
                if let Some(d) = changed {
                    for (row, w) in own.delta.rows(d).filter(|(row, _)| own.state.row_weight(k, row) == 0) {
                        visit(row, 0, w)?;
                    }
                }
            } else if let Some(d) = changed {
                for (row, w) in own.delta.rows(d) {
                    visit(row, stored.map_or(0, |k| own.state.row_weight(k, row)), w)?;
                }
            }
        }
        self.pending.extend(pending);
        Ok(())
    }

    fn commit(&mut self) {
        for (side, row, count) in self.pending.drain(..) {
            self.matches[side].set(&row, count);
        }
    }
}

/// Builds joined rows. Holds the scratch buffers so the hot loop does not allocate.
struct Writer {
    emit: Vec<Pick>,
    residual: Option<Expr>,
    key_ends: Vec<u32>,
    left_ends: Vec<u32>,
    right_ends: Vec<u32>,
    scratch: Vec<u8>,
}

impl Writer {
    fn new(join: &Join) -> Self {
        Writer {
            emit: join.emit.clone(),
            residual: join.residual.clone(),
            key_ends: vec![],
            left_ends: vec![],
            right_ends: vec![],
            scratch: vec![],
        }
    }

    fn pair(&mut self, key: &[u8], l: &[u8], r: &[u8], w: i64, out: &mut Batch) -> Result<()> {
        if let Some(residual) = &self.residual {
            self.scratch.clear();
            self.scratch.extend_from_slice(key);
            self.scratch.extend_from_slice(l);
            self.scratch.extend_from_slice(r);
            if !residual.eval_true(Row::split(&self.scratch, &mut self.key_ends))? {
                return Ok(());
            }
        }
        let key = Row::split(key, &mut self.key_ends);
        let l = Row::split(l, &mut self.left_ends);
        let r = Row::split(r, &mut self.right_ends);
        for pick in &self.emit {
            out.buffer().extend_from_slice(match *pick {
                Pick::LeftKey(i) | Pick::RightKey(i) => key.field(i),
                Pick::Left(i) => l.field(i),
                Pick::Right(i) => r.field(i),
            });
        }
        out.finish(w);
        Ok(())
    }

    /// A row of one side alone; fields of the other side become NULL.
    fn single(&self, side: usize, key: &[u8], row: &[u8], w: i64, out: &mut Batch) {
        let (mut key_ends, mut row_ends) = (Vec::new(), Vec::new());
        let key = Row::split(key, &mut key_ends);
        let row = Row::split(row, &mut row_ends);
        for pick in &self.emit {
            match (*pick, side) {
                (Pick::LeftKey(i), 0) | (Pick::RightKey(i), 1) => out.buffer().extend_from_slice(key.field(i)),
                (Pick::Left(i), 0) | (Pick::Right(i), 1) => out.buffer().extend_from_slice(row.field(i)),
                _ => encode_null(out.buffer()),
            }
        }
        out.finish(w);
    }
}

// --- aggregate ---

#[derive(Clone, Debug, PartialEq)]
pub struct AggSpec {
    pub func: AggFunc,
    /// Input column of the argument; None for COUNT(*).
    pub arg: Option<usize>,
    pub distinct: bool,
    pub scale: u8,
}

/// A sum and non-null count over one argument, shared by all aggregates that need it.
struct Measure {
    arg: usize,
    distinct: Option<usize>,
}

/// Running totals of a group. Exact integers, so removing a row restores the previous value precisely.
#[derive(Clone, Default)]
struct Totals {
    rows: i64,
    measures: Vec<(i64, Wide)>,
}

impl Totals {
    fn plus(&self, d: &Totals) -> Totals {
        let mut out = self.clone();
        out.rows += d.rows;
        out.measures.resize(d.measures.len().max(self.measures.len()), Default::default());
        for (a, b) in out.measures.iter_mut().zip(&d.measures) {
            a.0 += b.0;
            a.1 = a.1.plus(b.1);
        }
        out
    }
}

/// Group key to totals, stored as flat words: rows, then count and sum (three words) per measure.
#[derive(Default)]
struct Groups {
    keys: KeyMap,
    words: Vec<u64>,
    width: usize,
}

impl Groups {
    fn new(measures: usize) -> Self {
        Groups { width: 1 + 4 * measures, ..Groups::default() }
    }

    fn slot(&mut self, id: u32) -> &mut [u64] {
        let start = id as usize * self.width;
        if self.words.len() < start + self.width {
            self.words.resize(start + self.width, 0);
        }
        &mut self.words[start..start + self.width]
    }

    fn read(&self, id: u32) -> Totals {
        let words = &self.words[id as usize * self.width..][..self.width];
        Totals {
            rows: words[0] as i64,
            measures: words[1..]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&[n, a, b, c]| (n as i64, Wide::from_words([a, b, c])))
                .collect(),
        }
    }

    fn write(&mut self, id: u32, t: &Totals) {
        let slot = self.slot(id);
        slot[0] = t.rows as u64;
        for (c, (count, sum)) in slot[1..].as_chunks_mut::<4>().0.iter_mut().zip(&t.measures) {
            let [x, y, z] = sum.words();
            *c = [*count as u64, x, y, z];
        }
    }

    fn get(&self, key: &[u8]) -> Option<Totals> {
        self.keys.find(key).map(|id| self.read(id))
    }

    fn set(&mut self, key: &[u8], t: &Totals) {
        if t.rows == 0 {
            if let Some(id) = self.keys.find(key) {
                self.keys.remove(id);
            }
        } else {
            let (id, _) = self.keys.insert(key);
            self.write(id, t);
        }
    }
}

pub struct Aggregate {
    /// The first `groups` input columns form the group key.
    pub groups: usize,
    pub specs: Vec<AggSpec>,
    measures: Vec<Measure>,
    /// Columns that need an ordered multiset for MIN and MAX.
    ordered: Vec<usize>,
    state: Groups,
    values: Vec<Ordered>,
    /// (group, value) to weight, per DISTINCT argument.
    seen: Vec<Weights>,
    distinct: Vec<usize>,
    /// Whether output has been emitted; before that the old output counts as empty.
    emitted: bool,
    pending: Vec<(Vec<u8>, Totals)>,
    values_delta: Vec<Ordered>,
    seen_delta: Vec<Weights>,
    will_emit: bool,
}

impl Aggregate {
    pub fn new(groups: usize, specs: Vec<AggSpec>) -> Self {
        let (mut measures, mut ordered, mut distinct) = (Vec::<Measure>::new(), Vec::new(), Vec::new());
        for spec in &specs {
            let Some(arg) = spec.arg else { continue };
            if matches!(spec.func, AggFunc::Min | AggFunc::Max) {
                if !ordered.contains(&arg) {
                    ordered.push(arg);
                }
                continue;
            }
            if spec.distinct && !distinct.contains(&arg) {
                distinct.push(arg);
            }
            let distinct = spec.distinct.then(|| distinct.iter().position(|d| *d == arg)).flatten();
            if !measures.iter().any(|m| m.arg == arg && m.distinct == distinct) {
                measures.push(Measure { arg, distinct });
            }
        }
        let fresh = |n: usize| (0..n).map(|_| Ordered::default()).collect::<Vec<_>>();
        let weights = |n: usize| (0..n).map(|_| Weights::default()).collect::<Vec<_>>();
        Aggregate {
            groups,
            specs,
            state: Groups::new(measures.len()),
            values: fresh(ordered.len()),
            values_delta: fresh(ordered.len()),
            seen: weights(distinct.len()),
            seen_delta: weights(distinct.len()),
            measures,
            ordered,
            distinct,
            emitted: false,
            pending: vec![],
            will_emit: false,
        }
    }

    fn step(&mut self, run: &mut Run, out: &mut Batch) -> Result<()> {
        // 1. Collapse the input to one delta per group.
        let mut keys = KeyMap::default();
        let mut deltas: Vec<Totals> = Vec::new();
        let empty = Totals { rows: 0, measures: vec![Default::default(); self.measures.len()] };
        if self.groups == 0 {
            // Without GROUP BY there is always exactly one output row, even over no input.
            keys.insert(&[]);
            deltas.push(empty.clone());
        }
        let mut buffer = Vec::new();
        for (bytes, w) in run.inputs[0].iter() {
            let row = Row::split(bytes, run.ends);
            let key = row.prefix(self.groups);
            let (id, new) = keys.insert(key);
            if new {
                deltas.push(empty.clone());
            }
            let group = &mut deltas[id as usize];
            group.rows += w;
            for (m, total) in self.measures.iter().zip(&mut group.measures) {
                if m.distinct.is_none() && !row.is_null(m.arg) {
                    total.0 += w;
                    if let Datum::Int(v) = row.get(m.arg) {
                        total.1 = total.1.plus(Wide::product(v, w));
                    }
                }
            }
            let mut track = |arg: usize, add: &mut dyn FnMut(&[u8])| {
                if !row.is_null(arg) {
                    buffer.clear();
                    buffer.extend_from_slice(key);
                    buffer.extend_from_slice(row.field(arg));
                    add(&buffer);
                }
            };
            for (arg, delta) in self.ordered.iter().zip(&mut self.values_delta) {
                track(*arg, &mut |b| delta.add(b, w));
            }
            for (arg, delta) in self.distinct.iter().zip(&mut self.seen_delta) {
                track(*arg, &mut |b| delta.add(b, w));
            }
        }
        // 2. DISTINCT measures change only when a value appears for the first or disappears for the last time.
        for (m, measure) in self.measures.iter().enumerate() {
            let Some(d) = measure.distinct else { continue };
            for (entry, w) in self.seen_delta[d].iter() {
                let old = self.seen[d].get(entry);
                run.probed += 1;
                let sign = i64::from(old + w > 0) - i64::from(old > 0);
                if sign != 0 {
                    let row = Row::split(entry, run.ends);
                    let id = keys.find(row.prefix(self.groups)).expect("step 1 saw this group");
                    let total = &mut deltas[id as usize].measures[m];
                    total.0 += sign;
                    if let Datum::Int(v) = row.get(self.groups) {
                        total.1 = total.1.plus(Wide::product(v, sign));
                    }
                }
            }
        }
        // 3. Compare old and new output once per group.
        let absorb = run.mode == Mode::Absorb;
        for (id, delta) in deltas.into_iter().enumerate() {
            let key = keys.key(id as u32);
            let old = self.state.get(key);
            run.probed += usize::from(old.is_some());
            let new = old.as_ref().unwrap_or(&empty).plus(&delta);
            if !absorb && run.mode != Mode::Flush {
                let had = self.emitted && (self.groups == 0 || old.is_some());
                let start = out.len();
                if had {
                    self.write(key, old.as_ref().unwrap_or(&empty), false, run, out)?;
                    out.finish(-1);
                }
                if self.groups == 0 || new.rows > 0 {
                    self.write(key, &new, true, run, out)?;
                    out.finish(1);
                }
                out.drop_equal_pair(start);
            }
            self.pending.push((key.to_vec(), new));
        }
        // 4. After a bulk load, emit every group once.
        if run.mode == Mode::Flush {
            let changed = |key: &[u8]| keys.find(key).is_some();
            for (key, new) in &self.pending {
                if self.groups == 0 || new.rows > 0 {
                    self.write(key, new, true, run, out)?;
                    out.finish(1);
                }
            }
            for id in self.state.keys.ids() {
                let key = self.state.keys.key(id);
                if !changed(key) {
                    self.write(key, &self.state.read(id), false, run, out)?;
                    out.finish(1);
                }
            }
        }
        self.will_emit = !absorb;
        Ok(())
    }

    fn write(&self, key: &[u8], totals: &Totals, with_delta: bool, run: &mut Run, out: &mut Batch) -> Result<()> {
        out.buffer().extend_from_slice(key);
        for spec in &self.specs {
            let Some(arg) = spec.arg else {
                encode(&Datum::Int(i128::from(totals.rows)), out.buffer());
                continue;
            };
            if matches!(spec.func, AggFunc::Min | AggFunc::Max) {
                let i = self.ordered.iter().position(|a| *a == arg).expect("registered in new()");
                match self.extreme(i, key, spec.func == AggFunc::Max, with_delta, run) {
                    Some(value) => out.buffer().extend_from_slice(value),
                    None => encode_null(out.buffer()),
                }
                continue;
            }
            let distinct = spec.distinct.then(|| self.distinct.iter().position(|d| *d == arg)).flatten();
            let m = self.measures.iter().position(|m| m.arg == arg && m.distinct == distinct);
            let (count, sum) = totals.measures[m.expect("registered in new()")];
            let value = match spec.func {
                AggFunc::Count => Datum::Int(i128::from(count)),
                _ if count == 0 => Datum::Null,
                AggFunc::Avg => Datum::Double(sum.to_double() / pow10(spec.scale) as f64 / count as f64),
                _ => Datum::Int(sum.exact()?),
            };
            encode(&value, out.buffer());
        }
        Ok(())
    }

    /// Smallest or largest value of a group, read from the old state merged with the pending delta.
    fn extreme(&self, i: usize, key: &[u8], max: bool, with_delta: bool, run: &mut Run) -> Option<&[u8]> {
        let (old, delta) = (&self.values[i], &self.values_delta[i]);
        let present = |w: i64, d: i64| w + if with_delta { d } else { 0 } > 0;
        let probed = &mut run.probed;
        let found = if max {
            merge(old.prefix(key).rev(), delta.prefix(key).rev(), true)
                .inspect(|_| *probed += 1)
                .find(|(_, w, d)| present(*w, *d))
        } else {
            merge(old.prefix(key), delta.prefix(key), false).inspect(|_| *probed += 1).find(|(_, w, d)| present(*w, *d))
        };
        found.map(|(entry, _, _)| &entry[key.len()..])
    }

    fn commit(&mut self) {
        for (key, totals) in self.pending.drain(..) {
            self.state.set(&key, &totals);
        }
        for (state, delta) in self.values.iter_mut().zip(&mut self.values_delta) {
            delta.iter().for_each(|(k, w)| state.add(k, w));
        }
        for (state, delta) in self.seen.iter_mut().zip(&mut self.seen_delta) {
            delta.iter().for_each(|(k, w)| state.add(k, w));
        }
        self.emitted |= self.will_emit;
        self.clear_pending();
    }

    fn clear_pending(&mut self) {
        self.pending.clear();
        self.values_delta.iter_mut().for_each(Ordered::clear);
        self.seen_delta.iter_mut().for_each(Weights::clear);
        self.will_emit = false;
    }

    fn size(&self) -> (usize, usize) {
        let rows = self.state.keys.len()
            + self.values.iter().map(Ordered::len).sum::<usize>()
            + self.seen.iter().map(Weights::len).sum::<usize>();
        let bytes = self.state.keys.bytes()
            + self.state.words.capacity() * 8
            + self.values.iter().map(Ordered::bytes).sum::<usize>()
            + self.seen.iter().map(Weights::bytes).sum::<usize>();
        (rows, bytes)
    }

    /// Current output rows for inspection.
    fn sample(&self, limit: usize) -> Vec<Vec<u8>> {
        let mut out = Batch::default();
        let mut ends = Vec::new();
        let mut run = Run { inputs: &[], nodes: &[], mode: Mode::Live, first: false, probed: 0, ends: &mut ends };
        for id in self.state.keys.ids().take(limit) {
            // Committed totals went out as a row once, so they fit.
            self.write(self.state.keys.key(id), &self.state.read(id), false, &mut run, &mut out)
                .expect("this row was written before");
            out.finish(1);
        }
        out.iter().map(|(r, _)| r.to_vec()).collect()
    }
}

// --- threshold: DISTINCT, EXCEPT, INTERSECT ---

/// Row to (weight on the left, weight on the right); the output weight is a function of the two.
pub struct Threshold {
    /// None is DISTINCT over a single input.
    pub set: Option<(SetOp, bool)>,
    state: Weights2,
    delta: Weights2,
    pending: Vec<(Vec<u8>, [i64; 2])>,
    emitted: bool,
    will_emit: bool,
}

#[derive(Default)]
struct Weights2 {
    keys: KeyMap,
    weights: Vec<[i64; 2]>,
}

impl Weights2 {
    fn get(&self, key: &[u8]) -> [i64; 2] {
        self.keys.find(key).map_or([0; 2], |id| self.weights[id as usize])
    }

    fn set(&mut self, key: &[u8], w: [i64; 2]) {
        if w == [0; 2] {
            if let Some(id) = self.keys.find(key) {
                self.keys.remove(id);
            }
            return;
        }
        let (id, _) = self.keys.insert(key);
        if self.weights.len() <= id as usize {
            self.weights.resize(id as usize + 1, [0; 2]);
        }
        self.weights[id as usize] = w;
    }

    fn iter(&self) -> impl Iterator<Item = (&[u8], [i64; 2])> {
        self.keys.ids().map(|id| (self.keys.key(id), self.weights[id as usize]))
    }

    fn clear(&mut self) {
        self.keys.clear();
        self.weights.clear();
    }

    fn len(&self) -> usize {
        self.keys.len()
    }

    fn bytes(&self) -> usize {
        self.keys.bytes() + self.weights.capacity() * 16
    }
}

impl Threshold {
    pub fn new(set: Option<(SetOp, bool)>) -> Self {
        Threshold {
            set,
            state: Weights2::default(),
            delta: Weights2::default(),
            pending: vec![],
            emitted: false,
            will_emit: false,
        }
    }

    fn output(&self, [a, b]: [i64; 2]) -> i64 {
        match self.set {
            None | Some((SetOp::Union, _)) => i64::from(a > 0),
            Some((SetOp::Except, false)) => i64::from(a > 0 && b == 0),
            Some((SetOp::Except, true)) => (a - b).max(0),
            Some((SetOp::Intersect, false)) => i64::from(a > 0 && b > 0),
            Some((SetOp::Intersect, true)) => a.min(b),
        }
    }

    fn step(&mut self, run: &mut Run, out: &mut Batch) -> Result<()> {
        for (side, input) in run.inputs.iter().enumerate() {
            for (row, w) in input.iter() {
                let mut weights = self.delta.get(row);
                weights[side] += w;
                self.delta.set(row, weights);
            }
        }
        for (row, d) in self.delta.iter() {
            let old = self.state.get(row);
            run.probed += usize::from(old != [0; 2]);
            let new = [old[0] + d[0], old[1] + d[1]];
            let before = if self.emitted { self.output(old) } else { 0 };
            let w = self.output(new) - before;
            if w != 0 && run.mode != Mode::Absorb {
                out.push(row, w);
            }
            self.pending.push((row.to_vec(), new));
        }
        if run.mode == Mode::Flush && !self.emitted {
            for (row, w) in self.state.iter() {
                if self.delta.keys.find(row).is_none() && self.output(w) > 0 {
                    out.push(row, self.output(w));
                }
            }
        }
        self.will_emit = run.mode != Mode::Absorb;
        Ok(())
    }

    fn commit(&mut self) {
        for (row, w) in self.pending.drain(..) {
            self.state.set(&row, w);
        }
        self.delta.clear();
        self.emitted |= std::mem::take(&mut self.will_emit);
    }
}

// --- ordered operators ---

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SortColumn {
    pub column: usize,
    pub desc: bool,
    pub nulls_first: bool,
}

/// Writes partition ++ sort key ++ row ++ length of what precedes the row. The trailing length cannot affect the
/// order: rows are self-delimiting, so two different rows differ before it.
fn sort_entry(partition: &[usize], order: &[SortColumn], row: Row, out: &mut Vec<u8>) {
    out.clear();
    partition.iter().for_each(|i| out.extend_from_slice(row.field(*i)));
    for k in order {
        encode_sort(row.field(k.column), k.desc, k.nulls_first, out);
    }
    let start = out.len() as u32;
    out.extend_from_slice(row.bytes());
    out.extend_from_slice(&start.to_be_bytes());
}

fn split_entry(entry: &[u8]) -> (&[u8], &[u8]) {
    let (body, len) = entry.split_at(entry.len() - 4);
    body.split_at(u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize)
}

pub struct TopK {
    pub order: Vec<SortColumn>,
    pub limit: Option<u64>,
    pub offset: u64,
    state: Ordered,
    delta: Ordered,
    emitted: bool,
    will_emit: bool,
}

impl TopK {
    pub fn new(order: Vec<SortColumn>, limit: Option<u64>, offset: u64) -> Self {
        TopK {
            order,
            limit,
            offset,
            state: Ordered::default(),
            delta: Ordered::default(),
            emitted: false,
            will_emit: false,
        }
    }

    fn step(&mut self, run: &mut Run, out: &mut Batch) -> Result<()> {
        let mut entry = Vec::new();
        for (bytes, w) in run.inputs[0].iter() {
            sort_entry(&[], &self.order, Row::split(bytes, run.ends), &mut entry);
            self.delta.add(&entry, w);
        }
        self.will_emit = run.mode != Mode::Absorb;
        if run.mode == Mode::Absorb {
            return Ok(());
        }
        let from = i128::from(self.offset);
        let to = self.limit.map_or(i128::MAX, |l| from + i128::from(l));
        // How many of the copies at positions pos..pos+w fall into the window.
        let inside = |pos: i128, w: i64| ((pos + i128::from(w)).min(to) - pos.max(from)).max(0) as i64;
        let (mut old_pos, mut new_pos) = (if self.emitted { 0 } else { to }, 0);
        for (entry, w, d) in merge(self.state.iter(), self.delta.iter(), false) {
            if old_pos >= to && new_pos >= to {
                break;
            }
            run.probed += usize::from(w != 0);
            let change = inside(new_pos, w + d) - if old_pos >= to { 0 } else { inside(old_pos, w) };
            if change != 0 {
                out.push(split_entry(entry).1, change);
            }
            new_pos += i128::from(w + d);
            if old_pos < to {
                old_pos += i128::from(w);
            }
        }
        Ok(())
    }

    fn commit(&mut self) {
        self.delta.iter().for_each(|(k, w)| self.state.add(k, w));
        self.delta.clear();
        self.emitted |= std::mem::take(&mut self.will_emit);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowSpec {
    pub func: WindowFunc,
    pub arg: Option<usize>,
    pub frame: Frame,
    pub scale: u8,
}

/// Window functions, recomputed per touched partition: work is proportional to the partition, not the table.
pub struct Window {
    pub partition: Vec<usize>,
    pub order: Vec<SortColumn>,
    pub specs: Vec<WindowSpec>,
    state: Ordered,
    delta: Ordered,
    emitted: bool,
    will_emit: bool,
}

impl Window {
    pub fn new(partition: Vec<usize>, order: Vec<SortColumn>, specs: Vec<WindowSpec>) -> Self {
        Window {
            partition,
            order,
            specs,
            state: Ordered::default(),
            delta: Ordered::default(),
            emitted: false,
            will_emit: false,
        }
    }

    fn step(&mut self, run: &mut Run, out: &mut Batch) -> Result<()> {
        let mut entry = Vec::new();
        let mut touched: BTreeSet<Vec<u8>> = BTreeSet::new();
        for (bytes, w) in run.inputs[0].iter() {
            let row = Row::split(bytes, run.ends);
            sort_entry(&self.partition, &self.order, row, &mut entry);
            self.delta.add(&entry, w);
            if run.mode == Mode::Live {
                let key: Vec<u8> = self.partition.iter().flat_map(|i| row.field(*i)).copied().collect();
                touched.insert(key);
            }
        }
        self.will_emit = run.mode != Mode::Absorb;
        match run.mode {
            Mode::Absorb => return Ok(()),
            Mode::Live => {}
            Mode::Flush => {
                let entries = self.state.iter().chain(self.delta.iter());
                for (e, _) in entries {
                    let row = Row::split(split_entry(e).1, run.ends);
                    let key: Vec<u8> = self.partition.iter().flat_map(|i| row.field(*i)).copied().collect();
                    touched.insert(key);
                }
            }
        }
        for key in &touched {
            let (mut old, mut new) = (Vec::new(), Vec::new());
            for (entry, w, d) in merge(self.state.prefix(key), self.delta.prefix(key), false) {
                run.probed += usize::from(w != 0);
                let (sort, row) = split_entry(entry);
                old.extend((0..if self.emitted { w } else { 0 }).map(|_| (sort, row)));
                new.extend((0..w + d).map(|_| (sort, row)));
            }
            self.evaluate(&old, -1, out)?;
            self.evaluate(&new, 1, out)?;
        }
        out.consolidate();
        Ok(())
    }

    /// Appends the window columns to every row of one partition, given in window order.
    fn evaluate(&self, rows: &[(&[u8], &[u8])], w: i64, out: &mut Batch) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut columns = Vec::with_capacity(self.specs.len());
        for spec in &self.specs {
            columns.push(evaluate_window(spec, rows)?);
        }
        for (i, (_, row)) in rows.iter().enumerate() {
            out.buffer().extend_from_slice(row);
            for column in &columns {
                encode(&column[i], out.buffer());
            }
            out.finish(w);
        }
        Ok(())
    }

    fn commit(&mut self) {
        self.delta.iter().for_each(|(k, w)| self.state.add(k, w));
        self.delta.clear();
        self.emitted |= std::mem::take(&mut self.will_emit);
    }
}

fn evaluate_window<'a>(spec: &WindowSpec, rows: &[(&'a [u8], &'a [u8])]) -> Result<Vec<Datum<'a>>> {
    let n = rows.len();
    let int = |i: usize| Datum::Int(i as i128);
    let mut ends = Vec::new();
    let args: Vec<Datum<'a>> = match spec.arg {
        Some(arg) => rows.iter().map(|(_, row)| Row::split(row, &mut ends).get(arg)).collect(),
        None => vec![],
    };
    let mut out: Vec<Datum<'a>> = Vec::with_capacity(n);
    match spec.func {
        WindowFunc::RowNumber => out.extend((1..=n).map(int)),
        WindowFunc::Rank | WindowFunc::DenseRank => {
            let (mut rank, mut dense) = (0, 0);
            for i in 0..n {
                if i == 0 || rows[i].0 != rows[i - 1].0 {
                    rank = i + 1;
                    dense += 1;
                }
                out.push(int(if spec.func == WindowFunc::Rank { rank } else { dense }));
            }
        }
        WindowFunc::Shift(by) => {
            for i in 0..n as i64 {
                let source = usize::try_from(i + by).ok().and_then(|j| args.get(j));
                out.push(source.cloned().unwrap_or(Datum::Null));
            }
        }
        WindowFunc::Agg(func) => {
            let mut frame = Running::new(func, spec.scale);
            let value = |i: usize| args.get(i).cloned();
            match spec.frame {
                Frame::Whole => {
                    for i in 0..n {
                        frame.add(value(i))?;
                    }
                    let total = frame.result();
                    out.resize(n, total);
                }
                Frame::RowsToCurrent => {
                    for i in 0..n {
                        frame.add(value(i))?;
                        out.push(frame.result());
                    }
                }
                Frame::RangeToCurrent => {
                    let mut i = 0;
                    while i < n {
                        // Rows with equal sort keys are peers and share one frame.
                        let peers = rows[i..].iter().take_while(|r| r.0 == rows[i].0).count();
                        for j in i..i + peers {
                            frame.add(value(j))?;
                        }
                        i += peers;
                        out.resize(i, frame.result());
                    }
                }
                Frame::RowsPreceding(k) => {
                    for i in 0..n {
                        let mut frame = Running::new(func, spec.scale);
                        for j in i.saturating_sub(k as usize)..=i {
                            frame.add(value(j))?;
                        }
                        out.push(frame.result());
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Accumulator for one window frame. It only ever grows, so MIN and MAX need no multiset.
struct Running<'a> {
    func: AggFunc,
    scale: u8,
    count: i64,
    sum: i128,
    best: Datum<'a>,
}

impl<'a> Running<'a> {
    fn new(func: AggFunc, scale: u8) -> Self {
        Running { func, scale, count: 0, sum: 0, best: Datum::Null }
    }

    /// `None` is COUNT(*), which has no argument.
    fn add(&mut self, value: Option<Datum<'a>>) -> Result<()> {
        let Some(value) = value else {
            self.count += 1;
            return Ok(());
        };
        if value.is_null() {
            return Ok(());
        }
        self.count += 1;
        match self.func {
            AggFunc::Sum | AggFunc::Avg => {
                if let Datum::Int(v) = value {
                    self.sum = self.sum.checked_add(v).ok_or_else(overflow)?;
                }
            }
            AggFunc::Min | AggFunc::Max => {
                let wanted =
                    if self.func == AggFunc::Max { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Less };
                if self.best.is_null() || crate::expr::compare(&value, &self.best) == wanted {
                    self.best = value;
                }
            }
            AggFunc::Count => {}
        }
        Ok(())
    }

    fn result(&self) -> Datum<'a> {
        match self.func {
            AggFunc::Count => Datum::Int(i128::from(self.count)),
            AggFunc::Min | AggFunc::Max => self.best.clone(),
            _ if self.count == 0 => Datum::Null,
            AggFunc::Avg => Datum::Double(to_double(self.sum, self.scale) / self.count as f64),
            AggFunc::Sum => Datum::Int(self.sum),
        }
    }
}

// --- output: the materialised view ---

pub struct Output {
    order: Vec<SortColumn>,
    sorted: Ordered,
    plain: Weights,
}

impl Output {
    pub fn new(order: Vec<SortColumn>) -> Self {
        Output { order, sorted: Ordered::default(), plain: Weights::default() }
    }

    fn commit(&mut self, delta: &Batch) {
        let mut entry = Vec::new();
        let mut ends = Vec::new();
        for (row, w) in delta.iter() {
            if self.order.is_empty() {
                self.plain.add(row, w);
            } else {
                sort_entry(&[], &self.order, Row::split(row, &mut ends), &mut entry);
                self.sorted.add(&entry, w);
            }
        }
    }

    /// Rows with weights, in display order if the view has one.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], i64)> {
        self.plain.iter().chain(self.sorted.iter().map(|(e, w)| (split_entry(e).1, w)))
    }

    /// Distinct rows held.
    pub fn len(&self) -> usize {
        self.plain.len() + self.sorted.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn bytes(&self) -> usize {
        self.plain.bytes() + self.sorted.bytes()
    }
}
