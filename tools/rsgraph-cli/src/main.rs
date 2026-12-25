//! `rsgraph`: create, fill and query a database from the command line.

mod csv;
mod import_json;
mod output;

use rsgraph::{Database, NodeId, Transaction, Value, params, quote_name};
use std::collections::HashMap;
use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::Path;

const HELP: &str = r#"rsgraph: create, fill and query graph databases

  rsgraph create <db>
  rsgraph add-node <db> <Label[:Label...]> [key=value ...]
  rsgraph add-rel <db> <from> <TYPE> <to> [key=value ...]
  rsgraph import <db> --nodes <Label> <file.csv> [--key <column>]
  rsgraph import <db> --rels <TYPE> <file.csv> --from <Label.key> --to <Label.key>
  rsgraph import-json <db> <graph.json>
  rsgraph query <db> [<cypher>] [--json]
  rsgraph schema <db>

<from> and <to> name one existing node: Label:key=value, or #id.
Values are typed: 42, 3.5 and true are numbers and booleans, anything else is text.
Quote a value to keep it as text: zip='10001'.

In CSV files the first row names the properties; write name:string (or :int, :float,
:bool) to fix a column's type. With --key, rows update the node that has the same key
instead of adding another. A --rels file needs `from` and `to` columns holding key
values; its other columns become properties of the relationship.

import-json loads a whole graph described in JSON:
  {"nodes": [{"id": "c1", "labels": ["Customer"], "key": "email",
              "properties": {"email": "ada@example.com", "name": "Ada"}}],
   "relationships": [{"type": "BOUGHT", "from": "c1", "to": "p1",
                      "properties": {"qty": 2}}]}
A node's id is local to the file: relationships use it to name their ends. With key, a
node with the same first label and key value is updated instead of added, so the file
can be loaded again. A relationship of the same type between the same two nodes is
updated rather than repeated. Everything is saved together, or nothing is.

query without <cypher> reads statements separated by `;` from standard input. Piped
input runs as one transaction; in a terminal each statement is saved as it runs.
"#;

pub(crate) type Res<T> = Result<T, String>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(args) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

/// Removes `--name value` from the arguments.
fn option(args: &mut Vec<String>, name: &str) -> Res<Option<String>> {
    let Some(i) = args.iter().position(|a| a == name) else { return Ok(None) };
    if i + 1 >= args.len() {
        return Err(format!("{name} needs a value"));
    }
    args.remove(i);
    Ok(Some(args.remove(i)))
}

pub(crate) fn err(e: rsgraph::Error) -> String {
    e.to_string()
}

/// Only `create` makes new files, so a mistyped path is an error.
fn open(path: &str) -> Res<Database> {
    if !Path::new(path).exists() {
        return Err(format!("{path} does not exist (make it with: rsgraph create {path})"));
    }
    Database::open(path).map_err(err)
}

fn run(mut args: Vec<String>) -> Res<()> {
    let command = if args.is_empty() { "help".into() } else { args.remove(0) };
    match (command.as_str(), args.len()) {
        ("help" | "-h" | "--help", _) => print!("{HELP}"),
        ("version" | "-V" | "--version", 0) => {
            println!("rsgraph {} ({}) by {}", rsgraph::VERSION, rsgraph::RELEASE_DATE, rsgraph::AUTHOR);
        }
        ("create", 1) => {
            if Path::new(&args[0]).exists() {
                return Err(format!("{} already exists", args[0]));
            }
            Database::open(&args[0]).map_err(err)?;
            println!("Created {}", args[0]);
        }
        ("add-node", 2..) => add_node(&args[0], &args[1], &args[2..])?,
        ("add-rel", 4..) => add_rel(&args[0], &args[1], &args[2], &args[3], &args[4..])?,
        ("import", _) => import(args)?,
        ("import-json", 2) => {
            let text = std::fs::read_to_string(&args[1]).map_err(|e| format!("{}: {e}", args[1]))?;
            let doc = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", args[1]))?;
            let db = open(&args[0])?;
            let mut tx = db.begin().map_err(err)?;
            let report = import_json::load(&mut tx, &doc).map_err(|e| format!("{}: {e}; nothing was saved", args[1]))?;
            tx.commit().map_err(err)?;
            println!("{report}");
        }
        ("query", _) => query(args)?,
        ("schema", 1) => schema(&args[0])?,
        _ => return Err(format!("wrong arguments for '{command}'; see rsgraph help")),
    }
    Ok(())
}

