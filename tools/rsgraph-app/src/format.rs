//! Turning query results into text for the table and text views.

use crate::graph::{caption, plain};
use rsgraph::{QueryResult, Value};

/// Short text for a table cell, and the label to colour it by if it is a node.
pub fn cell(v: &Value, r: &QueryResult) -> (String, Option<String>) {
    match v {
        Value::Node(_) => match r.node(v) {
            Some(n) => {
                let labels: String = n.labels.iter().map(|l| format!(":{l}")).collect();
                (format!("({labels} {})", caption(n)), n.labels.first().map(|l| l.to_string()))
            }
            None => ("(deleted node)".into(), None),
        },
        Value::Rel(_) => match r.rel(v) {
            Some(x) => (format!("[:{}]", x.rel_type), None),
            None => ("[deleted relationship]".into(), None),
        },
        Value::Path(p) => (format!("path of length {}", p.rels.len()), None),
        Value::List(l) => {
            let items: Vec<String> = l.iter().map(|v| cell(v, r).0).collect();
            (format!("[{}]", items.join(", ")), None)
        }
        v => (plain(v), None),
    }
}

/// Full text of a value, with node and relationship contents.
pub fn detailed(v: &Value, r: &QueryResult) -> String {
    match v {
        Value::Node(_) => match r.node(v) {
            Some(n) => {
                let labels: String = n.labels.iter().map(|l| format!(":{}", rsgraph::quote_name(l))).collect();
                format!("({labels} {})", props(&n.props))
            }
            None => "(deleted)".into(),
        },
        Value::Rel(_) => match r.rel(v) {
            Some(x) => format!("[:{} {}]", rsgraph::quote_name(&x.rel_type), props(&x.props)),
            None => "[deleted]".into(),
        },
        Value::List(l) => format!("[{}]", l.iter().map(|v| detailed(v, r)).collect::<Vec<_>>().join(", ")),
        v => v.to_string(),
    }
}

fn props(p: &std::collections::BTreeMap<std::sync::Arc<str>, Value>) -> String {
    let items: Vec<String> = p.iter().map(|(k, v)| format!("{}: {v}", rsgraph::quote_name(k))).collect();
    format!("{{{}}}", items.join(", "))
}

/// The result as a plain-text table, like the Neo4j shell prints it.
pub fn ascii_table(r: &QueryResult, max_rows: usize) -> String {
    if r.columns.is_empty() {
        return String::new();
    }
    let rows: Vec<Vec<String>> =
        r.rows.iter().take(max_rows).map(|row| row.iter().map(|v| detailed(v, r)).collect()).collect();
    let width = |i: usize| {
        let longest = rows.iter().map(|row| row[i].chars().count()).max().unwrap_or(0);
        longest.max(r.columns[i].chars().count()).min(80)
    };
    let widths: Vec<usize> = (0..r.columns.len()).map(width).collect();
    let line = |left: &str, mid: &str, right: &str| {
        let parts: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
        format!("{left}{}{right}\n", parts.join(mid))
    };
    let row = |cells: &[String]| {
        let parts: Vec<String> = cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| {
                let c: String = if c.chars().count() > *w {
                    c.chars().take(w - 1).chain(['…']).collect()
                } else {
                    c.clone()
                };
                format!(" {c}{} ", " ".repeat(w - c.chars().count()))
            })
            .collect();
        format!("│{}│\n", parts.join("│"))
    };
    let mut out = line("╭", "┬", "╮");
    out += &row(&r.columns);
    out += &line("├", "┼", "┤");
    for cells in &rows {
        out += &row(cells);
    }
    out += &line("╰", "┴", "╯");
    if r.rows.len() > max_rows {
        out += &format!("… {} more rows\n", r.rows.len() - max_rows);
    }
    out
}

/// "Created 2 nodes, set 3 properties", or `None` if nothing changed.
pub fn changes(r: &QueryResult) -> Option<String> {
    let c = &r.counters;
    let parts: Vec<String> = [
        (c.nodes_created, "Created", "node"),
        (c.nodes_deleted, "Deleted", "node"),
        (c.relationships_created, "Created", "relationship"),
        (c.relationships_deleted, "Deleted", "relationship"),
        (c.properties_set, "Set", "property"),
        (c.labels_added, "Added", "label"),
        (c.labels_removed, "Removed", "label"),
        (c.indexes_added, "Added", "index"),
        (c.indexes_removed, "Removed", "index"),
    ]
    .into_iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(n, verb, noun)| format!("{verb} {}", count(n, noun)))
    .collect();
    if parts.is_empty() {
        return None;
    }
    let mut s = parts.join(", ");
    // Only the first verb keeps its capital letter.
    if let Some(i) = s.find(", ") {
        let (head, tail) = s.split_at(i);
        s = format!("{head}{}", tail.to_lowercase());
    }
    Some(s)
}

pub fn count(n: usize, noun: &str) -> String {
    let plural = match noun {
        "property" => "properties".into(),
        "index" => "indexes".into(),
        n => format!("{n}s"),
    };
    format!("{n} {}", if n == 1 { noun.to_string() } else { plural })
}

pub fn duration(d: std::time::Duration) -> String {
    let ms = d.as_secs_f64() * 1000.0;
    if ms < 1.0 {
        format!("{:.0} µs", ms * 1000.0)
    } else if ms < 1000.0 {
        format!("{ms:.1} ms")
    } else {
        format!("{:.2} s", ms / 1000.0)
    }
}

pub fn bytes(n: u64) -> String {
    match n {
        0..1_000 => format!("{n} bytes"),
        1_000..1_000_000 => format!("{:.0} KB", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{:.2} GB", n as f64 / 1e9),
    }
}

/// Turns what a person typed into a property value: a Cypher literal if it is one, else text.
pub fn parse_value(text: &str) -> Value {
    let t = text.trim();
    let literal = t.starts_with(['\'', '"', '[', '-', '.'])
        || t.starts_with(|c: char| c.is_ascii_digit())
        || ["true", "false", "null"].contains(&t.to_ascii_lowercase().as_str());
    if literal {
        let db = rsgraph::Database::open_in_memory();
        if let Ok(r) = db.execute(&format!("RETURN {t}"))
            && let Some(v) = r.rows.first().and_then(|row| row.first())
        {
            return v.clone();
        }
    }
    Value::from(text)
}
