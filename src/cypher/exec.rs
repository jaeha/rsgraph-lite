//! Runs a parsed query.
//!
//! Reading clauses stream: each match is pushed straight into the next clause, reusing one row
//! buffer. A projection or a writing clause ends the stream and collects rows, so writes never
//! change what an earlier clause is still reading.

use super::ast::*;
use super::eval::{Ctx, Row};
use super::plan::{Expand, Plan, Step, plan};
use crate::db::{Counters, QueryResult};
use crate::error::{Error, Result, query_err};
use crate::store::{Adj, Entity, NodeRec, Props, Store, Sym, prop};
use crate::value::{FxMap, FxSet, NodeId, Params, Path, RelId, Value};
use std::ops::ControlFlow::{self, Break, Continue};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

type Flow = ControlFlow<()>;
type Sink<'s> = dyn FnMut(&mut Row) -> Result<Flow> + 's;

pub(crate) enum Access<'a> {
    Read(&'a Store),
    Write(&'a mut Store),
}
impl Access<'_> {
    fn get(&self) -> &Store {
        match self {
            Access::Read(s) => s,
            Access::Write(s) => s,
        }
    }
    fn get_mut(&mut self) -> Result<&mut Store> {
        match self {
            Access::Write(s) => Ok(s),
            Access::Read(_) => query_err("This query changes data but was run as read-only"),
        }
    }
}

struct Exec<'a> {
    store: Access<'a>,
    names: &'a [Arc<str>],
    syms: Vec<Option<Sym>>,
    params: &'a Params,
    interrupts: &'a AtomicU64,
    started_at: u64,
    counters: Counters,
}

pub(crate) fn run(q: &Query, mut store: Access, params: &Params, interrupts: &AtomicU64) -> Result<QueryResult> {
    // A writing query may introduce names halfway through, so intern them all up front.
    let syms = match &mut store {
        Access::Read(s) => q.names.iter().map(|n| s.symbol(n)).collect(),
        Access::Write(s) => q.names.iter().map(|n| Some(s.intern(n))).collect(),
    };
    let started_at = interrupts.load(Ordering::Relaxed);
    let mut x = Exec {
        store,
        names: &q.names,
        syms,
        params,
        interrupts,
        started_at,
        counters: Counters::default(),
    };
    let mut rows: Vec<Row> = vec![vec![Value::Null; q.slots]];
    let mut rest = &q.clauses[..];
    while let Some(first) = rest.first() {
        if first.is_write() {
            rows = x.write(first, rows)?;
            rest = &rest[1..];
            continue;
        }
        let reads = rest.iter().take_while(|c| matches!(c, Clause::Match { .. } | Clause::Unwind { .. })).count();
        let (stream_part, after) = rest.split_at(reads);
        rest = after;
        let ctx = x.ctx();
        if let Some(Clause::Project(p)) = after.first() {
            let mut out = Projector::new(&ctx, p, q.slots)?;
            if !out.full() {
                feed(&ctx, stream_part, rows, &mut |row| out.push(&ctx, row))?;
            }
            let values = out.finish(&ctx, q.slots)?;
            rest = &after[1..];
            if rest.is_empty() {
                return Ok(QueryResult::new(q.columns.clone(), values, x.counters, x.store.get()));
            }
            // Free each compact row as its full-width replacement is built.
            rows = values
                .into_iter()
                .map(|values| {
                    let mut row = vec![Value::Null; q.slots];
                    for (item, v) in p.items.iter().zip(values) {
                        row[item.slot] = v;
                    }
                    row
                })
                .collect();
        } else {
            let mut out = Vec::new();
            feed(&ctx, stream_part, rows, &mut |row| {
                out.push(row.clone());
                Ok(Continue(()))
            })?;
            rows = out;
        }
    }
    Ok(QueryResult::new(vec![], vec![], x.counters, x.store.get()))
}

fn feed(ctx: &Ctx, clauses: &[Clause], rows: Vec<Row>, sink: &mut Sink) -> Result<()> {
    for mut row in rows {
        ctx.check_interrupt()?;
        if stream(ctx, clauses, &mut row, sink)?.is_break() {
            break;
        }
    }
    Ok(())
}

