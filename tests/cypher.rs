use rsgraph::{Database, Error, Value, params};

fn movies() -> Database {
    let db = Database::open_in_memory();
    db.execute(
        "CREATE (keanu:Person {name: 'Keanu', born: 1964}), (carrie:Person {name: 'Carrie', born: 1967}),
                (lana:Person:Director {name: 'Lana', born: 1965}), (hugo:Person {name: 'Hugo'}),
                (m1:Movie {title: 'The Matrix', year: 1999}), (m2:Movie {title: 'John Wick', year: 2014}),
                (keanu)-[:ACTED_IN {role: 'Neo'}]->(m1), (carrie)-[:ACTED_IN {role: 'Trinity'}]->(m1),
                (keanu)-[:ACTED_IN {role: 'John'}]->(m2), (lana)-[:DIRECTED]->(m1),
                (keanu)-[:KNOWS]->(carrie), (carrie)-[:KNOWS]->(lana)",
    )
    .unwrap();
    db
}

/// Runs a query and renders the rows as text, one per line.
fn q(db: &Database, query: &str) -> String {
    let r = db.execute(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    let line = |r: &Vec<Value>| r.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" | ");
    r.rows.iter().map(line).collect::<Vec<_>>().join("\n")
}
fn err(db: &Database, query: &str) -> Error {
    db.execute(query).expect_err(query)
}
#[track_caller]
fn check(db: &Database, cases: &[(&str, &str)]) {
    for (query, want) in cases {
        assert_eq!(q(db, query), *want, "{query}");
    }
}

#[test]
fn matching() {
    check(&movies(), &[
        ("MATCH (n) RETURN count(*)", "6"),
        ("MATCH (p:Person {name: 'Keanu'})-[:ACTED_IN]->(m) RETURN m.title ORDER BY m.title", "'John Wick'\n'The Matrix'"),
        ("MATCH (m:Movie)<-[r:ACTED_IN|DIRECTED]-(p) WHERE m.year < 2000 RETURN p.name, type(r) ORDER BY p.name",
         "'Carrie' | 'ACTED_IN'\n'Keanu' | 'ACTED_IN'\n'Lana' | 'DIRECTED'"),
        // A relationship is used once per match, so nobody co-stars with themselves.
        ("MATCH (a {name: 'Keanu'})-[:ACTED_IN]->()<-[:ACTED_IN]-(b) RETURN b.name", "'Carrie'"),
        ("MATCH (a:Person)--(b:Person) RETURN count(*)", "4"),
        ("MATCH (a:Person), (b:Movie) RETURN count(*)", "8"),
        ("MATCH (a:Person)-[:KNOWS]->(b), (a)-[:ACTED_IN]->(m)<-[:ACTED_IN]-(b) RETURN a.name, b.name, m.title",
         "'Keanu' | 'Carrie' | 'The Matrix'"),
        ("MATCH (p:Director:Person) RETURN p.name", "'Lana'"),
        ("MATCH (n) WHERE id(n) = 0 RETURN n.name", "'Keanu'"),
        ("MATCH (n:Movie) WHERE 0.0 = id(n) RETURN n", ""),
        ("MATCH (n) WHERE id(n) = 999 OR id(n) = 1 RETURN n.name", "'Carrie'"),
        ("MATCH (n) WHERE id(n) = 999 RETURN n", ""),
        ("MATCH (n) WHERE id(n) = 'x' RETURN n", ""),
        ("UNWIND [1, 0] AS i MATCH (n) WHERE id(n) = i RETURN n.name", "'Carrie'\n'Keanu'"),
        ("MATCH (p:Nope) RETURN p", ""),
        ("MATCH (a)-[:NOPE]->(b) RETURN a", ""),
        ("MATCH (p:Person) WHERE NOT (p)-[:ACTED_IN]->(:Movie) RETURN p.name ORDER BY p.name", "'Hugo'\n'Lana'"),
        ("MATCH (p:Person) WHERE EXISTS { (p)-[:ACTED_IN]->(m) WHERE m.year > 2010 } RETURN p.name", "'Keanu'"),
        ("MATCH (p) WHERE p:Movie RETURN count(p)", "2"),
        ("MATCH (a {name:'Keanu'}) MATCH (b {born: a.born + 3}) RETURN b.name", "'Carrie'"),
    ]);
}

