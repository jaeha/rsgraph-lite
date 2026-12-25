use super::functions::FuncId;
use super::plan::Plan;
use crate::value::Value;
use std::sync::{Arc, OnceLock};

/// Index into `Query::names`; resolved to a store symbol once per execution.
pub(crate) type Name = usize;
/// Index into the row. Every variable of a query has its own slot, so scopes never clash.
pub(crate) type Slot = usize;

#[derive(Debug)]
pub(crate) enum Statement {
    Query(Query),
    CreateIndex { name: Option<String>, label: String, key: String, unique: bool, if_not_exists: bool },
    DropIndex { name: String, if_exists: bool },
    ShowIndexes,
}

#[derive(Debug)]
pub(crate) struct Query {
    pub clauses: Vec<Clause>,
    pub names: Vec<Arc<str>>,
    /// Row width.
    pub slots: usize,
    /// Empty when there is no RETURN.
    pub columns: Vec<String>,
}

#[derive(Debug)]
pub(crate) enum Clause {
    Match { optional: bool, pattern: SubPattern },
    Unwind { list: Expr, slot: Slot },
    /// WITH and RETURN.
    Project(Projection),
    Create(Vec<PathPat>),
    Merge { pattern: SubPattern, on_create: Vec<SetItem>, on_match: Vec<SetItem> },
    Set(Vec<SetItem>),
    Remove(Vec<SetItem>),
    Delete { detach: bool, targets: Vec<Expr> },
}

impl Clause {
    pub fn is_write(&self) -> bool {
        !matches!(self, Clause::Match { .. } | Clause::Unwind { .. } | Clause::Project(_))
    }
}

#[derive(Debug)]
pub(crate) enum SetItem {
    /// `a.b = value`; in REMOVE the value is a null literal.
    Prop { target: Expr, key: Name, value: Expr },
    /// `a = map` or `a += map`.
    Map { target: Expr, value: Expr, replace: bool },
    Labels { target: Expr, labels: Vec<Name>, on: bool },
}

#[derive(Debug, Default)]
pub(crate) struct Projection {
    pub items: Vec<ProjItem>,
    /// Aggregates pulled out of the items; the items refer to their slots.
    pub aggs: Vec<AggSpec>,
    pub distinct: bool,
    /// Expression and "descending".
    pub order: Vec<(Expr, bool)>,
    pub skip: Option<Expr>,
    pub limit: Option<Expr>,
    pub filter: Option<Expr>,
}

#[derive(Debug)]
pub(crate) struct ProjItem {
    pub expr: Expr,
    pub slot: Slot,
    /// False if the item contains an aggregate; such items do not form groups.
    pub grouping: bool,
}

