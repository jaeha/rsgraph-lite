//! Printing query results as a table or as JSON.

use rsgraph::{NodeId, QueryResult, RelId, Value, quote_name};

fn props<'a>(items: impl IntoIterator<Item = (&'a std::sync::Arc<str>, &'a Value)>) -> String {
    let v: Vec<_> = items.into_iter().map(|(k, v)| format!("{}: {v}", quote_name(k))).collect();
    if v.is_empty() { String::new() } else { format!("{{{}}}", v.join(", ")) }
}

fn node_text(id: NodeId, r: &QueryResult) -> String {
    let Some(n) = r.nodes.get(&id) else { return format!("(#{})", id.0) };
    let labels: String = n.labels.iter().map(|l| format!(":{}", quote_name(l))).collect();
    let p = props(&n.props);
    let space = if labels.is_empty() || p.is_empty() { "" } else { " " };
    format!("({labels}{space}{p})")
}

fn rel_text(id: RelId, r: &QueryResult) -> String {
    let Some(x) = r.rels.get(&id) else { return format!("[#{}]", id.0) };
    let p = props(&x.props);
    let space = if p.is_empty() { "" } else { " " };
    format!("[:{}{space}{p}]", quote_name(&x.rel_type))
}

fn text(v: &Value, r: &QueryResult) -> String {
    match v {
        Value::String(s) => s.replace('\n', "\\n").replace('\r', "\\r").replace('\t', "\\t"),
        Value::Node(n) => node_text(*n, r),
        Value::Rel(x) => rel_text(*x, r),
        Value::List(l) => format!("[{}]", l.iter().map(|v| text(v, r)).collect::<Vec<_>>().join(", ")),
        Value::Path(p) => {
            let mut s = node_text(p.nodes[0], r);
            for (i, x) in p.rels.iter().enumerate() {
                let forward = r.rels.get(x).is_none_or(|rel| rel.from == p.nodes[i]);
                let (left, right) = if forward { ("-", "->") } else { ("<-", "-") };
                s += &format!("{left}{}{right}{}", rel_text(*x, r), node_text(p.nodes[i + 1], r));
            }
            s
        }
        v => v.to_string(),
    }
}

pub fn table(r: &QueryResult) -> String {
    let mut out = String::new();
    if !r.columns.is_empty() {
        let rows: Vec<Vec<String>> = r.rows.iter().map(|row| row.iter().map(|v| text(v, r)).collect()).collect();
        let width: Vec<usize> = (0..r.columns.len())
            .map(|i| rows.iter().map(|row| row[i].chars().count()).chain([r.columns[i].chars().count()]).max().unwrap_or(0))
            .collect();
        let mut line = |cells: &[String]| {
            let padded: Vec<_> = cells.iter().zip(&width).map(|(c, w)| format!("{c:<w$}")).collect();
            out += padded.join(" | ").trim_end();
            out.push('\n');
        };
        line(&r.columns);
        line(&width.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>());
        rows.iter().for_each(|row| line(row));
        out += &format!("({} row{})\n", rows.len(), if rows.len() == 1 { "" } else { "s" });
    }
    let c = &r.counters;
    let changes: Vec<String> = [
        (c.nodes_created, "nodes created"),
        (c.nodes_deleted, "nodes deleted"),
        (c.relationships_created, "relationships created"),
        (c.relationships_deleted, "relationships deleted"),
        (c.properties_set, "properties set"),
        (c.labels_added, "labels added"),
        (c.labels_removed, "labels removed"),
        (c.indexes_added, "indexes added"),
        (c.indexes_removed, "indexes removed"),
    ]
    .iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{what}: {n}"))
    .collect();
    if !changes.is_empty() {
        out += &changes.join(", ");
        out.push('\n');
    }
    out
}

/// One JSON object per row, keyed by column name.
pub fn json_rows(r: &QueryResult) -> String {
    format!("{}\n", serde_json::Value::Array(rsgraph_json::rows(r)))
}