#[test]
fn optional_match_keeps_the_row() {
    check(&movies(), &[
        ("MATCH (p:Person) OPTIONAL MATCH (p)-[:DIRECTED]->(m) RETURN p.name, m.title ORDER BY p.name",
         "'Carrie' | null\n'Hugo' | null\n'Keanu' | null\n'Lana' | 'The Matrix'"),
        ("OPTIONAL MATCH (n:Nope) RETURN n", "null"),
        ("OPTIONAL MATCH (n:Nope) MATCH (n)--(m) RETURN m", ""),
        ("OPTIONAL MATCH (n:Nope) SET n.x = 1 RETURN n", "null"),
    ]);
}

#[test]
fn variable_length_and_shortest_paths() {
    let db = movies();
    check(&db, &[
        ("MATCH ({name:'Keanu'})-[:KNOWS*]->(x) RETURN x.name ORDER BY x.name", "'Carrie'\n'Lana'"),
        ("MATCH ({name:'Keanu'})-[:KNOWS*2]->(x) RETURN x.name", "'Lana'"),
        ("MATCH ({name:'Keanu'})-[:KNOWS*0..1]->(x) RETURN count(x)", "2"),
        ("MATCH (x)-[r:KNOWS*2..]->({name:'Lana'}) RETURN x.name, size(r)", "'Keanu' | 2"),
        ("MATCH p = ({name:'Keanu'})-[:KNOWS*2]->() RETURN [n IN nodes(p) | n.name], length(p)", "['Keanu', 'Carrie', 'Lana'] | 2"),
        // The search starts from the indexed-like far end; path order must not depend on that.
        ("MATCH p = (a)-[:KNOWS*2]->(b {name:'Lana'}) RETURN [n IN nodes(p) | n.name]", "['Keanu', 'Carrie', 'Lana']"),
        ("MATCH p = shortestPath((a {name:'Keanu'})-[*]-(b {name:'Lana'})) RETURN length(p)", "2"),
        ("MATCH p = shortestPath((a {name:'Keanu'})-[*]-(b {name:'Hugo'})) RETURN p", ""),
        ("MATCH p = shortestPath((a {name:'Keanu'})-[*..1]-(b {name:'Lana'})) RETURN p", ""),
    ]);
    // Cycles terminate because relationships are not reused.
    db.execute("MATCH (a {name:'Lana'}), (b {name:'Keanu'}) CREATE (a)-[:KNOWS]->(b)").unwrap();
    assert_eq!(q(&db, "MATCH ({name:'Keanu'})-[:KNOWS*]->(x) RETURN count(x)"), "3");
}

#[test]
fn self_loops_match_once() {
    let db = Database::open_in_memory();
    db.execute("CREATE (a:A)-[:R]->(a)").unwrap();
    check(&db, &[
        ("MATCH (a)-[r]-(b) RETURN count(*)", "1"),
        ("MATCH (a)-[r]->(a) RETURN count(*)", "1"),
        ("MATCH (a)-[r*]-(b) RETURN count(*)", "1"),
    ]);
    assert_eq!(db.execute("MATCH (a) DETACH DELETE a").unwrap().counters.relationships_deleted, 1);
}

#[test]
fn long_paths_do_not_overflow_the_stack() {
    let db = Database::open_in_memory();
    let mut tx = db.begin().unwrap();
    let mut prev = tx.create_node(&["Start"], &[]).unwrap();
    for _ in 0..50_000 {
        let n = tx.create_node(&["N"], &[]).unwrap();
        tx.create_rel(prev, "NEXT", n, &[]).unwrap();
        prev = n;
    }
    tx.add_label(prev, "End").unwrap();
    tx.commit().unwrap();
    assert_eq!(q(&db, "MATCH p = shortestPath((:Start)-[*]->(:End)) RETURN length(p)"), "50000");
}

