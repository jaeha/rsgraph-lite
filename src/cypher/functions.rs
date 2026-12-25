//! Built-in scalar functions.

use super::eval::Ctx;
use crate::error::{Result, query_err};
use crate::store::Entity;
use crate::value::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) struct Func {
    name: &'static str,
    pub min: usize,
    pub max: usize,
    pub call: fn(&Ctx, &[Value]) -> Result<Value>,
}
pub(crate) type FuncId = usize;

pub(crate) fn find(name: &str) -> Option<(FuncId, &'static Func)> {
    FUNCS.iter().enumerate().find(|(_, f)| f.name == name)
}
pub(crate) fn get(id: FuncId) -> &'static Func {
    &FUNCS[id]
}

fn bad<T>(func: &str, v: &Value) -> Result<T> {
    query_err(format!("{func}() does not accept a {}", v.type_name()))
}
fn text<'a>(func: &str, v: &'a Value) -> Result<&'a str> {
    v.as_str().map_or_else(|| bad(func, v), Ok)
}
fn count(func: &str, v: &Value) -> Result<usize> {
    match v.as_i64().map(usize::try_from) {
        Some(Ok(n)) => Ok(n),
        _ => query_err(format!("{func}() needs a non-negative integer, not {v}")),
    }
}

macro_rules! f {
    ($name:literal, $min:literal..=$max:literal, |$c:ident, $a:ident| $body:expr) => {
        Func { name: $name, min: $min, max: $max, call: |$c, $a| $body }
    };
    // Returns null when any argument is null.
    (null $name:literal, $min:literal..=$max:literal, |$c:ident, $a:ident| $body:expr) => {
        Func {
            name: $name,
            min: $min,
            max: $max,
            call: |$c, $a| if $a.iter().any(Value::is_null) { Ok(Value::Null) } else { $body },
        }
    };
    (math $name:literal, $f:expr) => {
        f!(null $name, 1..=1, |_c, a| match a[0].as_f64() {
            Some(x) => Ok(Value::Float($f(x))),
            None => bad($name, &a[0]),
        })
    };
    (text $name:literal, |$s:ident| $body:expr) => {
        f!(null $name, 1..=1, |_c, a| {
            let $s = text($name, &a[0])?;
            Ok(Value::from($body))
        })
    };
}

/// The planner turns `id(n) = value` into a direct lookup.
pub(crate) const ID: FuncId = 0;