fn value(s: &str) -> Value {
    let quoted = s.len() >= 2 && ['\'', '"'].iter().any(|&q| s.starts_with(q) && s.ends_with(q));
    if quoted { s[1..s.len() - 1].into() } else { csv::infer(s) }
}

fn pairs(args: &[String]) -> Res<Vec<(&str, Value)>> {
    args.iter()
        .map(|a| match a.split_once('=') {
            Some((k, v)) if !k.is_empty() => Ok((k, value(v))),
            _ => Err(format!("expected key=value, not '{a}'")),
        })
        .collect()
}

fn add_node(path: &str, labels: &str, props: &[String]) -> Res<()> {
    let db = open(path)?;
    let labels: Vec<&str> = labels.split(':').filter(|l| !l.is_empty()).collect();
    let mut tx = db.begin().map_err(err)?;
    let id = tx.create_node(&labels, &pairs(props)?).map_err(err)?;
    tx.commit().map_err(err)?;
    println!("Created node #{}", id.0);
    Ok(())
}

fn find_node(tx: &mut Transaction, spec: &str) -> Res<NodeId> {
    if let Some(id) = spec.strip_prefix('#') {
        let id = NodeId(id.parse().map_err(|_| format!("'{spec}' is not a node id"))?);
        return tx.node(id).map(|_| id).ok_or_else(|| format!("there is no node {spec}"));
    }
    let bad = || format!("'{spec}' should look like Label:key=value or #id");
    let (label, rest) = spec.split_once(':').ok_or_else(bad)?;
    let (key, v) = rest.split_once('=').ok_or_else(bad)?;
    let q = format!("MATCH (n:{} {{{}: $v}}) RETURN n LIMIT 2", quote_name(label), quote_name(key));
    let r = tx.execute_with(&q, params! { "v" => value(v) }).map_err(err)?;
    match r.rows.as_slice() {
        [row] => row[0].as_node().ok_or_else(bad),
        [] => Err(format!("no node matches {spec}")),
        _ => Err(format!("more than one node matches {spec}; use #id")),
    }
}

fn add_rel(path: &str, from: &str, rel_type: &str, to: &str, props: &[String]) -> Res<()> {
    let db = open(path)?;
    let mut tx = db.begin().map_err(err)?;
    let (a, b) = (find_node(&mut tx, from)?, find_node(&mut tx, to)?);
    let id = tx.create_rel(a, rel_type, b, &pairs(props)?).map_err(err)?;
    tx.commit().map_err(err)?;
    println!("Created relationship #{}", id.0);
    Ok(())
}

/// The nodes of a label by the value of `key`. `None` marks a value that several nodes share.
pub(crate) fn key_map(tx: &mut Transaction, label: &str, key: &str) -> Res<HashMap<Value, Option<NodeId>>> {
    let q = format!("MATCH (n:{}) RETURN n.{}, id(n)", quote_name(label), quote_name(key));
    let mut map = HashMap::new();
    for row in tx.execute(&q).map_err(err)?.rows {
        if !row[0].is_null()
            && let Some(id) = row[1].as_i64()
        {
            map.entry(row[0].clone()).and_modify(|n| *n = None).or_insert(Some(NodeId(id as u64)));
        }
    }
    Ok(map)
}

struct Csv {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

fn read_csv(path: &str) -> Res<Csv> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut rows = csv::parse(&text).map_err(|e| format!("{path}: {e}"))?;
    if rows.is_empty() {
        return Err(format!("{path} is empty"));
    }
    let header = rows.remove(0);
    if let Some(i) = rows.iter().position(|r| r.len() != header.len()) {
        return Err(format!("{path}: record {} has {} fields, the header has {}", i + 2, rows[i].len(), header.len()));
    }
    Ok(Csv { header, rows })
}

