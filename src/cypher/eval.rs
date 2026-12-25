//! Expression evaluation.

use super::ast::*;
use super::exec::pattern_exists;
use super::functions;
use crate::error::{Error, Result, query_err};
use crate::store::{Entity, Store, Sym, prop};
use crate::value::{Params, Value};
use std::cmp::Ordering;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering as Atomic};

/// Everything an expression can read besides the current row.
pub(crate) struct Ctx<'a> {
    pub store: &'a Store,
    pub names: &'a [Arc<str>],
    /// `names` resolved to symbols; `None` if the store has never seen the name.
    pub syms: &'a [Option<Sym>],
    pub params: &'a Params,
    pub interrupts: &'a AtomicU64,
    pub started_at: u64,
}

pub(crate) type Row = Vec<Value>;

fn truth(v: Option<bool>) -> Value {
    v.map_or(Value::Null, Value::Bool)
}

fn type_err<T>(op: &str, a: &Value, b: &Value) -> Result<T> {
    query_err(format!("Cannot use {op} on a {} and a {}", a.type_name(), b.type_name()))
}

impl Ctx<'_> {
    #[inline]
    pub fn check_interrupt(&self) -> Result<()> {
        if self.interrupts.load(Atomic::Relaxed) == self.started_at { Ok(()) } else { Err(Error::Interrupted) }
    }

    /// Evaluates a condition; null counts as not true.
    pub fn test(&self, e: &Expr, row: &mut Row) -> Result<bool> {
        Ok(self.bool(e, row)? == Some(true))
    }

    fn bool(&self, e: &Expr, row: &mut Row) -> Result<Option<bool>> {
        match self.eval(e, row)? {
            Value::Bool(b) => Ok(Some(b)),
            Value::Null => Ok(None),
            v => query_err(format!("Expected a Boolean but got {v}")),
        }
    }

    pub fn has_labels(&self, v: &Value, labels: &[Name]) -> bool {
        let Some(n) = v.as_node().and_then(|n| self.store.node(n)) else { return false };
        labels.iter().all(|l| self.syms[*l].is_some_and(|s| n.labels.contains(&s)))
    }

    pub fn eval(&self, e: &Expr, row: &mut Row) -> Result<Value> {
        Ok(match e {
            Expr::Lit(v) => v.clone(),
            Expr::Slot(s) => row[*s].clone(),
            Expr::Param(p) => match self.params.get(p) {
                Some(v) => v.clone(),
                None => return query_err(format!("Missing parameter ${p}")),
            },
            Expr::Prop(e, key) => {
                // Avoid cloning the base value for the common `variable.property`.
                let owned;
                let base = if let Expr::Slot(s) = &**e {
                    &row[*s]
                } else {
                    owned = self.eval(e, row)?;
                    &owned
                };
                self.property(base, *key)?
            }
            Expr::List(v) => Value::list(v.iter().map(|e| self.eval(e, row)).collect::<Result<_>>()?),
            Expr::Map(v) => Value::Map(Arc::new(
                v.iter().map(|(k, e)| Ok((self.names[*k].clone(), self.eval(e, row)?))).collect::<Result<_>>()?,
            )),
            Expr::And(v) | Expr::Or(v) => {
                let decisive = matches!(e, Expr::Or(_));
                let mut unknown = false;
                for e in v {
                    match self.bool(e, row)? {
                        Some(b) if b == decisive => return Ok(Value::Bool(decisive)),
                        None => unknown = true,
                        _ => {}
                    }
                }
                truth((!unknown).then_some(!decisive))
            }
            Expr::Xor(a, b) => match (self.bool(a, row)?, self.bool(b, row)?) {
                (Some(a), Some(b)) => Value::Bool(a ^ b),
                _ => Value::Null,
            },
            Expr::Not(e) => truth(self.bool(e, row)?.map(|b| !b)),
            Expr::Neg(e) => match self.eval(e, row)? {
                Value::Null => Value::Null,
                Value::Int(i) => i.checked_neg().map(Value::Int).ok_or_else(overflow)?,
                Value::Float(f) => Value::Float(-f),
                v => return query_err(format!("Cannot negate a {}", v.type_name())),
            },
            Expr::Bin(op, a, b) => {
                let a = self.eval(a, row)?;
                let b = self.eval(b, row)?;
                binary(*op, &a, &b)?
            }
            Expr::IsNull(e) => Value::Bool(self.eval(e, row)?.is_null()),
            Expr::Index(e, i) => {
                let base = self.eval(e, row)?;
                let i = self.eval(i, row)?;
                match (&base, &i) {
                    (Value::Null, _) | (_, Value::Null) => Value::Null,
                    (Value::List(l), Value::Int(i)) => {
                        let at = if *i < 0 { *i + l.len() as i64 } else { *i };
                        usize::try_from(at).ok().and_then(|i| l.get(i)).cloned().unwrap_or(Value::Null)
                    }
                    (_, Value::String(k)) => match functions::properties(self, &base) {
                        Some(m) => m.and_then(|mut m| m.remove(k)).unwrap_or(Value::Null),
                        None => return type_err("[ ]", &base, &i),
                    },
                    _ => return type_err("[ ]", &base, &i),
                }
            }
            Expr::Slice(e, from, to) => {
                let base = self.eval(e, row)?;
                let from = from.as_ref().map_or(Ok(Value::Int(0)), |e| self.eval(e, row))?;
                let to = to.as_ref().map_or(Ok(Value::Int(i64::MAX)), |e| self.eval(e, row))?;
                match (&base, &from, &to) {
                    (Value::Null, ..) | (_, Value::Null, _) | (.., Value::Null) => Value::Null,
                    (Value::List(l), Value::Int(a), Value::Int(b)) => {
                        let n = l.len() as i64;
                        let clamp = |i: i64| (if i < 0 { i + n } else { i }).clamp(0, n) as usize;
                        Value::list(l.get(clamp(*a)..clamp(*b)).unwrap_or(&[]).to_vec())
                    }
                    _ => return query_err("A slice needs a list and integer bounds"),
                }
            }
            Expr::Case { subject, whens, default } => {
                let subject = subject.as_ref().map(|s| self.eval(s, row)).transpose()?;
                for (when, then) in whens {
                    let hit = match &subject {
                        Some(s) => s.equals(&self.eval(when, row)?) == Some(true),
                        None => self.test(when, row)?,
                    };
                    if hit {
                        return self.eval(then, row);
                    }
                }
                default.as_ref().map_or(Ok(Value::Null), |e| self.eval(e, row))?
            }
            Expr::Func(id, args) => {
                let args = args.iter().map(|a| self.eval(a, row)).collect::<Result<Vec<_>>>()?;
                (functions::get(*id).call)(self, &args)?
            }
            Expr::Agg { .. } => return query_err("Aggregates are not allowed here"),
            Expr::ListComp { slot, list, filter, map } => {
                let Some(list) = self.list(list, row)? else { return Ok(Value::Null) };
                let mut out = Vec::new();
                for v in list.iter() {
                    self.check_interrupt()?;
                    row[*slot] = v.clone();
                    if let Some(f) = filter
                        && !self.test(f, row)?
                    {
                        continue;
                    }
                    out.push(match map {
                        Some(m) => self.eval(m, row)?,
                        None => v.clone(),
                    });
                }
                Value::list(out)
            }
            Expr::Quant { kind, slot, list, pred } => {
                let Some(list) = self.list(list, row)? else { return Ok(Value::Null) };
                let (mut yes, mut unknown) = (0, 0);
                for v in list.iter() {
                    self.check_interrupt()?;
                    row[*slot] = v.clone();
                    match self.bool(pred, row)? {
                        Some(true) => yes += 1,
                        None => unknown += 1,
                        Some(false) => {}
                    }
                }
                let no = list.len() - yes - unknown;
                truth(match kind {
                    Quant::All if no > 0 => Some(false),
                    Quant::Any if yes > 0 => Some(true),
                    Quant::None if yes > 0 => Some(false),
                    Quant::Single if yes > 1 => Some(false),
                    _ if unknown > 0 => None,
                    Quant::All | Quant::None => Some(true),
                    Quant::Any => Some(false),
                    Quant::Single => Some(yes == 1),
                })
            }
            Expr::HasLabels(e, labels) => match self.eval(e, row)? {
                Value::Null => Value::Null,
                Value::Rel(r) => Value::Bool(
                    self.store.rel(r).is_some_and(|r| labels.iter().all(|l| self.syms[*l] == Some(r.ty))),
                ),
                v => Value::Bool(self.has_labels(&v, labels)),
            },
            Expr::Exists(p) => Value::Bool(pattern_exists(self, p, row)?),
        })
    }

    fn list(&self, e: &Expr, row: &mut Row) -> Result<Option<Arc<Vec<Value>>>> {
        match self.eval(e, row)? {
            Value::List(l) => Ok(Some(l)),
            Value::Null => Ok(None),
            v => query_err(format!("Expected a List but got a {}", v.type_name())),
        }
    }

    fn property(&self, base: &Value, key: Name) -> Result<Value> {
        let props = match base {
            Value::Null => return Ok(Value::Null),
            Value::Map(m) => return Ok(m.get(&self.names[key]).cloned().unwrap_or(Value::Null)),
            Value::Node(n) => self.store.props(Entity::Node(*n)),
            Value::Rel(r) => self.store.props(Entity::Rel(*r)),
            v => return query_err(format!("A {} has no property {}", v.type_name(), self.names[key])),
        };
        Ok(props.zip(self.syms[key]).and_then(|(p, k)| prop(p, k)).cloned().unwrap_or(Value::Null))
    }
}

