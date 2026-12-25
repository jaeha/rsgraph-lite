//! `rsgraph import-json`: loads a graph described as `{"nodes": [...], "relationships": [...]}`.

use crate::{Res, err, key_map};
use rsgraph::{NodeId, RelId, Transaction, Value, params, quote_name};
use serde_json::{Map, Value as Json};
use std::collections::{HashMap, HashSet};

/// Fails on fields it does not know, so a misspelt `label` is not silently ignored.
fn fields<'a>(v: &'a Json, at: &str, known: &[&str]) -> Res<&'a Map<String, Json>> {
    let m = v.as_object().ok_or_else(|| format!("{at} must be an object"))?;
    match m.keys().find(|k| !known.contains(&k.as_str())) {
        Some(k) => Err(format!("{at} has an unknown field '{k}' (expected {})", known.join(", "))),
        None => Ok(m),
    }
}

fn list<'a>(doc: &'a Map<String, Json>, key: &str) -> Res<&'a [Json]> {
    match doc.get(key) {
        None | Some(Json::Null) => Ok(&[]),
        Some(Json::Array(a)) => Ok(a),
        Some(_) => Err(format!("'{key}' must be an array")),
    }
}

fn name<'a>(m: &'a Map<String, Json>, key: &str, at: &str) -> Res<Option<&'a str>> {
    match m.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(s)) if !s.is_empty() => Ok(Some(s)),
        Some(_) => Err(format!("{at}.{key} must be a non-empty string")),
    }
}

/// A local id: a string or an integer.
fn local_id(m: &Map<String, Json>, key: &str, at: &str) -> Res<Option<String>> {
    match m.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(s)) => Ok(Some(s.clone())),
        Some(Json::Number(n)) if n.is_i64() || n.is_u64() => Ok(Some(n.to_string())),
        Some(_) => Err(format!("{at}.{key} must be a string or an integer")),
    }
}

fn has_map(v: &Value) -> bool {
    match v {
        Value::Map(_) => true,
        Value::List(l) => l.iter().any(has_map),
        _ => false,
    }
}

/// Null properties are left out, as empty CSV cells are.
fn props(m: &Map<String, Json>, at: &str) -> Res<Vec<(String, Value)>> {
    let obj = match m.get("properties") {
        None | Some(Json::Null) => return Ok(Vec::new()),
        Some(Json::Object(o)) => o,
        Some(_) => return Err(format!("{at}.properties must be an object")),
    };
    let mut out = Vec::new();
    for (k, v) in obj {
        let v = rsgraph_json::from_json(v.clone()).map_err(|e| format!("{at}.properties.{k}: {e}"))?;
        if has_map(&v) {
            return Err(format!("{at}.properties.{k}: objects cannot be stored; flatten them into separate properties"));
        }
        if !v.is_null() {
            out.push((k.clone(), v));
        }
    }
    Ok(out)
}

fn borrowed(p: &[(String, Value)]) -> Vec<(&str, Value)> {
    p.iter().map(|(k, v)| (k.as_str(), v.clone())).collect()
}

#[derive(Default)]
struct Loaded {
    nodes_created: usize,
    nodes_updated: usize,
    rels_created: usize,
    rels_updated: usize,
}