fn import(mut args: Vec<String>) -> Res<()> {
    let nodes = option(&mut args, "--nodes")?;
    let rels = option(&mut args, "--rels")?;
    let key = option(&mut args, "--key")?;
    let from = option(&mut args, "--from")?;
    let to = option(&mut args, "--to")?;
    let [path, file] = args.as_slice() else { return Err("import needs <db> and <file.csv>; see rsgraph help".into()) };
    let db = open(path)?;
    let csv = read_csv(file)?;
    // One transaction: a bad row leaves the database as it was.
    let mut tx = db.begin().map_err(err)?;
    let report = match (nodes, rels, from, to) {
        (Some(label), None, None, None) => import_nodes(&mut tx, &csv, &label, key.as_deref())?,
        (None, Some(ty), Some(from), Some(to)) if key.is_none() => import_rels(&mut tx, &csv, &ty, &from, &to)?,
        _ => return Err("use either --nodes <Label> [--key <column>], or --rels <TYPE> --from <Label.key> --to <Label.key>".into()),
    };
    tx.commit().map_err(err)?;
    println!("{report}");
    Ok(())
}

fn cells<'a>(columns: &[(&'a str, csv::Kind)], row: &[String], record: usize) -> Res<Vec<(&'a str, Value)>> {
    columns
        .iter()
        .zip(row)
        .map(|((name, kind), s)| Ok((*name, csv::cell(s, *kind).map_err(|e| format!("record {record}, {name}: {e}"))?)))
        .collect()
}

fn import_nodes(tx: &mut Transaction, csv: &Csv, label: &str, key: Option<&str>) -> Res<String> {
    let columns: Vec<_> = csv.header.iter().map(|h| csv::column(h)).collect();
    let mut known = match key {
        Some(key) if columns.iter().any(|c| c.0 == key) => key_map(tx, label, key)?,
        Some(key) => return Err(format!("the file has no '{key}' column")),
        None => HashMap::new(),
    };
    let (mut created, mut updated) = (0, 0);
    for (i, row) in csv.rows.iter().enumerate() {
        let mut props = cells(&columns, row, i + 2)?;
        let id_value = match key {
            Some(key) => match props.iter().find(|p| p.0 == key) {
                Some((_, v)) if !v.is_null() => Some(v.clone()),
                _ => return Err(format!("record {}: the key '{key}' is empty", i + 2)),
            },
            None => None,
        };
        match id_value.as_ref().and_then(|v| known.get(v)) {
            Some(Some(id)) => {
                // An empty cell leaves the existing value alone.
                for (k, v) in props.into_iter().filter(|p| !p.1.is_null()) {
                    tx.set_node_prop(*id, k, v).map_err(err)?;
                }
                updated += 1;
            }
            Some(None) => return Err(format!("record {}: several {label} nodes already share this key", i + 2)),
            None => {
                props.retain(|p| !p.1.is_null());
                let id = tx.create_node(&[label], &props).map_err(|e| format!("record {}: {e}", i + 2))?;
                if let Some(v) = id_value {
                    known.insert(v, Some(id));
                }
                created += 1;
            }
        }
    }
    Ok(format!("{label}: {created} nodes created, {updated} updated"))
}

fn import_rels(tx: &mut Transaction, csv: &Csv, ty: &str, from: &str, to: &str) -> Res<String> {
    let columns: Vec<_> = csv.header.iter().map(|h| csv::column(h)).collect();
    let end = |tx: &mut Transaction, spec: &str, column: &str| {
        let (label, key) = spec.split_once('.').ok_or_else(|| format!("'{spec}' should look like Label.key"))?;
        let at = columns.iter().position(|c| c.0 == column).ok_or_else(|| format!("the file has no '{column}' column"))?;
        Ok::<_, String>((at, key_map(tx, label, key)?))
    };
    let (from_at, from_map) = end(tx, from, "from")?;
    let (to_at, to_map) = end(tx, to, "to")?;
    let find = |map: &HashMap<Value, Option<NodeId>>, s: &str, spec: &str, record: usize| {
        // The key may have been stored as text even though it looks like a number.
        match map.get(&csv::infer(s)).or_else(|| map.get(&Value::from(s))) {
            Some(Some(id)) => Ok(*id),
            Some(None) => Err(format!("record {record}: several nodes have {spec} = '{s}'")),
            None => Err(format!("record {record}: no node has {spec} = '{s}'")),
        }
    };
    for (i, row) in csv.rows.iter().enumerate() {
        let a = find(&from_map, &row[from_at], from, i + 2)?;
        let b = find(&to_map, &row[to_at], to, i + 2)?;
        let mut props = cells(&columns, row, i + 2)?;
        props.retain(|p| p.0 != "from" && p.0 != "to" && !p.1.is_null());
        tx.create_rel(a, ty, b, &props).map_err(err)?;
    }
    Ok(format!("{ty}: {} relationships created", csv.rows.len()))
}