fn overflow() -> Error {
    Error::Query("Integer overflow".into())
}

fn binary(op: BinOp, a: &Value, b: &Value) -> Result<Value> {
    use BinOp::*;
    use Value::{Float, Int, List, Null};
    let order = |f: fn(Ordering) -> bool| Ok(truth(a.compare(b).map(f)));
    match op {
        Eq => return Ok(truth(a.equals(b))),
        Ne => return Ok(truth(a.equals(b).map(|e| !e))),
        Lt => return order(Ordering::is_lt),
        Le => return order(Ordering::is_le),
        Gt => return order(Ordering::is_gt),
        Ge => return order(Ordering::is_ge),
        In => {
            let list = match b {
                List(l) => l,
                Null => return Ok(Null),
                _ => return type_err("IN", a, b),
            };
            let mut unknown = false;
            for v in list.iter() {
                match a.equals(v) {
                    Some(true) => return Ok(Value::Bool(true)),
                    None => unknown = true,
                    Some(false) => {}
                }
            }
            return Ok(truth((!unknown).then_some(false)));
        }
        StartsWith | EndsWith | Contains => {
            return Ok(match (a.as_str(), b.as_str()) {
                (Some(a), Some(b)) => Value::Bool(match op {
                    StartsWith => a.starts_with(b),
                    EndsWith => a.ends_with(b),
                    _ => a.contains(b),
                }),
                _ => Null,
            });
        }
        _ => {}
    }
    if op == Add {
        // Lists concatenate, and a list can take a single extra element, including null.
        match (a, b) {
            (List(x), List(y)) => return Ok(Value::list(x.iter().chain(y.iter()).cloned().collect())),
            (List(x), y) => return Ok(Value::list(x.iter().chain([y]).cloned().collect())),
            (x, List(y)) => return Ok(Value::list([x].into_iter().chain(y.iter()).cloned().collect())),
            _ => {}
        }
    }
    let symbol = match op {
        Add => "+",
        Sub => "-",
        Mul => "*",
        Div => "/",
        Mod => "%",
        _ => "^",
    };
    match (a, b) {
        (Null, _) | (_, Null) => Ok(Null),
        (Int(x), Int(y)) => {
            if matches!(op, Div | Mod) && *y == 0 {
                return query_err("Division by zero");
            }
            match op {
                Add => x.checked_add(*y),
                Sub => x.checked_sub(*y),
                Mul => x.checked_mul(*y),
                Div => x.checked_div(*y),
                Mod => x.checked_rem(*y),
                _ => return Ok(Float((*x as f64).powf(*y as f64))),
            }
            .map(Int)
            .ok_or_else(overflow)
        }
        (Value::String(_), y) | (y, Value::String(_)) if op == Add => {
            if !matches!(y, Value::String(_) | Int(_) | Float(_) | Value::Bool(_)) {
                return type_err(symbol, a, b);
            }
            let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            Ok((text(a) + &text(b)).into())
        }
        _ => {
            let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) else { return type_err(symbol, a, b) };
            Ok(Float(match op {
                Add => x + y,
                Sub => x - y,
                Mul => x * y,
                Div => x / y,
                Mod => x % y,
                _ => x.powf(y),
            }))
        }
    }
}