pub fn load(tx: &mut Transaction, doc: &Json) -> Res<String> {
    let doc = fields(doc, "the file", &["nodes", "relationships"])?;
    let mut done = Loaded::default();
    let mut ids: HashMap<String, NodeId> = HashMap::new();
    // Nodes made by this load: relationships touching them cannot exist in the database yet.
    let mut created: HashSet<NodeId> = HashSet::new();
    let mut keys: HashMap<(String, String), HashMap<Value, Option<NodeId>>> = HashMap::new();

    for (i, n) in list(doc, "nodes")?.iter().enumerate() {
        let at = format!("nodes[{i}]");
        let m = fields(n, &at, &["id", "labels", "key", "properties"])?;
        let labels: Vec<&str> = match m.get("labels") {
            None | Some(Json::Null) => Vec::new(),
            Some(Json::Array(a)) => a
                .iter()
                .map(|l| l.as_str().filter(|s| !s.is_empty()).ok_or_else(|| format!("{at}.labels must hold non-empty strings")))
                .collect::<Res<_>>()?,
            Some(_) => return Err(format!("{at}.labels must be an array of strings")),
        };
        let props = props(m, &at)?;

        // With a key, find the node it names, if there is one.
        let mut keyed = None;
        let mut existing = None;
        if let Some(key) = name(m, "key", &at)? {
            let label = *labels.first().ok_or_else(|| format!("{at}: a node with a key needs a label"))?;
            let v = props.iter().find(|p| p.0 == key).map(|p| p.1.clone());
            let v = v.ok_or_else(|| format!("{at}: the key property '{key}' has no value"))?;
            let slot = (label.to_owned(), key.to_owned());
            if !keys.contains_key(&slot) {
                keys.insert(slot.clone(), key_map(tx, label, key)?);
            }
            existing = match keys[&slot].get(&v) {
                Some(Some(id)) => Some(*id),
                Some(None) => return Err(format!("{at}: several {label} nodes already have {key} = {v}")),
                None => None,
            };
            keyed = Some((slot, v));
        }

        let id = match existing {
            Some(id) => {
                for (k, v) in &props {
                    tx.set_node_prop(id, k, v.clone()).map_err(err)?;
                }
                for l in &labels {
                    tx.add_label(id, l).map_err(err)?;
                }
                done.nodes_updated += 1;
                id
            }
            None => {
                let id = tx.create_node(&labels, &borrowed(&props)).map_err(|e| format!("{at}: {e}"))?;
                if let Some((slot, v)) = keyed {
                    keys.get_mut(&slot).expect("loaded above").insert(v, Some(id));
                }
                created.insert(id);
                done.nodes_created += 1;
                id
            }
        };
        if let Some(local) = local_id(m, "id", &at)? {
            match ids.get(&local) {
                // The same keyed node listed twice is fine; two different nodes are not.
                Some(other) if *other != id => return Err(format!("{at}: the id '{local}' is used twice")),
                _ => {
                    ids.insert(local, id);
                }
            }
        }
    }

    let mut made: HashMap<(NodeId, String, NodeId), RelId> = HashMap::new();
    for (i, r) in list(doc, "relationships")?.iter().enumerate() {
        let at = format!("relationships[{i}]");
        let m = fields(r, &at, &["type", "from", "to", "properties"])?;
        let ty = name(m, "type", &at)?.ok_or_else(|| format!("{at}.type is missing"))?;
        let end = |key: &str| -> Res<NodeId> {
            let local = local_id(m, key, &at)?.ok_or_else(|| format!("{at}.{key} is missing"))?;
            ids.get(&local).copied().ok_or_else(|| format!("{at}.{key}: no node has the id '{local}'"))
        };
        let (a, b) = (end("from")?, end("to")?);
        let props = props(m, &at)?;

        let slot = (a, ty.to_owned(), b);
        let mut found = made.get(&slot).copied();
        if found.is_none() && !created.contains(&a) && !created.contains(&b) {
            let q = format!("MATCH (a)-[r:{}]->(b) WHERE id(a) = $a AND id(b) = $b RETURN r LIMIT 1", quote_name(ty));
            let res = tx.execute_with(&q, params! { "a" => a.0 as i64, "b" => b.0 as i64 }).map_err(err)?;
            found = res.rows.first().and_then(|row| row[0].as_rel());
        }
        match found {
            Some(id) => {
                for (k, v) in &props {
                    tx.set_rel_prop(id, k, v.clone()).map_err(err)?;
                }
                done.rels_updated += 1;
            }
            None => {
                let id = tx.create_rel(a, ty, b, &borrowed(&props)).map_err(|e| format!("{at}: {e}"))?;
                made.insert(slot, id);
                done.rels_created += 1;
            }
        }
    }
    Ok(format!(
        "{} nodes created, {} updated; {} relationships created, {} updated",
        done.nodes_created, done.nodes_updated, done.rels_created, done.rels_updated
    ))
}
