//! Turns a pattern into an ordered list of steps.
//!
//! Each path starts at its cheapest node (already bound, then indexed, then rarest label) and
//! grows outwards. Conditions run as soon as the variables they need are bound.

use super::ast::*;
use super::eval::Ctx;
use super::functions;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Plan {
    /// Conditions that only need variables bound outside the pattern.
    pub before: Vec<Expr>,
    pub steps: Vec<(Step, Vec<Expr>)>,
    /// Slots this pattern binds; OPTIONAL MATCH sets them to null when nothing matches.
    pub new_slots: Vec<Slot>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Step {
    /// The variable already has a value; only check it.
    Bound { slot: Slot, labels: Vec<Name> },
    AllNodes { slot: Slot },
    /// `id(n) = value`
    ById { slot: Slot, value: Expr, labels: Vec<Name> },
    ByLabel { slot: Slot, by: Name, labels: Vec<Name> },
    ByIndex { slot: Slot, by: Name, key: Name, value: Expr, labels: Vec<Name> },
    Expand(Expand),
    ExpandMany { expand: Expand, min: u32, max: u32, props: Vec<(Name, Expr)>, reversed: bool },
    Shortest { expand: Expand, min: u32, max: u32, props: Vec<(Name, Expr)> },
    /// Assembles a named path from its bound parts.
    BindPath { slot: Slot, start: Slot, rels: Vec<Slot> },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Expand {
    pub from: Slot,
    pub to: Slot,
    pub rel: Slot,
    pub types: Vec<Name>,
    pub dir: Dir,
    pub labels: Vec<Name>,
    /// The far node already has a value, so this step only checks for a connection.
    pub to_bound: bool,
}

struct Planner<'a, 'c> {
    ctx: &'a Ctx<'c>,
    bound: Vec<Slot>,
    conditions: Vec<Expr>,
    steps: Vec<(Step, Vec<Expr>)>,
}

pub(crate) fn plan(ctx: &Ctx, p: &SubPattern) -> Plan {
    let mut conditions = Vec::new();
    match &p.filter {
        Some(Expr::And(v)) => conditions.extend(v.iter().cloned()),
        Some(e) => conditions.push(e.clone()),
        None => {}
    }
    // `(n {k: v})` is the same as `WHERE n.k = v`; variable-length relationships are checked
    // hop by hop instead.
    let equal = |slot: Slot, (k, e): &(Name, Expr)| {
        Expr::Bin(BinOp::Eq, Box::new(Expr::Prop(Box::new(Expr::Slot(slot)), *k)), Box::new(e.clone()))
    };
    for path in &p.paths {
        for n in &path.nodes {
            conditions.extend(n.props.iter().map(|kv| equal(n.slot, kv)));
        }
        for r in path.rels.iter().filter(|r| r.range.is_none()) {
            conditions.extend(r.props.iter().map(|kv| equal(r.slot, kv)));
        }
    }

    let mut pl = Planner { ctx, bound: p.bound.clone(), conditions, steps: Vec::new() };
    let before = pl.ready_conditions();
    let mut left: Vec<&PathPat> = p.paths.iter().collect();
    while !left.is_empty() {
        let (at, start) = (0..left.len())
            .flat_map(|i| (0..left[i].nodes.len()).map(move |n| (i, n)))
            .min_by_key(|(i, n)| pl.cost(&left[*i].nodes[*n]))
            .expect("a path has at least one node");
        pl.path(left.remove(at), start);
    }
    let new_slots = pl.bound.split_off(p.bound.len());
    Plan { before, steps: pl.steps, new_slots }
}

impl Planner<'_, '_> {
    /// Removes and returns the conditions whose variables are all bound.
    fn ready_conditions(&mut self) -> Vec<Expr> {
        let bound = &self.bound;
        self.conditions.extract_if(.., |e| e.free_slots().iter().all(|s| bound.contains(s))).collect()
    }

    fn push(&mut self, step: Step, binds: &[Slot]) {
        for b in binds {
            if !self.bound.contains(b) {
                self.bound.push(*b);
            }
        }
        let ready = self.ready_conditions();
        self.steps.push((step, ready));
    }

    /// Finds `slot.key = value` with an index on it and a value that is already known.
    fn index_for(&self, n: &NodePat) -> Option<(Name, Name, Expr, bool)> {
        self.conditions.iter().find_map(|c| {
            let Expr::Bin(BinOp::Eq, a, b) = c else { return None };
            [(a, b), (b, a)].into_iter().find_map(|(a, value)| {
                let Expr::Prop(base, key) = &**a else { return None };
                if **base != Expr::Slot(n.slot) || !value.free_slots().iter().all(|s| self.bound.contains(s)) {
                    return None;
                }
                let k = self.ctx.syms[*key]?;
                n.labels.iter().find_map(|l| {
                    let i = self.ctx.store.index(self.ctx.syms[*l]?, k)?;
                    Some((*l, *key, (**value).clone(), i.unique))
                })
            })
        })
    }

    /// Finds `id(slot) = value` where the value is already known.
    fn id_for(&self, n: &NodePat) -> Option<Expr> {
        self.conditions.iter().find_map(|c| {
            let Expr::Bin(BinOp::Eq, a, b) = c else { return None };
            [(a, b), (b, a)].into_iter().find_map(|(a, value)| {
                let is_id = matches!(&**a, Expr::Func(f, args)
                    if *f == functions::ID && args[..] == [Expr::Slot(n.slot)]);
                (is_id && value.free_slots().iter().all(|s| self.bound.contains(s))).then(|| (**value).clone())
            })
        })
    }

    fn label_size(&self, l: Name) -> usize {
        self.ctx.syms[l].and_then(|s| self.ctx.store.with_label(s)).map_or(0, |s| s.len())
    }

    fn cost(&self, n: &NodePat) -> usize {
        if self.bound.contains(&n.slot) {
            return 0;
        }
        if self.id_for(n).is_some() {
            return 1;
        }
        match self.index_for(n) {
            Some((.., true)) => 1,
            Some(_) => 10,
            None => {
                let size = n.labels.iter().map(|l| self.label_size(*l)).min();
                // Prefer a label scan over a full scan of equal size.
                size.map_or(self.ctx.store.node_count() + 21, |s| s + 20)
            }
        }
    }

    fn scan(&mut self, n: &NodePat) {
        let (slot, labels) = (n.slot, n.labels.clone());
        let step = if self.bound.contains(&slot) {
            Step::Bound { slot, labels }
        } else if let Some(value) = self.id_for(n) {
            Step::ById { slot, value, labels }
        } else if let Some((by, key, value, _)) = self.index_for(n) {
            Step::ByIndex { slot, by, key, value, labels }
        } else if let Some(by) = n.labels.iter().copied().min_by_key(|l| self.label_size(*l)) {
            Step::ByLabel { slot, by, labels }
        } else {
            Step::AllNodes { slot }
        };
        self.push(step, &[slot]);
    }

    fn path(&mut self, p: &PathPat, start: usize) {
        if p.shortest {
            self.scan(&p.nodes[0]);
            self.scan(&p.nodes[1]);
            let r = &p.rels[0];
            let (min, max) = r.range.expect("checked by the parser");
            let expand = self.expand(r, &p.nodes[0], &p.nodes[1], false);
            self.push(Step::Shortest { expand, min, max, props: r.props.clone() }, &[r.slot]);
        } else {
            self.scan(&p.nodes[start]);
            for i in start..p.rels.len() {
                self.hop(&p.rels[i], &p.nodes[i], &p.nodes[i + 1], false);
            }
            for i in (0..start).rev() {
                self.hop(&p.rels[i], &p.nodes[i + 1], &p.nodes[i], true);
            }
        }
        if let Some(slot) = p.slot {
            let rels = p.rels.iter().map(|r| r.slot).collect();
            self.push(Step::BindPath { slot, start: p.nodes[0].slot, rels }, &[slot]);
        }
    }

    fn expand(&self, r: &RelPat, from: &NodePat, to: &NodePat, reversed: bool) -> Expand {
        Expand {
            from: from.slot,
            to: to.slot,
            rel: r.slot,
            types: r.types.clone(),
            dir: if reversed { r.dir.reverse() } else { r.dir },
            labels: to.labels.clone(),
            to_bound: self.bound.contains(&to.slot),
        }
    }

    fn hop(&mut self, r: &RelPat, from: &NodePat, to: &NodePat, reversed: bool) {
        let expand = self.expand(r, from, to, reversed);
        let step = match r.range {
            None => Step::Expand(expand),
            Some((min, max)) => Step::ExpandMany { expand, min, max, props: r.props.clone(), reversed },
        };
        self.push(step, &[r.slot, to.slot]);
    }
}
