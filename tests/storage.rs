use rsgraph::{Database, Error, Options, Value};
use std::path::PathBuf;

/// A database path in a private directory that is removed afterwards.
struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Temp {
        let dir = std::env::temp_dir().join(format!("rsgraph-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }
    fn db(&self) -> PathBuf {
        self.0.join("t.gd")
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Everything observable about the graph, for comparing two states.
fn dump(db: &Database) -> String {
    let nodes = db.execute("MATCH (n) RETURN n").unwrap().nodes;
    let rels = db.execute("MATCH ()-[r]->() RETURN r").unwrap().rels;
    let mut schema = db.schema().unwrap();
    schema.file_size = 0;
    // Label order is not meaningful.
    let nodes: Vec<_> = nodes
        .into_values()
        .map(|mut n| {
            n.labels.sort();
            n
        })
        .collect();
    format!("{nodes:?}\n{rels:?}\n{schema:?}")
}

#[test]
fn data_survives_reopening() {
    let t = Temp::new("reopen");
    let db = Database::open(t.db()).unwrap();
    db.execute("CREATE CONSTRAINT FOR (a:A) REQUIRE a.s IS UNIQUE").unwrap();
    db.execute("CREATE (a:A {i: -5, f: 1.5, s: 'é\\n', b: true, l: [1, 'x', 2.5]})-[:R {w: 9223372036854775807}]->(:B)").unwrap();
    db.execute("MATCH (a:A) SET a.i = 6, a:C REMOVE a.f").unwrap();
    db.execute("CREATE (x:Gone)").unwrap();
    db.execute("MATCH (x:Gone) DELETE x").unwrap();
    let before = dump(&db);
    drop(db);
    let db = Database::open(t.db()).unwrap();
    assert_eq!(dump(&db), before);
    assert!(matches!(db.execute("CREATE (:A {s: 'é\\n'})"), Err(Error::Constraint(_))));
}

#[test]
fn only_one_handle_at_a_time() {
    let t = Temp::new("lock");
    let db = Database::open(t.db()).unwrap();
    assert!(matches!(Database::open(t.db()), Err(Error::Locked)));
    db.compact().unwrap();
    assert!(matches!(Database::open(t.db()), Err(Error::Locked)), "still locked after compaction");
    drop(db);
    Database::open(t.db()).unwrap();
}

#[test]
fn an_interrupted_write_loses_only_that_transaction() {
    let t = Temp::new("torn");
    let (mut sizes, mut states) = (vec![], vec![]);
    {
        let db = Database::open(t.db()).unwrap();
        for q in ["CREATE (:A {x: 1})", "MATCH (a:A) CREATE (a)-[:R]->(:B {name: 'bee'})", "MATCH (b:B) SET b.name = 'wasp'"] {
            sizes.push(db.schema().unwrap().file_size as usize);
            states.push(dump(&db));
            db.execute(q).unwrap();
        }
        sizes.push(db.schema().unwrap().file_size as usize);
        states.push(dump(&db));
    }
    let full = std::fs::read(t.db()).unwrap();
    assert_eq!(full.len(), *sizes.last().unwrap());
    for cut in 0..=full.len() {
        let want = sizes.iter().rposition(|s| *s <= cut).unwrap_or(0);
        for zeros in [0, 40] {
            // Second case: the file was extended but the data never arrived.
            if zeros > 0 && !sizes.contains(&cut) {
                continue;
            }
            let mut bytes = full[..cut].to_vec();
            bytes.resize(cut + zeros, 0);
            std::fs::write(t.db(), &bytes).unwrap();
            let db = Database::open(t.db()).unwrap_or_else(|e| panic!("cut at {cut}: {e}"));
            assert_eq!(dump(&db), states[want], "cut at {cut}");
            // And it is writable again.
            db.execute("CREATE (:After)").unwrap();
            drop(db);
            Database::open(t.db()).unwrap();
        }
    }
}

#[test]
fn damage_is_reported_and_the_file_left_alone() {
    let t = Temp::new("damage");
    let mut first_commit = 0;
    {
        let db = Database::open(t.db()).unwrap();
        for i in 0..3 {
            db.execute(&format!("CREATE (:A {{x: {i}}})")).unwrap();
            if i == 1 {
                first_commit = db.schema().unwrap().file_size as usize;
            }
        }
    }
    let good = std::fs::read(t.db()).unwrap();
    // Any flipped bit before the last frame must be noticed.
    for at in 0..first_commit {
        if (12..16).contains(&at) {
            continue; // reserved header bytes
        }
        let mut bad = good.clone();
        bad[at] ^= 0x10;
        std::fs::write(t.db(), &bad).unwrap();
        assert!(Database::open(t.db()).is_err(), "flip at {at}");
        assert_eq!(std::fs::read(t.db()).unwrap(), bad, "flip at {at} changed the file");
    }
    std::fs::write(t.db(), "definitely not a database file").unwrap();
    assert!(matches!(Database::open(t.db()), Err(Error::NotADatabase)));
    std::fs::write(t.db(), "short").unwrap();
    assert!(matches!(Database::open(t.db()), Err(Error::NotADatabase)));
}

#[test]
fn compaction_shrinks_and_preserves() {
    let t = Temp::new("compact");
    let db = Database::open_with(t.db(), Options { sync: false }).unwrap();
    db.execute("CREATE INDEX FOR (n:N) ON (n.i)").unwrap();
    db.execute("UNWIND range(1, 200) AS i CREATE (:N {i: i})-[:R]->(:M)").unwrap();
    for _ in 0..50 {
        db.execute("MATCH (n:N) SET n.v = 'some text that gets rewritten'").unwrap();
    }
    db.execute("MATCH (m:M) WHERE id(m) > 100 DETACH DELETE m").unwrap();
    let (before, size) = (dump(&db), db.schema().unwrap().file_size);
    db.compact().unwrap();
    assert!(db.schema().unwrap().file_size < size / 10);
    assert_eq!(dump(&db), before);
    // Names first used after compaction must still be recorded correctly.
    db.execute("CREATE (:NewLabel {new_key: 1})").unwrap();
    let before = dump(&db);
    let max = db.execute("MATCH (n) RETURN max(id(n))").unwrap().rows[0][0].as_i64().unwrap();
    assert_eq!(max, 400, "ids of deleted nodes are not reused");
    drop(db);
    assert_eq!(dump(&Database::open(t.db()).unwrap()), before);
}

#[test]
fn transactions() {
    let t = Temp::new("tx");
    let db = Database::open(t.db()).unwrap();
    db.execute("CREATE (:A {x: 1})-[:R]->(:B)").unwrap();
    let before = dump(&db);

    let mut tx = db.begin().unwrap();
    tx.execute("MATCH (a:A) SET a.x = 2").unwrap();
    assert_eq!(tx.execute("MATCH (a:A) RETURN a.x").unwrap().rows[0][0], Value::Int(2));
    drop(tx);
    assert_eq!(dump(&db), before);

    let mut tx = db.begin().unwrap();
    tx.execute("CREATE (:C)").unwrap();
    // Creates two nodes, then fails; only this statement is undone.
    assert!(tx.execute("UNWIND [1, 1, 0] AS d CREATE (:D {v: 1 / d})").is_err());
    tx.commit().unwrap();
    let after = dump(&db);
    assert_eq!(db.schema().unwrap().labels.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["A", "B", "C"]);
    drop(db);
    assert_eq!(dump(&Database::open(t.db()).unwrap()), after);
}

/// Random changes: rollback must restore the exact state and reopening must reproduce it.
#[test]
fn random_changes_roll_back_and_replay() {
    let t = Temp::new("random");
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut rand = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut db = Database::open_with(t.db(), Options { sync: false }).unwrap();
    db.execute("CREATE INDEX FOR (n:L0) ON (n.k0)").unwrap();
    for round in 0..400 {
        let before = dump(&db);
        let ids: Vec<_> = db.execute("MATCH (n) RETURN n").unwrap().nodes.into_keys().collect();
        let rels: Vec<_> = db.execute("MATCH ()-[r]->() RETURN r").unwrap().rels.into_keys().collect();
        let mut tx = db.begin().unwrap();
        for _ in 0..rand(12) {
            let label = ["L0", "L1", "L2"][rand(3)];
            let key = ["k0", "k1"][rand(2)];
            let value = [Value::Null, 1.into(), 2.5.into(), "s".into()][rand(4)].clone();
            // Targets may have been deleted earlier in this transaction; those calls just fail.
            let _ = match (rand(8), ids.is_empty(), rels.is_empty()) {
                (1, false, _) => tx.create_rel(ids[rand(ids.len())], "R", ids[rand(ids.len())], &[(key, value)]).map(drop),
                (2, false, _) => tx.set_node_prop(ids[rand(ids.len())], key, value),
                (3, false, _) => tx.add_label(ids[rand(ids.len())], label),
                (4, false, _) => tx.remove_label(ids[rand(ids.len())], label),
                (5, false, _) => tx.delete_node(ids[rand(ids.len())]).map(drop),
                (6, _, false) => tx.set_rel_prop(rels[rand(rels.len())], key, value),
                (7, _, false) => tx.delete_rel(rels[rand(rels.len())]).map(drop),
                _ => tx.create_node(&[label], &[(key, value)]).map(drop),
            };
        }
        if rand(2) == 0 {
            drop(tx);
            assert_eq!(dump(&db), before, "round {round}");
        } else {
            tx.commit().unwrap();
        }
        // The index and a full scan must agree.
        for v in ["1", "2.5", "'s'"] {
            let count = |q: String| db.execute(&q).unwrap().rows[0][0].clone();
            assert_eq!(
                count(format!("MATCH (n:L0) WHERE n.k0 = {v} RETURN count(n)")),
                count(format!("MATCH (n:L0) WHERE coalesce(n.k0) = {v} RETURN count(n)"))
            );
        }
        if round % 25 == 0 {
            let now = dump(&db);
            if round % 50 == 0 {
                db.compact().unwrap();
            }
            drop(db);
            db = Database::open_with(t.db(), Options { sync: false }).unwrap();
            assert_eq!(dump(&db), now, "round {round}");
        }
    }
}

#[test]
fn readers_run_alongside_a_writer() {
    let db = Database::open_in_memory();
    std::thread::scope(|s| {
        s.spawn(|| {
            for _ in 0..200 {
                db.execute("CREATE (:P)-[:R]->(:P)").unwrap();
            }
        });
        for _ in 0..3 {
            s.spawn(|| {
                for _ in 0..200 {
                    let n = db.execute("MATCH (p:P) RETURN count(p)").unwrap().rows[0][0].as_i64().unwrap();
                    assert_eq!(n % 2, 0, "saw half a transaction");
                }
            });
        }
    });
}
