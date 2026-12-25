//! cargo run --example quickstart
//!
//! Using rsgraph as a library: open a file, write with Cypher or the direct API, read results.

use rsgraph::{Database, Value, params};

fn main() -> rsgraph::Result<()> {
    let path = std::env::temp_dir().join("quickstart.gd");
    let _ = std::fs::remove_file(&path);
    let db = Database::open(&path)?;

    // Schema: a unique constraint is also an index.
    db.execute("CREATE CONSTRAINT FOR (p:Person) REQUIRE p.name IS UNIQUE")?;

    // Write with Cypher. Each `execute` is its own transaction.
    db.execute(
        "CREATE (ada:Person {name: 'Ada', born: 1815}),
                (charles:Person {name: 'Charles', born: 1791}),
                (ada)-[:WORKED_WITH {on: 'Analytical Engine'}]->(charles)",
    )?;

    // Or group several statements, and direct API calls, into one transaction.
    let mut tx = db.begin()?;
    let grace = tx.create_node(&["Person"], &[("name", "Grace".into()), ("born", 1906.into())])?;
    tx.execute_with(
        "MATCH (a:Person {name: $name}), (g) WHERE id(g) = $g CREATE (g)-[:ADMIRES]->(a)",
        params! { "name" => "Ada", "g" => grace.0 as i64 },
    )?;
    tx.commit()?;

    // Read. Values are typed; nodes come back with their contents attached.
    let r = db.execute(
        "MATCH (p:Person)-[r]-(other) RETURN p, type(r) AS how, other.name AS name ORDER BY p.born",
    )?;
    for row in 0..r.rows.len() {
        let person = r.node(r.get(row, "p").unwrap()).unwrap();
        let how = r.get(row, "how").and_then(Value::as_str).unwrap();
        let name = r.get(row, "name").and_then(Value::as_str).unwrap();
        println!("{} {how} {name}", person.props["name"].as_str().unwrap());
    }

    let s = db.schema()?;
    println!("{} nodes, {} relationships, {} bytes on disk", s.node_count, s.relationship_count, s.file_size);
    std::fs::remove_file(path)?;
    Ok(())
}
