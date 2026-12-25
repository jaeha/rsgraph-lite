use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("rsgraph-cli-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn run(&self, args: &[&str]) -> (bool, String) {
        self.pipe(args, "")
    }
    fn pipe(&self, args: &[&str], input: &str) -> (bool, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rsgraph"))
            .args(args)
            .current_dir(&self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The command may exit without reading its input.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let o = child.wait_with_output().unwrap();
        let text = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
        (o.status.success(), text)
    }
    fn ok(&self, args: &[&str]) -> String {
        let (ok, out) = self.run(args);
        assert!(ok, "{args:?} failed: {out}");
        out
    }
    fn file(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn create_add_and_query() {
    let d = Dir::new("add");
    assert!(!d.run(&["schema", "a.gd"]).0);
    d.ok(&["create", "a.gd"]);
    assert!(!d.run(&["create", "a.gd"]).0);
    d.ok(&["add-node", "a.gd", "Person", "name=Ada", "born=1815"]);
    d.ok(&["add-node", "a.gd", "Person", "name=Grace", "zip='007'"]);
    d.ok(&["add-rel", "a.gd", "Person:name=Ada", "KNOWS", "#1", "since=1840"]);
    assert!(!d.run(&["add-rel", "a.gd", "Person:name=Nobody", "KNOWS", "#1"]).0);
    let out = d.ok(&["query", "a.gd", "MATCH (a)-[r]->(b) RETURN a.born, r.since, b.zip", "--json"]);
    assert_eq!(out.trim(), r#"[{"a.born":1815,"b.zip":"007","r.since":1840}]"#);
    assert!(d.ok(&["schema", "a.gd"]).contains("KNOWS (1)"));
}

#[test]
fn import_csv() {
    let d = Dir::new("import");
    d.ok(&["create", "a.gd"]);
    d.file("p.csv", "name,age,code:string\r\n\"Lovelace, Ada\",36,12\r\nGrace,,7\r\n");
    d.ok(&["import", "a.gd", "--nodes", "Person", "p.csv", "--key", "name"]);
    let again = d.ok(&["import", "a.gd", "--nodes", "Person", "p.csv", "--key", "name"]);
    assert!(again.contains("0 nodes created, 2 updated"), "{again}");
    d.file("k.csv", "from,to,since\n12,7,1840\n");
    d.ok(&["import", "a.gd", "--rels", "KNOWS", "k.csv", "--from", "Person.code", "--to", "Person.code"]);

    // A bad row saves nothing.
    d.file("bad.csv", "from,to\n12,7\n12,99\n");
    let (ok, out) = d.run(&["import", "a.gd", "--rels", "KNOWS", "bad.csv", "--from", "Person.code", "--to", "Person.code"]);
    assert!(!ok && out.contains("record 3"), "{out}");
    let out = d.ok(&["query", "a.gd", "MATCH (a)-[:KNOWS]->(b) RETURN a.name, b.age", "--json"]);
    assert_eq!(out.trim(), r#"[{"a.name":"Lovelace, Ada","b.age":null}]"#);
}

#[test]
fn piped_script_is_atomic() {
    let d = Dir::new("script");
    d.ok(&["create", "a.gd"]);
    let script = "// people; with a comment\nCREATE (:P {name: 'a;b'});\n/* ; */ CREATE (:P {name: \"c\"});\n";
    assert!(d.pipe(&["query", "a.gd"], script).0);
    assert!(d.ok(&["schema", "a.gd"]).starts_with("2 nodes"));
    assert!(!d.pipe(&["query", "a.gd"], "CREATE (:P); NOT CYPHER;").0);
    assert!(d.ok(&["schema", "a.gd"]).starts_with("2 nodes"));
}

#[test]
fn import_json_graph() {
    let d = Dir::new("json");
    d.ok(&["create", "a.gd"]);
    let graph = r#"{
      "nodes": [
        {"id": "c1", "labels": ["Customer"], "key": "email", "properties": {"email": "ada@x.org", "name": "Ada", "tags": ["vip"]}},
        {"id": 2, "labels": ["Product", "Book"], "key": "sku", "properties": {"sku": "A-1", "price": 9.5, "note": null}},
        {"labels": ["Note"], "properties": {"text": "unreferenced"}}
      ],
      "relationships": [
        {"type": "BOUGHT", "from": "c1", "to": 2, "properties": {"qty": 2}}
      ]
    }"#;
    d.file("g.json", graph);
    let out = d.ok(&["import-json", "a.gd", "g.json"]);
    assert!(out.contains("3 nodes created, 0 updated; 1 relationships created, 0 updated"), "{out}");

    // Loading again updates keyed nodes and the relationship; only the keyless node repeats.
    d.file("g.json", &graph.replace(r#""qty": 2"#, r#""qty": 3"#));
    let out = d.ok(&["import-json", "a.gd", "g.json"]);
    assert!(out.contains("1 nodes created, 2 updated; 0 relationships created, 1 updated"), "{out}");
    let out = d.ok(&["query", "a.gd", "MATCH (c:Customer)-[r:BOUGHT]->(p:Book) RETURN c.tags, r.qty, p.price", "--json"]);
    assert_eq!(out.trim(), r#"[{"c.tags":["vip"],"p.price":9.5,"r.qty":3}]"#);

    // Mistakes are reported with their place in the file, and nothing is saved.
    for (bad, message) in [
        (r#"{"nodes": [{"label": "X"}]}"#, "nodes[0] has an unknown field 'label'"),
        (r#"{"nodes": [{"id": "a"}], "relationships": [{"type": "R", "from": "a", "to": "b"}]}"#, "relationships[0].to: no node has the id 'b'"),
        (r#"{"nodes": [{"labels": ["X"], "properties": {"m": {"a": 1}}}]}"#, "nodes[0].properties.m: objects cannot be stored"),
        (r#"{"nodes": [{"labels": ["X"], "key": "k"}]}"#, "the key property 'k' has no value"),
    ] {
        d.file("bad.json", bad);
        let (ok, out) = d.run(&["import-json", "a.gd", "bad.json"]);
        assert!(!ok && out.contains(message), "{out}");
    }
    assert!(d.ok(&["schema", "a.gd"]).starts_with("4 nodes, 1 relationships"));
}