#[test]
fn projection() {
    check(&movies(), &[
        ("MATCH (p:Person) RETURN count(p), count(p.born), min(p.born), max(p.born), avg(p.born), sum(p.born)",
         "4 | 3 | 1964 | 1967 | 1965.3333333333333 | 5896"),
        ("MATCH (n:Nope) RETURN count(*), sum(n.x), collect(n), avg(n.x)", "0 | 0 | [] | null"),
        ("MATCH (n:Nope) RETURN n.x, count(*)", ""),
        ("MATCH (p)-[:ACTED_IN]->(m) RETURN m.title AS t, count(*) AS c, collect(p.name) AS names ORDER BY c DESC",
         "'The Matrix' | 2 | ['Keanu', 'Carrie']\n'John Wick' | 1 | ['Keanu']"),
        ("MATCH (p)-[r:ACTED_IN]->() RETURN p.name, count(p) ORDER BY count(p) DESC LIMIT 1", "'Keanu' | 2"),
        ("MATCH (p)-[:ACTED_IN]->() WITH p, count(p) AS c ORDER BY count(p) DESC, p.name RETURN p.name, c", "'Keanu' | 2\n'Carrie' | 1"),
        ("MATCH (p:Person) RETURN DISTINCT p.born IS NULL AS x ORDER BY x", "false\ntrue"),
        ("MATCH (p:Person) RETURN p.name AS n ORDER BY p.born DESC SKIP 1 LIMIT 2", "'Carrie'\n'Lana'"),
        ("MATCH (p:Person) WITH p.name AS n ORDER BY n LIMIT 3 WHERE n <> 'Hugo' RETURN n", "'Carrie'\n'Keanu'"),
        ("MATCH (p)-[:ACTED_IN]->(m) WITH p, count(m) AS c WHERE c > 1 MATCH (p)-[:KNOWS]->(f) RETURN f.name", "'Carrie'"),
        ("UNWIND [3, 1, 2] AS x WITH x ORDER BY x RETURN collect(x)", "[1, 2, 3]"),
        ("UNWIND [1, 1.0, 2, null] AS x RETURN count(DISTINCT x)", "2"),
        ("UNWIND [1, null, 'a', true] AS x RETURN x ORDER BY x", "'a'\ntrue\n1\nnull"),
        ("UNWIND range(1, 5000) AS x RETURN x ORDER BY -x SKIP 1 LIMIT 2", "4999\n4998"),
        ("UNWIND range(1, 10) AS x RETURN x % 2 AS odd, sum(x) + 1 AS s ORDER BY odd", "0 | 31\n1 | 26"),
        ("MATCH (m:Movie) WITH * RETURN * ORDER BY m.year LIMIT 1", "(#4)"),
        ("MATCH (n) RETURN n LIMIT 0", ""),
    ]);
}

#[test]
fn expressions() {
    let db = Database::open_in_memory();
    check(&db, &[
        ("RETURN 1 + 2 * 3 ^ 2, 7 / 2, 7.0 / 2, -7 % 3, 'a' + 1", "19.0 | 3 | 3.5 | -1 | 'a1'"),
        ("RETURN null = null, null IS NULL, 1 = 1.0, 'a' < 1, NOT null", "null | true | true | null | null"),
        ("RETURN true OR null, false AND null, true AND null, true XOR false", "true | false | null | true"),
        ("RETURN 1 < 2 < 3, 1 < 3 < 2", "true | false"),
        ("RETURN 2 IN [1, 2], 3 IN [1, null], 3 IN []", "true | null | false"),
        ("RETURN 'hello' STARTS WITH 'he', 'hello' ENDS WITH 'lo', 'hello' CONTAINS 'xx'", "true | true | false"),
        ("RETURN [1,2,3][-1], [1,2,3][1..], [1,2,3][..-1], [1,2,3][5]", "3 | [2, 3] | [1, 2] | null"),
        ("RETURN {a: 1, b: {c: [2]}}.b.c[0], {a: 1}['a']", "2 | 1"),
        ("RETURN [x IN range(1, 5) WHERE x % 2 = 1 | x * x]", "[1, 9, 25]"),
        ("WITH 1 AS x RETURN [x IN [1, 2]], [x IN [5] | x]", "[true] | [5]"),
        ("RETURN all(x IN [1,2] WHERE x > 0), any(x IN [] WHERE x), none(x IN [1] WHERE x = 1), single(x IN [1,1] WHERE x = 1)",
         "true | false | false | false"),
        ("RETURN CASE 2 WHEN 1 THEN 'a' WHEN 2 THEN 'b' END, CASE WHEN false THEN 1 ELSE 2 END", "'b' | 2"),
        ("RETURN toInteger('42'), toInteger('x'), toFloat('1.5'), toString(1.0), toBoolean('TRUE')", "42 | null | 1.5 | '1.0' | true"),
        ("RETURN toUpper('é'), substring('hello', 1, 3), split('a,b', ','), replace('aa', 'a', 'b'), size('日本')",
         "'É' | 'ell' | ['a', 'b'] | 'bb' | 2"),
        ("RETURN range(3, 1, -1), range(1, 0), range(0, 10, 5), reverse([1,2])", "[3, 2, 1] | [] | [0, 5, 10] | [2, 1]"),
        ("RETURN coalesce(null, 2), head([]), last([1,2]), tail([1,2])", "2 | null | 2 | [2]"),
        ("RETURN -9223372036854775808, 0x1F, 1e3, .5", "-9223372036854775808 | 31 | 1000.0 | 0.5"),
        ("RETURN 'it\\'s \\u00e9' // comment\n /* another */ ;", "'it\\'s é'"),
        ("RETURN 9007199254740993 = 9007199254740992.0", "false"),
        ("RETURN (1) - (2), ((3))", "-1 | 3"),
    ]);
    for bad in ["RETURN 1 / 0", "RETURN 9223372036854775807 + 1", "RETURN true + 1", "RETURN $x", "UNWIND [1] AS x RETURN sum('a')"] {
        assert!(matches!(err(&db, bad), Error::Query(_)), "{bad}");
    }
}

