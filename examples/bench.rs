//! cargo run --release --example bench

use rsgraph::{Database, Options, Result, params};
use std::time::Instant;

fn time<T>(what: &str, ops: usize, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let start = Instant::now();
    let r = f()?;
    let t = start.elapsed();
    println!("{what:<52} {t:>10.2?} {:>12.0} ops/s", ops as f64 / t.as_secs_f64());
    Ok(r)
}

fn main() -> Result<()> {
    const NODES: usize = 100_000;
    const RELS: usize = 500_000;
    let dir = std::env::temp_dir().join(format!("rsgraph-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("bench.gd");
    let db = Database::open(&path)?;
    let mut seed = 1u64;
    let mut rand = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((seed >> 33) % n as u64) as usize
    };

    db.execute("CREATE CONSTRAINT FOR (p:Person) REQUIRE p.id IS UNIQUE")?;
    time("insert 100k nodes, 500k relationships (one commit)", NODES + RELS, || {
        let mut tx = db.begin()?;
        let ids = (0..NODES)
            .map(|i| tx.create_node(&["Person"], &[("id", (i as i64).into()), ("age", ((i % 90) as i64).into())]))
            .collect::<Result<Vec<_>>>()?;
        for _ in 0..RELS {
            tx.create_rel(ids[rand(NODES)], "KNOWS", ids[rand(NODES)], &[])?;
        }
        tx.commit()
    })?;
    time("100 durable single-node commits", 100, || {
        (0..100).try_for_each(|_| db.execute("CREATE (:Log {n: 1})").map(drop))
    })?;
    time("lookup by unique id (Cypher)", 100_000, || {
        (0..100_000).try_for_each(|_| {
            let p = params! { "id" => rand(NODES) as i64 };
            db.execute_with("MATCH (p:Person {id: $id}) RETURN p.age", p).map(drop)
        })
    })?;
    time("friends of friends, count (Cypher)", 10_000, || {
        (0..10_000).try_for_each(|_| {
            let p = params! { "id" => rand(NODES) as i64 };
            db.execute_with("MATCH (:Person {id: $id})-[:KNOWS]->()-[:KNOWS]->(f) RETURN count(f)", p).map(drop)
        })
    })?;
    time("shortest path between random people", 100, || {
        (0..100).try_for_each(|_| {
            let p = params! { "a" => rand(NODES) as i64, "b" => rand(NODES) as i64 };
            db.execute_with("MATCH p = shortestPath((:Person {id: $a})-[:KNOWS*]-(:Person {id: $b})) RETURN length(p)", p)
                .map(drop)
        })
    })?;
    time("scan and group 100k nodes", NODES, || {
        db.execute("MATCH (p:Person) RETURN p.age AS age, count(*) AS n ORDER BY n DESC LIMIT 5")
    })?;
    time("walk all 500k relationships", RELS, || db.execute("MATCH (:Person)-[r]->(:Person) RETURN count(r)"))?;
    println!("file size: {:.1} MB", db.schema()?.file_size as f64 / 1e6);
    drop(db);
    time("open the file", NODES + RELS, || Database::open_with(&path, Options::default()))?;
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}