/// Splits off complete statements ending in `;`, skipping over strings, names and comments.
/// Returns them with whatever is left over.
fn split(script: &str) -> (Vec<&str>, &str) {
    let b = script.as_bytes();
    let (mut out, mut start, mut i) = (Vec::new(), 0, 0);
    let skip_to = |from: usize, end: &str| script[from..].find(end).map_or(b.len(), |p| from + p + end.len());
    while i < b.len() {
        match b[i] {
            q @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    i += if b[i] == b'\\' && q != b'`' { 2 } else { 1 };
                }
                i += 1;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => i = skip_to(i, "\n"),
            b'/' if b.get(i + 1) == Some(&b'*') => i = skip_to(i + 2, "*/"),
            b';' => {
                out.push(&script[start..i]);
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    out.retain(|s| !is_blank(s));
    (out, &script[start..])
}

/// Only whitespace and comments.
fn is_blank(mut s: &str) -> bool {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("//") {
            s = rest.split_once('\n').map_or("", |x| x.1);
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map_or("", |x| x.1);
        } else {
            return s.is_empty();
        }
    }
}

fn query(mut args: Vec<String>) -> Res<()> {
    let json = args.iter().any(|a| a == "--json");
    args.retain(|a| a != "--json");
    let show = |r: &rsgraph::QueryResult| {
        let s = if json { output::json_rows(r) } else { output::table(r) };
        // A closed pipe (`| head`) is not an error.
        let _ = std::io::stdout().write_all(s.as_bytes());
    };
    match args.as_slice() {
        [path, cypher] => show(&open(path)?.execute(cypher).map_err(err)?),
        [path] => {
            let db = open(path)?;
            if std::io::stdin().is_terminal() {
                shell(&db, show)?;
            } else {
                let mut script = String::new();
                std::io::stdin().read_to_string(&mut script).map_err(|e| e.to_string())?;
                let (mut statements, rest) = split(&script);
                if !is_blank(rest) {
                    statements.push(rest);
                }
                let mut tx = db.begin().map_err(err)?;
                let mut results = Vec::new();
                for (i, s) in statements.iter().enumerate() {
                    results.push(tx.execute(s).map_err(|e| format!("statement {}: {e}; nothing was saved", i + 1))?);
                }
                tx.commit().map_err(err)?;
                results.iter().for_each(show);
            }
        }
        _ => return Err("query needs <db> and at most one statement".into()),
    }
    Ok(())
}

fn shell(db: &Database, show: impl Fn(&rsgraph::QueryResult)) -> Res<()> {
    eprintln!("End statements with ;  Type :quit or press Ctrl-D to leave.");
    let mut pending = String::new();
    let mut lines = std::io::stdin().lock().lines();
    loop {
        eprint!("{}", if pending.is_empty() { "rsgraph> " } else { "    ...> " });
        let Some(line) = lines.next() else { return Ok(()) };
        let line = line.map_err(|e| e.to_string())?;
        if pending.is_empty() && matches!(line.trim(), ":quit" | ":exit") {
            return Ok(());
        }
        pending += &line;
        pending.push('\n');
        let (statements, rest) = split(&pending);
        for s in statements {
            match db.execute(s) {
                Ok(r) => show(&r),
                Err(e) => eprintln!("error: {e}"),
            }
        }
        pending = if is_blank(rest) { String::new() } else { rest.to_owned() };
    }
}

fn schema(path: &str) -> Res<()> {
    let s = open(path)?.schema().map_err(err)?;
    println!("{} nodes, {} relationships, {} bytes", s.node_count, s.relationship_count, s.file_size);
    for (title, list) in [("Labels", &s.labels), ("Relationship types", &s.relationship_types)] {
        if !list.is_empty() {
            println!("\n{title}:");
            list.iter().for_each(|(name, n)| println!("  {name} ({n})"));
        }
    }
    if !s.indexes.is_empty() {
        println!("\nIndexes:");
        for i in &s.indexes {
            println!("  {} on {}.{}{}", i.name, i.label, i.key, if i.unique { " (unique)" } else { "" });
        }
    }
    Ok(())
}