#[test]
fn writing() {
    let db = Database::open_in_memory();
    let r = db.execute("CREATE (a:A {x: 1, y: null})-[r:R {w: 2}]->(b:B) RETURN a, r, b").unwrap();
    assert_eq!((r.counters.nodes_created, r.counters.relationships_created, r.counters.properties_set), (2, 1, 2));
    assert_eq!(r.nodes.len(), 2);
    assert_eq!(r.rel(&r.rows[0][1]).unwrap().rel_type.as_ref(), "R");

    check(&db, &[
        ("MATCH (a:A) SET a.x = a.x + 1, a.z = [1, 2], a:Extra RETURN a.x, a.z, labels(a)", "2 | [1, 2] | ['A', 'Extra']"),
        ("MATCH (a:A) SET a += {x: null, q: 'new'} RETURN keys(a)", "['q', 'z']"),
        ("MATCH (a:A) SET a = {only: 1} RETURN properties(a)", "{only: 1}"),
        ("MATCH (a:A) REMOVE a:Extra, a.only RETURN labels(a), properties(a)", "['A'] | {}"),
    ]);
    assert!(matches!(err(&db, "MATCH (a:A) DELETE a"), Error::Query(_)));
    assert!(matches!(err(&db, "MATCH (a:A) SET a.x = {m: 1}"), Error::Query(_)));
    // Deleting relationship and nodes together works in any order.
    let r = db.execute("MATCH (a:A)-[r]->(b) DELETE a, r, b").unwrap();
    assert_eq!((r.counters.nodes_deleted, r.counters.relationships_deleted), (2, 1));
    assert_eq!(q(&db, "MATCH (n) RETURN count(n)"), "0");

    // A write never feeds the MATCH before it.
    db.execute("CREATE (:N), (:N)").unwrap();
    db.execute("MATCH (n:N) CREATE (:N)").unwrap();
    assert_eq!(q(&db, "MATCH (n:N) RETURN count(n)"), "4");
}

#[test]
fn merging() {
    let db = Database::open_in_memory();
    let m = "MERGE (p:P {id: 1}) ON CREATE SET p.made = 1 ON MATCH SET p.hits = coalesce(p.hits, 0) + 1 RETURN p.made, p.hits";
    check(&db, &[(m, "1 | null"), (m, "1 | 1"), (m, "1 | 2")]);
    // Later rows see what earlier rows created, even for names new to the database.
    db.execute("UNWIND [1, 2, 2, 3, 3] AS i MERGE (:Fresh {key: i})").unwrap();
    assert_eq!(q(&db, "MATCH (n:Fresh) RETURN count(n)"), "3");
    db.execute("MATCH (a:Fresh {key: 1}), (b:Fresh {key: 2}) MERGE (a)-[:L]->(b) MERGE (a)-[:L]->(b) MERGE (b)-[:L]-(a)").unwrap();
    assert_eq!(q(&db, "MATCH ()-[r:L]->() RETURN count(r)"), "1");
    assert!(matches!(err(&db, "MERGE (:P {id: null})"), Error::Query(_)));
}

