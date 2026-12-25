//! Converting rsgraph values and query results to and from JSON, so the C library, the
//! `rsgraph` command and the MCP server all agree.
//!
//! Nodes become `{"id", "labels", "properties"}`, relationships
//! `{"id", "type", "start", "end", "properties"}` and paths `{"nodes", "relationships"}`.

use rsgraph::{Counters, NodeId, Params, QueryResult, RelId, Value};
use serde_json::{Map, Value as Json, json};
use std::collections::BTreeMap;
use std::sync::Arc;

pub type Res<T> = Result<T, String>;

/// JSON to a value. Objects become maps; integers must fit in 64 bits.
pub fn from_json(j: Json) -> Res<Value> {
    Ok(match j {
        Json::Null => Value::Null,
        Json::Bool(b) => b.into(),
        Json::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.into(),
            (None, Some(f)) if !n.is_u64() => f.into(),
            _ => return Err(format!("{n} does not fit in a 64-bit signed integer")),
        },
        Json::String(s) => s.into(),
        Json::Array(a) => Value::list(a.into_iter().map(from_json).collect::<Res<_>>()?),
        Json::Object(m) => Value::Map(Arc::new(
            m.into_iter().map(|(k, v)| Ok((k.into(), from_json(v)?))).collect::<Res<_>>()?,
        )),
    })
}

/// A JSON object to query parameters.
pub fn params(j: Json) -> Res<Params> {
    match j {
        Json::Object(m) => m.into_iter().map(|(k, v)| Ok((k, from_json(v)?))).collect(),
        _ => Err("parameters must be a JSON object".into()),
    }
}

fn object(m: &BTreeMap<Arc<str>, Value>, r: &QueryResult) -> Json {
    Json::Object(m.iter().map(|(k, v)| (k.to_string(), value(v, r))).collect::<Map<_, _>>())
}

fn node(id: NodeId, r: &QueryResult) -> Json {
    match r.nodes.get(&id) {
        Some(n) => json!({
            "id": id.0,
            "labels": n.labels.iter().map(|l| &**l).collect::<Vec<_>>(),
            "properties": object(&n.props, r),
        }),
        None => json!({ "id": id.0, "deleted": true }),
    }
}

fn rel(id: RelId, r: &QueryResult) -> Json {
    match r.rels.get(&id) {
        Some(x) => json!({
            "id": id.0,
            "type": &*x.rel_type,
            "start": x.from.0,
            "end": x.to.0,
            "properties": object(&x.props, r),
        }),
        None => json!({ "id": id.0, "deleted": true }),
    }
}

/// A value from a query result. Nodes and relationships are filled in from `r`.
pub fn value(v: &Value, r: &QueryResult) -> Json {
    match v {
        Value::Null => Json::Null,
        Value::Bool(b) => json!(b),
        Value::Int(i) => json!(i),
        // JSON has no NaN or infinity; those become null.
        Value::Float(f) => json!(f),
        Value::String(s) => json!(&**s),
        Value::List(l) => l.iter().map(|v| value(v, r)).collect(),
        Value::Map(m) => object(m, r),
        Value::Node(n) => node(*n, r),
        Value::Rel(x) => rel(*x, r),
        Value::Path(p) => json!({
            "nodes": p.nodes.iter().map(|n| node(*n, r)).collect::<Vec<_>>(),
            "relationships": p.rels.iter().map(|x| rel(*x, r)).collect::<Vec<_>>(),
        }),
    }
}

/// Every counter, by name.
pub fn counters(c: &Counters) -> Map<String, Json> {
    [
        ("nodes_created", c.nodes_created),
        ("nodes_deleted", c.nodes_deleted),
        ("relationships_created", c.relationships_created),
        ("relationships_deleted", c.relationships_deleted),
        ("properties_set", c.properties_set),
        ("labels_added", c.labels_added),
        ("labels_removed", c.labels_removed),
        ("indexes_added", c.indexes_added),
        ("indexes_removed", c.indexes_removed),
    ]
    .into_iter()
    .map(|(k, n)| (k.to_owned(), json!(n)))
    .collect()
}

/// Each row as an object keyed by column name.
pub fn rows(r: &QueryResult) -> Vec<Json> {
    r.rows
        .iter()
        .map(|row| Json::Object(r.columns.iter().cloned().zip(row.iter().map(|v| value(v, r))).collect()))
        .collect()
}

/// `{"columns", "rows" (arrays), "counters"}`: the C library's result format.
pub fn result(r: &QueryResult) -> Json {
    json!({
        "columns": r.columns,
        "rows": r.rows.iter().map(|row| row.iter().map(|v| value(v, r)).collect::<Vec<_>>()).collect::<Vec<_>>(),
        "counters": counters(&r.counters),
    })
}
