//! Model Context Protocol over standard input and output: one JSON-RPC message per line.

use rsgraph::{Database, Error, Params};
use serde_json::{Value as Json, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Most rows one answer holds, so a large result cannot flood the model's context.
const MAX_ROWS: usize = 1000;

const INSTRUCTIONS: &str = "A rsgraph property-graph database queried with Cypher (Neo4j's \
dialect). Call schema first to learn the labels, relationship types and property names. \
Pass values as $parameters rather than pasting them into the query. Not supported: UNION, \
CALL, FOREACH, LOAD CSV, temporal types and map-valued properties.";

type Res<T> = Result<T, String>;

pub fn tools() -> Json {
    json!([
        {
            "name": "query",
            "description": "Run one Cypher statement. Reads and writes are both allowed; a statement \
                that fails changes nothing. Returns one object per row, keyed by column, and the \
                changes made. At most 1000 rows are returned: use LIMIT or aggregate for more.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cypher": { "type": "string", "description": "One Cypher statement" },
                    "params": { "type": "object", "description": "Values for $name parameters" },
                },
                "required": ["cypher"],
            },
        },
        {
            "name": "schema",
            "description": "Counts of nodes and relationships; each label and relationship type with \
                its count and property names; and the indexes.",
            "inputSchema": { "type": "object", "properties": {} },
        },
    ])
}

pub struct Server {
    path: PathBuf,
}

/// Syntax errors say where they are, so the model can fix the query.
fn describe(e: Error) -> String {
    match e {
        Error::Syntax { message, offset } => format!("Syntax error at byte {offset}: {message}"),
        e => e.to_string(),
    }
}

impl Server {
    pub fn new(path: PathBuf) -> Server {
        Server { path }
    }

    /// Opened per call, waiting briefly if another program has it open.
    fn open(&self) -> Res<Database> {
        if !self.path.exists() {
            let p = self.path.display();
            return Err(format!("{p} does not exist; create it with: rsgraph create {p}"));
        }
        let start = Instant::now();
        loop {
            match Database::open(&self.path) {
                Err(Error::Locked) if start.elapsed() < Duration::from_secs(5) => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                r => return r.map_err(describe),
            }
        }
    }

    fn query(&self, args: &Json) -> Res<Json> {
        let cypher = args["cypher"].as_str().ok_or("'cypher' must be a string")?;
        let params = match &args["params"] {
            Json::Null => Params::new(),
            p @ Json::Object(_) => rsgraph_json::params(p.clone())?,
            _ => return Err("'params' must be an object".into()),
        };
        let r = self.open()?.execute_with(cypher, params).map_err(describe)?;
        let mut rows = rsgraph_json::rows(&r);
        let total = rows.len();
        rows.truncate(MAX_ROWS);
        let mut out = json!({ "columns": r.columns, "rows": rows });
        if total > MAX_ROWS {
            out["truncated"] = json!(true);
            out["total_rows"] = json!(total);
        }
        let changes: serde_json::Map<_, _> =
            rsgraph_json::counters(&r.counters).into_iter().filter(|(_, n)| n != &json!(0)).collect();
        if !changes.is_empty() {
            out["changes"] = Json::Object(changes);
        }
        Ok(out)
    }

    fn schema(&self) -> Res<Json> {
        let db = self.open()?;
        let s = db.schema().map_err(describe)?;
        let keys = |pattern: String| -> Res<Vec<Json>> {
            let q = format!("MATCH {pattern} UNWIND keys(x) AS k RETURN DISTINCT k ORDER BY k");
            Ok(db.execute(&q).map_err(describe)?.rows.into_iter().map(|row| json!(row[0].as_str())).collect())
        };
        let named = |list: &[(String, usize)], pattern: fn(&str) -> String| -> Res<Vec<Json>> {
            list.iter()
                .map(|(name, count)| Ok(json!({ "name": name, "count": count, "properties": keys(pattern(&rsgraph::quote_name(name)))? })))
                .collect()
        };
        Ok(json!({
            "nodes": s.node_count,
            "relationships": s.relationship_count,
            "labels": named(&s.labels, |l| format!("(x:{l})"))?,
            "relationship_types": named(&s.relationship_types, |t| format!("()-[x:{t}]->()"))?,
            "indexes": s.indexes.iter().map(|i| json!({
                "name": i.name, "label": i.label, "property": i.key, "unique": i.unique,
            })).collect::<Vec<_>>(),
        }))
    }

    fn call(&self, tool: &str, args: &Json) -> Res<Json> {
        match tool {
            "query" => self.query(args),
            "schema" => self.schema(),
            _ => Err(format!("unknown tool '{tool}'")),
        }
    }

    /// The reply to one message, or `None` if it needs none.
    fn reply(&self, line: &str) -> Option<Json> {
        let error = |id: &Json, code: i32, message: String| {
            Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }))
        };
        let msg: Json = match serde_json::from_str(line) {
            Ok(m) => m,
            Err(e) => return error(&Json::Null, -32700, e.to_string()),
        };
        // Notifications have no id and responses have no method; neither is answered.
        let (id, method) = (msg.get("id")?, msg["method"].as_str()?);
        let params = &msg["params"];
        let result = match method {
            "initialize" => {
                let asked = params["protocolVersion"].as_str().unwrap_or_default();
                json!({
                    "protocolVersion": if VERSIONS.contains(&asked) { asked } else { VERSIONS[0] },
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "rsgraph-mcp", "version": rsgraph::VERSION },
                    "instructions": INSTRUCTIONS,
                })
            }
            "ping" => json!({}),
            "tools/list" => json!({ "tools": tools() }),
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                // Tool failures are results, so the model can read them and try again.
                let (text, failed) = match self.call(name, &params["arguments"]) {
                    Ok(v) => (v.to_string(), false),
                    Err(e) => (e, true),
                };
                json!({ "content": [{ "type": "text", "text": text }], "isError": failed })
            }
            _ => return error(id, -32601, format!("unknown method '{method}'")),
        };
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    pub fn serve(&self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(r) = self.reply(&line) {
                writeln!(output, "{r}")?;
                output.flush()?;
            }
        }
        Ok(())
    }
}