#[test]
fn indexes_and_constraints() {
    let db = Database::open_in_memory();
    db.execute("UNWIND range(1, 100) AS i CREATE (:U {id: i, g: i % 3})").unwrap();
    db.execute("CREATE CONSTRAINT uid FOR (u:U) REQUIRE u.id IS UNIQUE").unwrap();
    db.execute("CREATE INDEX FOR (u:U) ON (u.g)").unwrap();
    db.execute("CREATE INDEX IF NOT EXISTS FOR (u:U) ON (u.g)").unwrap();
    check(&db, &[
        ("SHOW INDEXES", "'index_U_g' | 'U' | 'g' | false\n'uid' | 'U' | 'id' | true"),
        ("MATCH (u:U {id: 50}) RETURN u.id", "50"),
        ("MATCH (u:U) WHERE 50.0 = u.id RETURN u.id", "50"),
        ("MATCH (u:U) WHERE u.g = 1 AND u.id < 5 RETURN collect(u.id)", "[1, 4]"),
        ("UNWIND [1, 2] AS i MATCH (u:U {id: i}) RETURN u.id", "1\n2"),
    ]);
    assert!(matches!(err(&db, "CREATE (:U {id: 7})"), Error::Constraint(_)));
    assert!(matches!(err(&db, "MATCH (u:U {id: 1}) SET u.id = 2"), Error::Constraint(_)));
    assert!(matches!(err(&db, "CREATE (x:V {id: 1}) SET x:U"), Error::Constraint(_)));
    assert_eq!(q(&db, "MATCH (v:V) RETURN count(v)"), "0", "the failed statement left nothing behind");
    db.execute("MATCH (u:U {id: 1}) SET u.id = 1").unwrap();
    db.execute("MATCH (u:U {id: 1}) SET u.id = 1000").unwrap();
    db.execute("CREATE (:U {id: 1})").unwrap();
    db.execute("DROP CONSTRAINT uid").unwrap();
    db.execute("CREATE (:U {id: 1})").unwrap();
    assert!(matches!(err(&db, "CREATE CONSTRAINT FOR (u:U) REQUIRE u.id IS UNIQUE"), Error::Constraint(_)));
    assert!(matches!(err(&db, "DROP INDEX nope"), Error::Query(_)));
}

#[test]
fn parameters() {
    let db = Database::open_in_memory();
    let props = Value::Map(std::sync::Arc::new([("name".into(), "x".into()), ("n".into(), 5.into())].into()));
    db.execute_with("CREATE (:T $props)", params! { "props" => props }).unwrap();
    let r = db.execute_with("MATCH (t:T) WHERE t.n = $n RETURN t.name LIMIT $l", params! { "n" => 5, "l" => 1 }).unwrap();
    assert_eq!(r.rows, vec![vec![Value::from("x")]]);
    db.execute_with("UNWIND $rows AS r CREATE (:Row {v: r})", params! { "rows" => vec![1i64, 2, 3] }).unwrap();
    assert_eq!(q(&db, "MATCH (r:Row) RETURN sum(r.v)"), "6");
}

#[test]
fn syntax_errors_have_positions() {
    let db = Database::open_in_memory();
    for (query, at) in [
        ("MATCH (n) RETURN m", 17),
        ("MATCH (n RETURN n", 9),
        ("RETURN 'open", 7),
        ("MATCH (n)", 9),
        ("RETURN 1 1", 9),
        ("RETURN nope(1)", 7),
        ("MATCH (n) WHERE count(n) > 1 RETURN n", 16),
        ("CREATE (a)-[:R]-(b)", 7),
        ("RETURN 1 AS a, 2 AS a", 21),
        ("", 0),
        ("RETURN 1; RETURN 2", 10),
    ] {
        match err(&db, query) {
            Error::Syntax { offset, .. } => assert_eq!(offset, at, "{query}"),
            e => panic!("{query}: {e}"),
        }
    }
}

#[test]
fn hostile_nesting_is_an_error_not_a_crash() {
    let db = Database::open_in_memory();
    for query in [
        format!("RETURN {}1{}", "(".repeat(100_000), ")".repeat(100_000)),
        format!("RETURN {}1{}", "[".repeat(100_000), "]".repeat(100_000)),
        format!("RETURN {} true", "NOT ".repeat(100_000)),
        format!("RETURN {}1", "- ".repeat(100_000)),
        format!("RETURN 1{}", " + 1".repeat(100_000)),
        format!("RETURN 1{}", "[0]".repeat(100_000)),
    ] {
        assert!(matches!(err(&db, &query), Error::Syntax { .. }));
    }
    // Long conditions are fine.
    let ok = format!("RETURN 1 = 0{}", " OR 1 = 1".repeat(20_000));
    assert_eq!(q(&db, &ok), "true");
}

#[test]
fn interrupt_stops_a_running_query() {
    let db = Database::open_in_memory();
    db.execute("UNWIND range(1, 1000) AS i CREATE (:N)").unwrap();
    let other = db.clone();
    let t = std::thread::spawn(move || other.execute("MATCH (a), (b), (c), (d) RETURN count(*)"));
    while !t.is_finished() {
        std::thread::sleep(std::time::Duration::from_millis(20));
        db.interrupt();
    }
    assert!(matches!(t.join().unwrap(), Err(Error::Interrupted)));
}