#[derive(Debug)]
pub(crate) struct AggSpec {
    pub kind: AggKind,
    pub distinct: bool,
    /// `None` for `count(*)`.
    pub arg: Option<Expr>,
    pub slot: Slot,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum AggKind {
    Count,
    Sum,
    Avg,
    Min,
    Max,
    Collect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Dir {
    Out,
    In,
    Both,
}
impl Dir {
    pub fn reverse(self) -> Dir {
        match self {
            Dir::Out => Dir::In,
            Dir::In => Dir::Out,
            Dir::Both => Dir::Both,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NodePat {
    pub slot: Slot,
    /// First mention of the variable, so CREATE must make the node.
    pub new: bool,
    pub labels: Vec<Name>,
    pub props: Vec<(Name, Expr)>,
    /// `(n $props)`: only in CREATE.
    pub prop_map: Option<Expr>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RelPat {
    pub slot: Slot,
    pub types: Vec<Name>,
    pub dir: Dir,
    pub props: Vec<(Name, Expr)>,
    pub prop_map: Option<Expr>,
    /// `*min..max`
    pub range: Option<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PathPat {
    pub slot: Option<Slot>,
    pub shortest: bool,
    /// `nodes.len() == rels.len() + 1`
    pub nodes: Vec<NodePat>,
    pub rels: Vec<RelPat>,
}

/// A pattern to search for, given already bound variables.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SubPattern {
    pub paths: Vec<PathPat>,
    pub filter: Option<Expr>,
    pub bound: Vec<Slot>,
    /// Built on first use, when index and label statistics are known.
    pub plan: OnceLock<Plan>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BinOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    In,
    StartsWith,
    EndsWith,
    Contains,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Quant {
    All,
    Any,
    None,
    Single,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Expr {
    Lit(Value),
    Param(String),
    Slot(Slot),
    Prop(Box<Expr>, Name),
    List(Vec<Expr>),
    Map(Vec<(Name, Expr)>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Xor(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    IsNull(Box<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Slice(Box<Expr>, Option<Box<Expr>>, Option<Box<Expr>>),
    Case { subject: Option<Box<Expr>>, whens: Vec<(Expr, Expr)>, default: Option<Box<Expr>> },
    Func(FuncId, Vec<Expr>),
    /// Only exists while parsing; replaced by a slot in the projection.
    Agg { kind: AggKind, distinct: bool, arg: Option<Box<Expr>> },
    ListComp { slot: Slot, list: Box<Expr>, filter: Option<Box<Expr>>, map: Option<Box<Expr>> },
    Quant { kind: Quant, slot: Slot, list: Box<Expr>, pred: Box<Expr> },
    HasLabels(Box<Expr>, Vec<Name>),
    Exists(Box<SubPattern>),
}

impl Expr {
    pub fn children_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            Expr::Lit(_) | Expr::Param(_) | Expr::Slot(_) => vec![],
            Expr::Prop(e, _) | Expr::Not(e) | Expr::Neg(e) | Expr::IsNull(e) | Expr::HasLabels(e, _) => vec![e],
            Expr::List(v) | Expr::And(v) | Expr::Or(v) | Expr::Func(_, v) => v.iter_mut().collect(),
            Expr::Map(v) => v.iter_mut().map(|(_, e)| e).collect(),
            Expr::Xor(a, b) | Expr::Bin(_, a, b) | Expr::Index(a, b) => vec![a, b],
            Expr::Slice(a, b, c) => {
                let mut v: Vec<&mut Expr> = vec![a];
                v.extend(b.as_deref_mut());
                v.extend(c.as_deref_mut());
                v
            }
            Expr::Case { subject, whens, default } => {
                let mut v: Vec<&mut Expr> = subject.as_deref_mut().into_iter().collect();
                v.extend(whens.iter_mut().flat_map(|(a, b)| [a, b]));
                v.extend(default.as_deref_mut());
                v
            }
            Expr::Agg { arg, .. } => arg.as_deref_mut().into_iter().collect(),
            Expr::ListComp { list, filter, map, .. } => {
                let mut v: Vec<&mut Expr> = vec![list];
                v.extend(filter.as_deref_mut());
                v.extend(map.as_deref_mut());
                v
            }
            Expr::Quant { list, pred, .. } => vec![list, pred],
            Expr::Exists(p) => {
                let mut v = Vec::new();
                for path in &mut p.paths {
                    v.extend(path.nodes.iter_mut().flat_map(|n| n.props.iter_mut().map(|(_, e)| e)));
                    v.extend(path.rels.iter_mut().flat_map(|r| r.props.iter_mut().map(|(_, e)| e)));
                }
                v.extend(p.filter.as_mut());
                v
            }
        }
    }

    /// Slots this expression needs from outside, i.e. excluding its own local variables.
    pub fn free_slots(&self) -> Vec<Slot> {
        fn go(e: &mut Expr, out: &mut Vec<Slot>) {
            let start = out.len();
            if let Expr::Slot(s) = e {
                out.push(*s);
            }
            for c in e.children_mut() {
                go(c, out);
            }
            match e {
                Expr::ListComp { slot, .. } | Expr::Quant { slot, .. } => {
                    let own = out.split_off(start);
                    out.extend(own.into_iter().filter(|s| s != slot));
                }
                Expr::Exists(p) => {
                    let mut own = out.split_off(start);
                    for path in &p.paths {
                        own.extend(path.nodes.iter().map(|n| n.slot));
                        own.extend(path.rels.iter().map(|r| r.slot));
                    }
                    out.extend(own.into_iter().filter(|s| p.bound.contains(s)));
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        go(&mut self.clone(), &mut out);
        out
    }
}