static FUNCS: &[Func] = &[
    f!(null "id", 1..=1, |_c, a| match &a[0] {
        Value::Node(n) => Ok(Value::Int(n.0 as i64)),
        Value::Rel(r) => Ok(Value::Int(r.0 as i64)),
        v => bad("id", v),
    }),
    f!("coalesce", 1..=255, |_c, a| Ok(a.iter().find(|v| !v.is_null()).cloned().unwrap_or(Value::Null))),
    // ---- graph ----
    f!(null "labels", 1..=1, |c, a| match &a[0] {
        Value::Node(n) => Ok(c.store.node(*n).map_or(Value::Null, |n| {
            Value::list(n.labels.iter().map(|l| c.store.name(*l).clone().into()).collect())
        })),
        v => bad("labels", v),
    }),
    f!(null "type", 1..=1, |c, a| match &a[0] {
        Value::Rel(r) => Ok(c.store.rel(*r).map_or(Value::Null, |r| c.store.name(r.ty).clone().into())),
        v => bad("type", v),
    }),
    f!(null "properties", 1..=1, |c, a| match properties(c, &a[0]) {
        Some(m) => Ok(m.map_or(Value::Null, |m| Value::Map(Arc::new(m)))),
        None => bad("properties", &a[0]),
    }),
    f!(null "keys", 1..=1, |c, a| match properties(c, &a[0]) {
        Some(m) => Ok(m.map_or(Value::Null, |m| Value::list(m.into_keys().map(Value::from).collect()))),
        None => bad("keys", &a[0]),
    }),
    f!(null "startnode", 1..=1, |c, a| match &a[0] {
        Value::Rel(r) => Ok(c.store.rel(*r).map_or(Value::Null, |r| r.from.into())),
        v => bad("startNode", v),
    }),
    f!(null "endnode", 1..=1, |c, a| match &a[0] {
        Value::Rel(r) => Ok(c.store.rel(*r).map_or(Value::Null, |r| r.to.into())),
        v => bad("endNode", v),
    }),
    f!(null "degree", 1..=1, |c, a| match &a[0] {
        Value::Node(n) => Ok(c.store.node(*n).map_or(Value::Null, |n| ((n.out.len() + n.inc.len()) as i64).into())),
        v => bad("degree", v),
    }),
    f!(null "nodes", 1..=1, |_c, a| match &a[0] {
        Value::Path(p) => Ok(p.nodes.clone().into()),
        v => bad("nodes", v),
    }),
    f!(null "relationships", 1..=1, |_c, a| match &a[0] {
        Value::Path(p) => Ok(p.rels.clone().into()),
        v => bad("relationships", v),
    }),
    f!(null "length", 1..=1, |_c, a| match &a[0] {
        Value::Path(p) => Ok(Value::Int(p.rels.len() as i64)),
        v => bad("length", v),
    }),
    // ---- lists ----
    f!(null "size", 1..=1, |_c, a| match &a[0] {
        Value::List(l) => Ok(Value::Int(l.len() as i64)),
        Value::Map(m) => Ok(Value::Int(m.len() as i64)),
        Value::String(s) => Ok(Value::Int(s.chars().count() as i64)),
        v => bad("size", v),
    }),
    f!(null "head", 1..=1, |_c, a| match a[0].as_list() {
        Some(l) => Ok(l.first().cloned().unwrap_or(Value::Null)),
        None => bad("head", &a[0]),
    }),
    f!(null "last", 1..=1, |_c, a| match a[0].as_list() {
        Some(l) => Ok(l.last().cloned().unwrap_or(Value::Null)),
        None => bad("last", &a[0]),
    }),
    f!(null "tail", 1..=1, |_c, a| match a[0].as_list() {
        Some(l) => Ok(Value::list(l.iter().skip(1).cloned().collect())),
        None => bad("tail", &a[0]),
    }),
    f!(null "reverse", 1..=1, |_c, a| match &a[0] {
        Value::List(l) => Ok(Value::list(l.iter().rev().cloned().collect())),
        Value::String(s) => Ok(s.chars().rev().collect::<String>().into()),
        v => bad("reverse", v),
    }),
    f!(null "range", 2..=3, |_c, a| {
        let int = |v: &Value| v.as_i64().map_or_else(|| bad("range", v), |i| Ok(i128::from(i)));
        let (start, end) = (int(&a[0])?, int(&a[1])?);
        let step = a.get(2).map_or(Ok(1), int)?;
        if step == 0 {
            return query_err("The step of range() cannot be zero");
        }
        let n = ((end - start) / step + 1).max(0);
        if (end - start).signum() * step.signum() < 0 {
            return Ok(Value::list(vec![]));
        }
        if n > 100_000_000 {
            return query_err("range() is limited to 100 million elements");
        }
        Ok(Value::list((0..n).map(|i| Value::Int((start + i * step) as i64)).collect()))
    }),
    // ---- conversion ----
    f!(null "tointeger", 1..=1, |_c, a| Ok(match &a[0] {
        Value::Int(i) => Value::Int(*i),
        Value::Float(f) => float_to_int(*f),
        Value::Bool(b) => Value::Int((*b).into()),
        Value::String(s) => {
            let s = s.trim();
            s.parse().map(Value::Int).unwrap_or_else(|_| s.parse().map_or(Value::Null, float_to_int))
        }
        v => return bad("toInteger", v),
    })),
    f!(null "tofloat", 1..=1, |_c, a| Ok(match &a[0] {
        Value::Int(i) => Value::Float(*i as f64),
        Value::Float(f) => Value::Float(*f),
        Value::String(s) => s.trim().parse().map_or(Value::Null, Value::Float),
        v => return bad("toFloat", v),
    })),
    f!(null "toboolean", 1..=1, |_c, a| Ok(match &a[0] {
        Value::Bool(b) => Value::Bool(*b),
        Value::Int(i) => Value::Bool(*i != 0),
        Value::String(s) if s.trim().eq_ignore_ascii_case("true") => Value::Bool(true),
        Value::String(s) if s.trim().eq_ignore_ascii_case("false") => Value::Bool(false),
        Value::String(_) => Value::Null,
        v => return bad("toBoolean", v),
    })),
    f!(null "tostring", 1..=1, |_c, a| Ok(match &a[0] {
        Value::String(s) => Value::String(s.clone()),
        v => v.to_string().into(),
    })),
    // ---- text ----
    f!(text "tolower", |s| s.to_lowercase()),
    f!(text "toupper", |s| s.to_uppercase()),
    f!(text "trim", |s| s.trim()),
    f!(text "ltrim", |s| s.trim_start()),
    f!(text "rtrim", |s| s.trim_end()),
    f!(null "replace", 3..=3, |_c, a| {
        let (s, from, to) = (text("replace", &a[0])?, text("replace", &a[1])?, text("replace", &a[2])?);
        Ok(s.replace(from, to).into())
    }),
    f!(null "split", 2..=2, |_c, a| {
        let (s, by) = (text("split", &a[0])?, text("split", &a[1])?);
        if by.is_empty() {
            return Ok(Value::list(s.chars().map(|c| c.to_string().into()).collect()));
        }
        Ok(Value::list(s.split(by).map(Value::from).collect()))
    }),
    f!(null "substring", 2..=3, |_c, a| {
        let s = text("substring", &a[0])?.chars().skip(count("substring", &a[1])?);
        Ok(match a.get(2) {
            Some(n) => s.take(count("substring", n)?).collect::<String>(),
            None => s.collect(),
        }
        .into())
    }),
    f!(null "left", 2..=2, |_c, a| {
        Ok(text("left", &a[0])?.chars().take(count("left", &a[1])?).collect::<String>().into())
    }),
    f!(null "right", 2..=2, |_c, a| {
        let s = text("right", &a[0])?;
        let skip = s.chars().count().saturating_sub(count("right", &a[1])?);
        Ok(s.chars().skip(skip).collect::<String>().into())
    }),
    // ---- numbers ----
    f!(null "abs", 1..=1, |_c, a| match &a[0] {
        Value::Int(i) => i.checked_abs().map_or_else(|| query_err("Integer overflow"), |i| Ok(Value::Int(i))),
        Value::Float(f) => Ok(Value::Float(f.abs())),
        v => bad("abs", v),
    }),
    f!(null "sign", 1..=1, |_c, a| match &a[0] {
        Value::Int(i) => Ok(Value::Int(i.signum())),
        Value::Float(f) => Ok(Value::Int(i64::from(*f > 0.0) - i64::from(*f < 0.0))),
        v => bad("sign", v),
    }),
    f!(math "ceil", f64::ceil),
    f!(math "floor", f64::floor),
    f!(math "round", f64::round),
    f!(math "sqrt", f64::sqrt),
    f!(math "exp", f64::exp),
    f!(math "log", f64::ln),
    f!(math "log10", f64::log10),
    f!(math "sin", f64::sin),
    f!(math "cos", f64::cos),
    f!(math "tan", f64::tan),
    f!("pi", 0..=0, |_c, _a| Ok(Value::Float(std::f64::consts::PI))),
    f!("rand", 0..=0, |_c, _a| {
        use std::hash::{BuildHasher, RandomState};
        // RandomState is seeded per instance; 53 random bits make a uniform float in [0, 1).
        let bits = RandomState::new().hash_one(0u8) >> 11;
        Ok(Value::Float(bits as f64 / (1u64 << 53) as f64))
    }),
    f!("timestamp", 0..=0, |_c, _a| {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        Ok(Value::Int(now.as_millis() as i64))
    }),
];

fn float_to_int(f: f64) -> Value {
    if f.is_finite() && f.abs() < 9.2e18 { Value::Int(f as i64) } else { Value::Null }
}

/// Outer `None`: wrong type. Inner `None`: the entity was deleted.
#[allow(clippy::type_complexity)]
pub(crate) fn properties(c: &Ctx, v: &Value) -> Option<Option<BTreeMap<Arc<str>, Value>>> {
    let e = match v {
        Value::Map(m) => return Some(Some((**m).clone())),
        Value::Node(n) => Entity::Node(*n),
        Value::Rel(r) => Entity::Rel(*r),
        _ => return None,
    };
    let named = |p: &crate::store::Props| p.iter().map(|(k, v)| (c.store.name(*k).clone(), v.clone())).collect();
    Some(c.store.props(e).map(named))
}