fn stream(ctx: &Ctx, clauses: &[Clause], row: &mut Row, sink: &mut Sink) -> Result<Flow> {
    match clauses.split_first() {
        None => sink(row),
        Some((Clause::Match { optional, pattern }, rest)) => {
            let plan = pattern.plan.get_or_init(|| plan(ctx, pattern));
            let mut matched = false;
            let flow = search(ctx, plan, row, &mut |row| {
                matched = true;
                stream(ctx, rest, row, sink)
            })?;
            if *optional && !matched {
                plan.new_slots.iter().for_each(|s| row[*s] = Value::Null);
                return stream(ctx, rest, row, sink);
            }
            Ok(flow)
        }
        Some((Clause::Unwind { list, slot }, rest)) => {
            let items = match ctx.eval(list, row)? {
                Value::Null => return Ok(Continue(())),
                Value::List(l) => l,
                v => Arc::new(vec![v]),
            };
            for v in items.iter() {
                ctx.check_interrupt()?;
                row[*slot] = v.clone();
                if stream(ctx, rest, row, sink)?.is_break() {
                    return Ok(Break(()));
                }
            }
            Ok(Continue(()))
        }
        Some(_) => unreachable!("only reading clauses are streamed"),
    }
}

// ---- pattern matching ----

pub(crate) fn pattern_exists(ctx: &Ctx, p: &SubPattern, row: &mut Row) -> Result<bool> {
    let plan = p.plan.get_or_init(|| plan(ctx, p));
    Ok(search(ctx, plan, row, &mut |_| Ok(Break(())))?.is_break())
}

