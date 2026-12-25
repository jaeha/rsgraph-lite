use serde_json::{Value as Json, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn session(db: &str, messages: &[Json]) -> Vec<Json> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rsgraph-mcp"))
        .arg(db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for m in messages {
        writeln!(input, "{m}").unwrap();
    }
    drop(input);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn call(id: u32, name: &str, arguments: Json) -> Json {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": arguments } })
}

fn content(reply: &Json) -> Json {
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn failure(reply: &Json) -> &str {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    reply["result"]["content"][0]["text"].as_str().unwrap()
}

#[test]
fn query_and_schema() {
    let path = std::env::temp_dir().join(format!("rsgraph-mcp-{}.gd", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let db = path.to_str().unwrap();

    let replies = session(db, &[call(1, "schema", json!({}))]);
    assert!(failure(&replies[0]).contains("does not exist"));
    drop(rsgraph::Database::open(&path).unwrap());

    let replies = session(db, &[
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        call(3, "query", json!({ "cypher": "CREATE (:Person {name: $a})-[:KNOWS {since: 1840}]->(:Person {name: 'Grace', born: 1906})", "params": { "a": "Ada" } })),
        call(4, "query", json!({ "cypher": "MATCH (a)-[r:KNOWS]->(b) RETURN a.name, r, b.born" })),
        call(5, "query", json!({ "cypher": "MATCH (n RETURN n" })),
        call(6, "schema", json!({})),
        call(7, "query", json!({ "cypher": "UNWIND range(1, 1500) AS i RETURN i" })),
        json!({ "jsonrpc": "2.0", "id": 8, "method": "resources/list" }),
    ]);
    assert_eq!(replies.len(), 8);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 2);
    assert_eq!(content(&replies[2])["changes"], json!({ "nodes_created": 2, "relationships_created": 1, "labels_added": 2, "properties_set": 4 }));
    let got = content(&replies[3]);
    assert_eq!(got["rows"][0]["a.name"], "Ada");
    assert_eq!(got["rows"][0]["r"]["properties"]["since"], 1840);
    assert_eq!(got["rows"][0]["b.born"], 1906);
    assert!(failure(&replies[4]).starts_with("Syntax error at byte"));
    assert_eq!(content(&replies[5]), json!({
        "nodes": 2, "relationships": 1, "indexes": [],
        "labels": [{ "name": "Person", "count": 2, "properties": ["born", "name"] }],
        "relationship_types": [{ "name": "KNOWS", "count": 1, "properties": ["since"] }],
    }));
    let big = content(&replies[6]);
    assert_eq!((big["rows"].as_array().unwrap().len(), &big["total_rows"]), (1000, &json!(1500)));
    assert_eq!(replies[7]["error"]["code"], -32601);
    std::fs::remove_file(path).unwrap();
}