fn all_true(ctx: &Ctx, conditions: &[Expr], row: &mut Row) -> Result<bool> {
    for c in conditions {
        if !ctx.test(c, row)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn search(ctx: &Ctx, plan: &Plan, row: &mut Row, sink: &mut Sink) -> Result<Flow> {
    if !all_true(ctx, &plan.before, row)? {
        return Ok(Continue(()));
    }
    Search { ctx, plan, used: Vec::new() }.step(0, row, sink)
}

struct Search<'a, 'c> {
    ctx: &'a Ctx<'c>,
    plan: &'a Plan,
    /// Relationships on the current match; a match may not use one twice.
    used: Vec<RelId>,
}

macro_rules! flow {
    ($e:expr) => {
        if $e?.is_break() {
            return Ok(Break(()));
        }
    };
}

/// The `i`-th relationship of a node in the given direction.
#[inline]
fn adjacent(n: &NodeRec, id: NodeId, dir: Dir, mut i: usize) -> Option<Option<Adj>> {
    if dir != Dir::In {
        if let Some(a) = n.out.get(i) {
            return Some(Some(*a));
        }
        i -= n.out.len();
    }
    if dir != Dir::Out {
        let a = n.inc.get(i)?;
        // Undirected matching already saw a self-loop among the outgoing ones.
        return Some(if dir == Dir::Both && a.node == id { None } else { Some(*a) });
    }
    None
}

impl Search<'_, '_> {
    fn step(&mut self, i: usize, row: &mut Row, sink: &mut Sink) -> Result<Flow> {
        let Some((step, _)) = self.plan.steps.get(i) else { return sink(row) };
        let ctx = self.ctx;
        let store = ctx.store;
        match step {
            Step::Bound { slot, labels } => {
                let ok = row[*slot].as_node().is_some_and(|n| store.node(n).is_some());
                if ok && (labels.is_empty() || ctx.has_labels(&row[*slot], labels)) {
                    flow!(self.next(i, row, sink));
                }
            }
            Step::AllNodes { slot } => {
                for id in store.node_ids() {
                    ctx.check_interrupt()?;
                    row[*slot] = Value::Node(id);
                    flow!(self.next(i, row, sink));
                }
            }
            Step::ById { slot, value, labels } => {
                // The attached condition compares again, which also rejects non-integers.
                let id = match ctx.eval(value, row)? {
                    Value::Int(i) => u64::try_from(i).ok(),
                    Value::Float(f) if f >= 0.0 && f.fract() == 0.0 => Some(f as u64),
                    _ => None,
                };
                if let Some(id) = id.map(NodeId).filter(|id| store.node(*id).is_some()) {
                    row[*slot] = Value::Node(id);
                    if labels.is_empty() || ctx.has_labels(&row[*slot], labels) {
                        flow!(self.next(i, row, sink));
                    }
                }
            }
            Step::ByLabel { slot, by, labels } => {
                let ids = ctx.syms[*by].and_then(|s| store.with_label(s));
                for id in ids.into_iter().flatten() {
                    ctx.check_interrupt()?;
                    row[*slot] = Value::Node(*id);
                    if labels.len() == 1 || ctx.has_labels(&row[*slot], labels) {
                        flow!(self.next(i, row, sink));
                    }
                }
            }
            Step::ByIndex { slot, by, key, value, labels } => {
                let v = ctx.eval(value, row)?;
                let index = ctx.syms[*by].zip(ctx.syms[*key]).and_then(|(l, k)| store.index(l, k));
                for id in index.into_iter().flat_map(|i| i.lookup(&v)) {
                    ctx.check_interrupt()?;
                    row[*slot] = Value::Node(id);
                    if labels.len() == 1 || ctx.has_labels(&row[*slot], labels) {
                        flow!(self.next(i, row, sink));
                    }
                }
            }
            Step::Expand(e) => return self.expand(i, e, row, sink),
            Step::ExpandMany { expand, min, max, props, reversed } => {
                return self.expand_many(i, expand, (*min, *max), props, *reversed, row, sink);
            }
            Step::Shortest { expand, min, max, props } => {
                if let Some(rels) = self.shortest(expand, *min, *max, props, row)? {
                    row[expand.rel] = rels.into();
                    flow!(self.next(i, row, sink));
                }
            }
            Step::BindPath { slot, start, rels } => {
                let mut at = row[*start].as_node().expect("the path is bound");
                let mut path = Path { nodes: vec![at], rels: vec![] };
                let mut add = |r: RelId| {
                    let rel = store.rel(r).expect("the path is bound");
                    at = if rel.from == at { rel.to } else { rel.from };
                    path.nodes.push(at);
                    path.rels.push(r);
                };
                for s in rels {
                    match &row[*s] {
                        Value::List(l) => l.iter().filter_map(Value::as_rel).for_each(&mut add),
                        v => add(v.as_rel().expect("the path is bound")),
                    }
                }
                row[*slot] = Value::Path(Arc::new(path));
                flow!(self.next(i, row, sink));
            }
        }
        Ok(Continue(()))
    }

    /// Checks the conditions attached to step `i` and moves on.
    #[inline]
    fn next(&mut self, i: usize, row: &mut Row, sink: &mut Sink) -> Result<Flow> {
        if all_true(self.ctx, &self.plan.steps[i].1, row)? { self.step(i + 1, row, sink) } else { Ok(Continue(())) }
    }

    /// Resolved types; `None` if types are required but none of them exist.
    fn types(&self, names: &[Name]) -> Option<Vec<Sym>> {
        let v: Vec<Sym> = names.iter().filter_map(|t| self.ctx.syms[*t]).collect();
        (names.is_empty() || !v.is_empty()).then_some(v)
    }

    fn expand(&mut self, i: usize, e: &Expand, row: &mut Row, sink: &mut Sink) -> Result<Flow> {
        let store = self.ctx.store;
        let Some(mut from) = row[e.from].as_node() else { return Ok(Continue(())) };
        let Some(mut rec) = store.node(from) else { return Ok(Continue(())) };
        let Some(types) = self.types(&e.types) else { return Ok(Continue(())) };
        let mut dir = e.dir;
        let mut target = None;
        if e.to_bound {
            let Some(to) = row[e.to].as_node() else { return Ok(Continue(())) };
            let Some(to_rec) = store.node(to) else { return Ok(Continue(())) };
            target = Some(to);
            // Search from whichever end has fewer relationships.
            if to_rec.out.len() + to_rec.inc.len() < rec.out.len() + rec.inc.len() {
                target = Some(from);
                (from, rec, dir) = (to, to_rec, dir.reverse());
            }
        }
        for n in 0.. {
            let Some(a) = adjacent(rec, from, dir, n) else { break };
            let Some(a) = a else { continue };
            self.ctx.check_interrupt()?;
            if (!types.is_empty() && !types.contains(&a.ty))
                || target.is_some_and(|t| t != a.node)
                || self.used.contains(&a.rel)
            {
                continue;
            }
            if target.is_none() {
                row[e.to] = Value::Node(a.node);
            }
            if !e.labels.is_empty() && !self.ctx.has_labels(&row[e.to], &e.labels) {
                continue;
            }
            row[e.rel] = Value::Rel(a.rel);
            self.used.push(a.rel);
            let flow = self.next(i, row, sink)?;
            self.used.pop();
            if flow.is_break() {
                return Ok(flow);
            }
        }
        Ok(Continue(()))
    }

    fn eval_props(&self, props: &[(Name, Expr)], row: &mut Row) -> Result<Vec<(Option<Sym>, Value)>> {
        props.iter().map(|(k, e)| Ok((self.ctx.syms[*k], self.ctx.eval(e, row)?))).collect()
    }

    fn rel_matches(&self, a: &Adj, types: &[Sym], props: &[(Option<Sym>, Value)]) -> bool {
        (types.is_empty() || types.contains(&a.ty))
            && (props.is_empty() || {
                let rec = self.ctx.store.rel(a.rel).expect("adjacency is consistent");
                props.iter().all(|(k, v)| {
                    k.and_then(|k| prop(&rec.props, k)).is_some_and(|p| p.equals(v) == Some(true))
                })
            })
    }

    /// Depth-first search with an explicit stack, so long paths cannot overflow the call stack.
    #[allow(clippy::too_many_arguments)]
    fn expand_many(
        &mut self,
        i: usize,
        e: &Expand,
        (min, max): (u32, u32),
        props: &[(Name, Expr)],
        reversed: bool,
        row: &mut Row,
        sink: &mut Sink,
    ) -> Result<Flow> {
        let store = self.ctx.store;
        let Some(from) = row[e.from].as_node().filter(|n| store.node(*n).is_some()) else {
            return Ok(Continue(()));
        };
        let target = if e.to_bound {
            let Some(t) = row[e.to].as_node() else { return Ok(Continue(())) };
            Some(t)
        } else {
            None
        };
        let types = self.types(&e.types);
        let props = self.eval_props(props, row)?;
        let base = self.used.len();
        let mut stack: Vec<(NodeId, usize)> = Vec::new();
        let mut arrived = Some(from);
        loop {
            self.ctx.check_interrupt()?;
            if let Some(node) = arrived.take() {
                let depth = (self.used.len() - base) as u32;
                if depth >= min && target.is_none_or(|t| t == node) {
                    row[e.to] = Value::Node(node);
                    if e.labels.is_empty() || self.ctx.has_labels(&row[e.to], &e.labels) {
                        let mut rels: Vec<Value> = self.used[base..].iter().map(|r| Value::Rel(*r)).collect();
                        if reversed {
                            rels.reverse();
                        }
                        row[e.rel] = Value::list(rels);
                        if self.next(i, row, sink)?.is_break() {
                            return Ok(Break(()));
                        }
                    }
                }
                // At maximum depth, start past the end so the node is left immediately.
                stack.push((node, if depth < max { 0 } else { usize::MAX }));
            }
            let Some((node, at)) = stack.last_mut() else { break };
            let next = match (&types, *at) {
                (None, _) | (_, usize::MAX) => None,
                _ => adjacent(store.node(*node).expect("adjacency is consistent"), *node, e.dir, *at),
            };
            match next {
                None => {
                    stack.pop();
                    if !stack.is_empty() {
                        self.used.pop();
                    }
                }
                Some(a) => {
                    *at += 1;
                    if let Some(a) = a
                        && self.rel_matches(&a, types.as_deref().unwrap_or(&[]), &props)
                        && !self.used.contains(&a.rel)
                    {
                        self.used.push(a.rel);
                        arrived = Some(a.node);
                    }
                }
            }
        }
        Ok(Continue(()))
    }

    /// Breadth-first search for one shortest path.
    fn shortest(
        &mut self,
        e: &Expand,
        min: u32,
        max: u32,
        props: &[(Name, Expr)],
        row: &mut Row,
    ) -> Result<Option<Vec<RelId>>> {
        let store = self.ctx.store;
        let (Some(from), Some(to)) = (row[e.from].as_node(), row[e.to].as_node()) else { return Ok(None) };
        if from == to {
            return Ok((min == 0).then(Vec::new));
        }
        let Some(types) = self.types(&e.types) else { return Ok(None) };
        let props = self.eval_props(props, row)?;
        let mut parent: FxMap<NodeId, (NodeId, RelId)> = FxMap::default();
        let mut level = vec![from];
        for _ in 0..max {
            let mut next = Vec::new();
            for node in level {
                let rec = store.node(node).expect("adjacency is consistent");
                for n in 0.. {
                    let Some(a) = adjacent(rec, node, e.dir, n) else { break };
                    let Some(a) = a else { continue };
                    self.ctx.check_interrupt()?;
                    if a.node == from
                        || parent.contains_key(&a.node)
                        || self.used.contains(&a.rel)
                        || !self.rel_matches(&a, &types, &props)
                    {
                        continue;
                    }
                    parent.insert(a.node, (node, a.rel));
                    if a.node == to {
                        let mut rels = Vec::new();
                        let mut at = to;
                        while at != from {
                            let (prev, rel) = parent[&at];
                            rels.push(rel);
                            at = prev;
                        }
                        rels.reverse();
                        return Ok(Some(rels));
                    }
                    next.push(a.node);
                }
            }
            if next.is_empty() {
                break;
            }
            level = next;
        }
        Ok(None)
    }
}

// ---- WITH and RETURN ----

enum Acc {
    Count(i64),
    Sum { int: i64, float: f64, is_float: bool },
    Avg { sum: f64, n: u64 },
    Min(Value),
    Max(Value),
    Collect(Vec<Value>),
}

impl Acc {
    fn new(kind: AggKind) -> Acc {
        match kind {
            AggKind::Count => Acc::Count(0),
            AggKind::Sum => Acc::Sum { int: 0, float: 0.0, is_float: false },
            AggKind::Avg => Acc::Avg { sum: 0.0, n: 0 },
            AggKind::Min => Acc::Min(Value::Null),
            AggKind::Max => Acc::Max(Value::Null),
            AggKind::Collect => Acc::Collect(vec![]),
        }
    }
    /// `v` is never null.
    fn add(&mut self, v: Value) -> Result<()> {
        let number = |v: &Value, f: &str| {
            v.as_f64().ok_or_else(|| Error::Query(format!("{f}() needs numbers, not a {}", v.type_name())))
        };
        match self {
            Acc::Count(n) => *n += 1,
            Acc::Sum { int, float, is_float } => match v {
                Value::Int(i) => {
                    *int = int.checked_add(i).ok_or_else(|| Error::Query("Integer overflow in sum()".into()))?;
                }
                v => {
                    *float += number(&v, "sum")?;
                    *is_float = true;
                }
            },
            Acc::Avg { sum, n } => {
                *sum += number(&v, "avg")?;
                *n += 1;
            }
            Acc::Min(m) => {
                if m.is_null() || v < *m {
                    *m = v;
                }
            }
            Acc::Max(m) => {
                if m.is_null() || v > *m {
                    *m = v;
                }
            }
            Acc::Collect(l) => l.push(v),
        }
        Ok(())
    }
    fn finish(self) -> Value {
        match self {
            Acc::Count(n) => Value::Int(n),
            Acc::Sum { int, float, is_float: true } => Value::Float(int as f64 + float),
            Acc::Sum { int, .. } => Value::Int(int),
            Acc::Avg { n: 0, .. } => Value::Null,
            Acc::Avg { sum, n } => Value::Float(sum / n as f64),
            Acc::Min(v) | Acc::Max(v) => v,
            Acc::Collect(l) => Value::list(l),
        }
    }
}

struct Group {
    accs: Vec<(Acc, Option<FxSet<Value>>)>,
    /// A row of the group, used for the parts of items outside aggregates.
    sample: Row,
}

struct Projector<'q> {
    p: &'q Projection,
    skip: usize,
    limit: usize,
    groups: FxMap<Vec<Value>, usize>,
    group_list: Vec<Group>,
    seen: FxSet<Vec<Value>>,
    /// Sort keys and column values.
    rows: Vec<(Vec<Value>, Vec<Value>)>,
    skipped: usize,
}

impl<'q> Projector<'q> {
    fn new(ctx: &Ctx, p: &'q Projection, slots: usize) -> Result<Self> {
        let number = |e: &Option<Expr>, what: &str| -> Result<Option<usize>> {
            let Some(e) = e else { return Ok(None) };
            match ctx.eval(e, &mut vec![Value::Null; slots])? {
                Value::Int(i) if i >= 0 => Ok(Some(i as usize)),
                v => query_err(format!("{what} needs a non-negative integer, not {v}")),
            }
        };
        Ok(Projector {
            p,
            skip: number(&p.skip, "SKIP")?.unwrap_or(0),
            limit: number(&p.limit, "LIMIT")?.unwrap_or(usize::MAX),
            groups: FxMap::default(),
            group_list: Vec::new(),
            seen: FxSet::default(),
            rows: Vec::new(),
            skipped: 0,
        })
    }

    /// True when no further input can change the result.
    fn full(&self) -> bool {
        self.limit == 0 || (self.p.aggs.is_empty() && self.p.order.is_empty() && self.rows.len() >= self.limit)
    }

    fn push(&mut self, ctx: &Ctx, row: &mut Row) -> Result<Flow> {
        if self.p.aggs.is_empty() {
            return self.emit(ctx, row);
        }
        let key = self
            .p
            .items
            .iter()
            .filter(|i| i.grouping)
            .map(|i| ctx.eval(&i.expr, row))
            .collect::<Result<Vec<_>>>()?;
        let at = match self.groups.get(&key) {
            Some(g) => *g,
            None => {
                self.group_list.push(self.new_group(row.clone()));
                self.groups.insert(key, self.group_list.len() - 1);
                self.group_list.len() - 1
            }
        };
        for (spec, (acc, seen)) in self.p.aggs.iter().zip(&mut self.group_list[at].accs) {
            let v = match &spec.arg {
                Some(e) => ctx.eval(e, row)?,
                None => Value::Bool(true),
            };
            if !v.is_null() && seen.as_mut().is_none_or(|s| s.insert(v.clone())) {
                acc.add(v)?;
            }
        }
        Ok(Continue(()))
    }

    fn new_group(&self, sample: Row) -> Group {
        let accs = self.p.aggs.iter().map(|a| (Acc::new(a.kind), a.distinct.then(FxSet::default))).collect();
        Group { accs, sample }
    }

    /// Adds one output row, computed from `row`.
    fn emit(&mut self, ctx: &Ctx, row: &mut Row) -> Result<Flow> {
        let mut values = Vec::with_capacity(self.p.items.len());
        for i in &self.p.items {
            values.push(ctx.eval(&i.expr, row)?);
        }
        if self.p.distinct && !self.seen.insert(values.clone()) {
            return Ok(Continue(()));
        }
        if self.p.order.is_empty() {
            if self.skipped < self.skip {
                self.skipped += 1;
            } else {
                self.rows.push((vec![], values));
            }
            return Ok(if self.rows.len() >= self.limit { Break(()) } else { Continue(()) });
        }
        // ORDER BY can use both the old variables and the new columns.
        for (i, v) in self.p.items.iter().zip(&values) {
            row[i.slot] = v.clone();
        }
        let keys = self.p.order.iter().map(|(e, _)| ctx.eval(e, row)).collect::<Result<_>>()?;
        self.rows.push((keys, values));
        // With a LIMIT, keep only the best candidates instead of everything.
        let keep = self.limit.saturating_add(self.skip);
        if self.rows.len() > keep.saturating_mul(2).saturating_add(1024) {
            self.sort();
            self.rows.truncate(keep);
        }
        Ok(Continue(()))
    }

    fn sort(&mut self) {
        let order = &self.p.order;
        self.rows.sort_by(|(a, _), (b, _)| {
            a.iter()
                .zip(b)
                .zip(order)
                .map(|((a, b), (_, desc))| if *desc { b.cmp(a) } else { a.cmp(b) })
                .find(|o| o.is_ne())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }

    fn finish(mut self, ctx: &Ctx, slots: usize) -> Result<Vec<Vec<Value>>> {
        if !self.p.aggs.is_empty() && self.limit > 0 {
            if self.group_list.is_empty() && !self.p.items.iter().any(|i| i.grouping) {
                // `RETURN count(*)` over nothing is one row, not none.
                self.group_list.push(self.new_group(vec![Value::Null; slots]));
            }
            for g in std::mem::take(&mut self.group_list) {
                let mut row = g.sample;
                for (spec, (acc, _)) in self.p.aggs.iter().zip(g.accs) {
                    row[spec.slot] = acc.finish();
                }
                if self.emit(ctx, &mut row)?.is_break() {
                    break;
                }
            }
        }
        if !self.p.order.is_empty() {
            self.sort();
            self.rows.drain(..self.skip.min(self.rows.len()));
            self.rows.truncate(self.limit);
        }
        let mut out: Vec<Vec<Value>> = self.rows.into_iter().map(|(_, v)| v).collect();
        if let Some(f) = &self.p.filter {
            let mut row = vec![Value::Null; slots];
            let mut kept = Vec::new();
            for values in out {
                for (i, v) in self.p.items.iter().zip(&values) {
                    row[i.slot] = v.clone();
                }
                if ctx.test(f, &mut row)? {
                    kept.push(values);
                }
            }
            out = kept;
        }
        Ok(out)
    }
}

// ---- writing clauses ----

impl Exec<'_> {
    fn ctx(&self) -> Ctx<'_> {
        Ctx {
            store: self.store.get(),
            names: self.names,
            syms: &self.syms,
            params: self.params,
            interrupts: self.interrupts,
            started_at: self.started_at,
        }
    }
    fn sym(&self, n: Name) -> Sym {
        self.syms[n].expect("a writing query interns all its names")
    }

    fn write(&mut self, c: &Clause, mut rows: Vec<Row>) -> Result<Vec<Row>> {
        match c {
            Clause::Create(paths) => {
                for row in &mut rows {
                    self.ctx().check_interrupt()?;
                    paths.iter().try_for_each(|p| self.create(p, row))?;
                }
            }
            Clause::Merge { pattern, on_create, on_match } => return self.merge(pattern, on_create, on_match, rows),
            Clause::Set(items) | Clause::Remove(items) => {
                for row in &mut rows {
                    self.ctx().check_interrupt()?;
                    self.set(items, row)?;
                }
            }
            Clause::Delete { detach, targets } => self.delete(*detach, targets, &mut rows)?,
            _ => unreachable!("not a writing clause"),
        }
        Ok(rows)
    }

    fn new_props(&mut self, props: &[(Name, Expr)], map: &Option<Expr>, row: &mut Row) -> Result<Props> {
        if let Some(e) = map {
            let v = self.ctx().eval(e, row)?;
            let Value::Map(m) = v else { return query_err(format!("Expected a map of properties but got {v}")) };
            let store = self.store.get_mut()?;
            return Ok(m.iter().map(|(k, v)| (store.intern(k), v.clone())).collect());
        }
        let ctx = self.ctx();
        props.iter().map(|(k, e)| Ok((self.sym(*k), ctx.eval(e, row)?))).collect()
    }

    fn create(&mut self, p: &PathPat, row: &mut Row) -> Result<()> {
        for n in p.nodes.iter().filter(|n| n.new) {
            let props = self.new_props(&n.props, &n.prop_map, row)?;
            let labels = n.labels.iter().map(|l| self.sym(*l)).collect::<Vec<_>>();
            self.counters.nodes_created += 1;
            self.counters.labels_added += labels.len();
            self.counters.properties_set += props.iter().filter(|(_, v)| !v.is_null()).count();
            row[n.slot] = Value::Node(self.store.get_mut()?.create_node(labels, props)?);
        }
        for (i, r) in p.rels.iter().enumerate() {
            let props = self.new_props(&r.props, &r.prop_map, row)?;
            let end = |n: &NodePat| match &row[n.slot] {
                Value::Node(n) => Ok(*n),
                v => query_err(format!("A relationship must connect two nodes, not a {}", v.type_name())),
            };
            let (a, b) = (end(&p.nodes[i])?, end(&p.nodes[i + 1])?);
            let (from, to) = if r.dir == Dir::In { (b, a) } else { (a, b) };
            let ty = self.sym(r.types[0]);
            self.counters.relationships_created += 1;
            self.counters.properties_set += props.iter().filter(|(_, v)| !v.is_null()).count();
            row[r.slot] = Value::Rel(self.store.get_mut()?.create_rel(from, ty, to, props)?);
        }
        if let Some(slot) = p.slot {
            row[slot] = Value::Path(Arc::new(Path {
                nodes: p.nodes.iter().filter_map(|n| row[n.slot].as_node()).collect(),
                rels: p.rels.iter().filter_map(|r| row[r.slot].as_rel()).collect(),
            }));
        }
        Ok(())
    }

    fn merge(
        &mut self,
        pattern: &SubPattern,
        on_create: &[SetItem],
        on_match: &[SetItem],
        rows: Vec<Row>,
    ) -> Result<Vec<Row>> {
        let path = &pattern.paths[0];
        let mut out = Vec::with_capacity(rows.len());
        for mut row in rows {
            let ctx = self.ctx();
            ctx.check_interrupt()?;
            let props = path.nodes.iter().flat_map(|n| &n.props).chain(path.rels.iter().flat_map(|r| &r.props));
            for (k, e) in props {
                if ctx.eval(e, &mut row)?.is_null() {
                    return query_err(format!("MERGE cannot use null for property {}", self.names[*k]));
                }
            }
            for n in path.nodes.iter().filter(|n| pattern.bound.contains(&n.slot)) {
                if row[n.slot].as_node().is_none() {
                    return query_err("MERGE cannot use a variable that is not a node");
                }
            }
            let plan = pattern.plan.get_or_init(|| plan(&ctx, pattern));
            let mut found = Vec::new();
            let _ = search(&ctx, plan, &mut row, &mut |r| {
                found.push(r.clone());
                Ok(Continue(()))
            })?;
            if found.is_empty() {
                self.create(path, &mut row)?;
                self.set(on_create, &mut row)?;
                out.push(row);
            } else {
                for mut row in found {
                    self.set(on_match, &mut row)?;
                    out.push(row);
                }
            }
        }
        Ok(out)
    }

    fn entity(&self, target: &Expr, row: &mut Row) -> Result<Option<Entity>> {
        match self.ctx().eval(target, row)? {
            Value::Null => Ok(None),
            Value::Node(n) => Ok(Some(Entity::Node(n))),
            Value::Rel(r) => Ok(Some(Entity::Rel(r))),
            v => query_err(format!("Cannot change a {}", v.type_name())),
        }
    }

    fn set(&mut self, items: &[SetItem], row: &mut Row) -> Result<()> {
        for item in items {
            match item {
                SetItem::Prop { target, key, value } => {
                    let Some(e) = self.entity(target, row)? else { continue };
                    let v = self.ctx().eval(value, row)?;
                    let key = self.sym(*key);
                    self.counters.properties_set += usize::from(self.store.get_mut()?.set_prop(e, key, v)?);
                }
                SetItem::Map { target, value, replace } => {
                    let Some(e) = self.entity(target, row)? else { continue };
                    let v = self.ctx().eval(value, row)?;
                    let Some(map) = super::functions::properties(&self.ctx(), &v).map(Option::unwrap_or_default)
                    else {
                        return query_err(format!("Expected a map of properties but got {v}"));
                    };
                    let store = self.store.get_mut()?;
                    if *replace {
                        let old: Vec<Sym> = store.props(e).into_iter().flatten().map(|(k, _)| *k).collect();
                        for k in old.into_iter().filter(|k| !map.contains_key(store.name(*k))).collect::<Vec<_>>() {
                            self.counters.properties_set += usize::from(store.set_prop(e, k, Value::Null)?);
                        }
                    }
                    for (k, v) in map {
                        let k = store.intern(&k);
                        self.counters.properties_set += usize::from(store.set_prop(e, k, v)?);
                    }
                }
                SetItem::Labels { target, labels, on } => {
                    let node = match self.entity(target, row)? {
                        None => continue,
                        Some(Entity::Node(n)) => n,
                        Some(Entity::Rel(_)) => return query_err("The type of a relationship cannot be changed"),
                    };
                    for l in labels {
                        let l = self.sym(*l);
                        let changed = usize::from(self.store.get_mut()?.set_label(node, l, *on)?);
                        if *on {
                            self.counters.labels_added += changed;
                        } else {
                            self.counters.labels_removed += changed;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Collects every target first so `DELETE r, n` works in any order and across rows.
    fn delete(&mut self, detach: bool, targets: &[Expr], rows: &mut [Row]) -> Result<()> {
        fn collect(v: Value, nodes: &mut Vec<NodeId>, rels: &mut Vec<RelId>) -> Result<()> {
            match v {
                Value::Null => {}
                Value::Node(n) => nodes.push(n),
                Value::Rel(r) => rels.push(r),
                Value::Path(p) => {
                    nodes.extend(&p.nodes);
                    rels.extend(&p.rels);
                }
                Value::List(l) => return l.iter().try_for_each(|v| collect(v.clone(), nodes, rels)),
                v => return query_err(format!("Cannot delete a {}", v.type_name())),
            }
            Ok(())
        }
        let (mut nodes, mut rels) = (Vec::new(), Vec::new());
        let ctx = self.ctx();
        for row in rows {
            for t in targets {
                collect(ctx.eval(t, row)?, &mut nodes, &mut rels)?;
            }
        }
        for r in rels {
            self.counters.relationships_deleted += usize::from(self.store.get_mut()?.delete_rel(r));
        }
        for n in nodes {
            self.ctx().check_interrupt()?;
            if let Some(rels) = self.store.get_mut()?.delete_node(n, detach)? {
                self.counters.nodes_deleted += 1;
                self.counters.relationships_deleted += rels;
            }
        }
        Ok(())
    }
}
