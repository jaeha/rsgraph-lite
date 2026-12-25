//! The public API.

use crate::cypher::ast::Statement;
use crate::cypher::exec::{self, Access};
use crate::cypher::parser::parse;
use crate::error::{Error, Result, query_err};
use crate::store::{Entity, Props, Savepoint, Store};
use crate::value::{NodeId, Params, RelId, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

/// A snapshot of a node.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: NodeId,
    pub labels: Vec<Arc<str>>,
    pub props: BTreeMap<Arc<str>, Value>,
}

/// A snapshot of a relationship.
#[derive(Clone, Debug, PartialEq)]
pub struct Relationship {
    pub id: RelId,
    pub rel_type: Arc<str>,
    pub from: NodeId,
    pub to: NodeId,
    pub props: BTreeMap<Arc<str>, Value>,
}

/// What a query changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub nodes_created: usize,
    pub nodes_deleted: usize,
    pub relationships_created: usize,
    pub relationships_deleted: usize,
    pub properties_set: usize,
    pub labels_added: usize,
    pub labels_removed: usize,
    pub indexes_added: usize,
    pub indexes_removed: usize,
}

#[derive(Clone, Debug, Default)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    /// Every node mentioned in `rows`, including inside paths and lists.
    pub nodes: BTreeMap<NodeId, Node>,
    /// Every relationship mentioned in `rows`.
    pub rels: BTreeMap<RelId, Relationship>,
    pub counters: Counters,
    pub elapsed: Duration,
}

impl QueryResult {
    pub(crate) fn new(columns: Vec<String>, rows: Vec<Vec<Value>>, counters: Counters, s: &Store) -> Self {
        let mut r = QueryResult { columns, counters, ..Default::default() };
        for v in rows.iter().flatten() {
            r.attach(v, s);
        }
        r.rows = rows;
        r
    }

    fn attach(&mut self, v: &Value, s: &Store) {
        match v {
            Value::Node(id) => self.attach_node(*id, s),
            Value::Rel(id) => self.attach_rel(*id, s),
            Value::Path(p) => {
                p.nodes.iter().for_each(|n| self.attach_node(*n, s));
                p.rels.iter().for_each(|r| self.attach_rel(*r, s));
            }
            Value::List(l) => l.iter().for_each(|v| self.attach(v, s)),
            Value::Map(m) => m.values().for_each(|v| self.attach(v, s)),
            _ => {}
        }
    }
    fn attach_node(&mut self, id: NodeId, s: &Store) {
        if !self.nodes.contains_key(&id)
            && let Some(n) = node(s, id)
        {
            self.nodes.insert(id, n);
        }
    }
    fn attach_rel(&mut self, id: RelId, s: &Store) {
        if !self.rels.contains_key(&id)
            && let Some(r) = rel(s, id)
        {
            self.rels.insert(id, r);
        }
    }

    /// The contents of a node in the result; `None` if the value is not a node or was deleted.
    pub fn node(&self, v: &Value) -> Option<&Node> {
        self.nodes.get(&v.as_node()?)
    }
    pub fn rel(&self, v: &Value) -> Option<&Relationship> {
        self.rels.get(&v.as_rel()?)
    }
    pub fn get(&self, row: usize, column: &str) -> Option<&Value> {
        self.rows.get(row)?.get(self.columns.iter().position(|c| c == column)?)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexInfo {
    pub name: String,
    pub label: String,
    pub key: String,
    pub unique: bool,
}

/// Counts and names describing the whole database. Lists are sorted by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schema {
    pub node_count: usize,
    pub relationship_count: usize,
    pub labels: Vec<(String, usize)>,
    pub relationship_types: Vec<(String, usize)>,
    pub indexes: Vec<IndexInfo>,
    /// Size of the database file; 0 in memory.
    pub file_size: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Wait for the disk on every commit. Turning this off is much faster but a power failure
    /// can lose the latest commits. The file itself stays consistent either way.
    pub sync: bool,
}
impl Default for Options {
    fn default() -> Self {
        Options { sync: true }
    }
}

struct Inner {
    store: RwLock<Store>,
    interrupts: AtomicU64,
}

/// An open database. Clones share the same database and can be used from any thread;
/// readers run in parallel, writers one at a time.
#[derive(Clone)]
pub struct Database(Arc<Inner>);

impl Database {
    /// Opens the file, creating it if needed. Only one process can have it open.
    pub fn open(path: impl AsRef<Path>) -> Result<Database> {
        Self::open_with(path, Options::default())
    }
    pub fn open_with(path: impl AsRef<Path>, options: Options) -> Result<Database> {
        Ok(Self::new(Store::open(path.as_ref(), options.sync)?))
    }
    pub fn open_in_memory() -> Database {
        Self::new(Store::default())
    }
    fn new(store: Store) -> Database {
        Database(Arc::new(Inner { store: RwLock::new(store), interrupts: AtomicU64::new(0) }))
    }

    fn read(&self) -> Result<RwLockReadGuard<'_, Store>> {
        self.0.store.read().map_err(|_| Error::Unusable)
    }
    fn write(&self) -> Result<RwLockWriteGuard<'_, Store>> {
        self.0.store.write().map_err(|_| Error::Unusable)
    }

    /// Runs one Cypher statement in its own transaction.
    pub fn execute(&self, query: &str) -> Result<QueryResult> {
        self.execute_with(query, Params::new())
    }

    /// Like `execute`, with values for `$name` parameters. See [`params!`](crate::params).
    pub fn execute_with(&self, query: &str, params: Params) -> Result<QueryResult> {
        let start = Instant::now();
        let statement = parse(query)?;
        let mut result = if is_write(&statement) {
            let mut tx = self.begin()?;
            let r = tx.run(&statement, &params)?;
            tx.commit()?;
            r
        } else {
            let store = self.read()?;
            run(&statement, Access::Read(&store), &params, &self.0.interrupts)?
        };
        result.elapsed = start.elapsed();
        Ok(result)
    }

    /// Starts a transaction. It holds the write lock until it is committed or dropped, so using
    /// this `Database` directly from the same thread in the meantime would deadlock.
    pub fn begin(&self) -> Result<Transaction<'_>> {
        Ok(Transaction { store: self.write()?, interrupts: &self.0.interrupts })
    }

    /// Stops all running queries, which then fail with `Error::Interrupted`.
    pub fn interrupt(&self) {
        self.0.interrupts.fetch_add(1, Ordering::Relaxed);
    }

    pub fn node(&self, id: NodeId) -> Result<Option<Node>> {
        Ok(node(&*self.read()?, id))
    }
    pub fn rel(&self, id: RelId) -> Result<Option<Relationship>> {
        Ok(rel(&*self.read()?, id))
    }

    /// All relationships whose two ends are both in `ids`.
    pub fn relationships_between(&self, ids: &[NodeId]) -> Result<Vec<Relationship>> {
        let s = self.read()?;
        let set: std::collections::BTreeSet<_> = ids.iter().copied().collect();
        Ok(set
            .iter()
            .filter_map(|id| s.node(*id))
            .flat_map(|n| &n.out)
            .filter(|a| set.contains(&a.node))
            .filter_map(|a| rel(&s, a.rel))
            .collect())
    }

    pub fn schema(&self) -> Result<Schema> {
        let s = self.read()?;
        let named = |it: &mut dyn Iterator<Item = (u32, usize)>| {
            let mut v: Vec<_> = it.map(|(l, n)| (s.name(l).to_string(), n)).collect();
            v.sort();
            v
        };
        Ok(Schema {
            node_count: s.node_count(),
            relationship_count: s.rel_count(),
            labels: named(&mut s.label_counts()),
            relationship_types: named(&mut s.type_counts()),
            indexes: indexes(&s),
            file_size: s.log().map_or(0, |l| l.len()),
        })
    }

    /// Path of the database file; `None` in memory.
    pub fn path(&self) -> Result<Option<std::path::PathBuf>> {
        Ok(self.read()?.log().map(|l| l.path().to_owned()))
    }

    /// Rewrites the file without the space left by updates and deletions, like SQLite's VACUUM.
    pub fn compact(&self) -> Result<()> {
        self.write()?.compact()
    }
}

/// Changes that are saved together or not at all. Dropping it without `commit` undoes everything.
pub struct Transaction<'db> {
    store: RwLockWriteGuard<'db, Store>,
    interrupts: &'db AtomicU64,
}

impl Transaction<'_> {
    /// Runs one statement. If it fails, only its own changes are undone and the transaction
    /// can continue.
    pub fn execute(&mut self, query: &str) -> Result<QueryResult> {
        self.execute_with(query, Params::new())
    }
    pub fn execute_with(&mut self, query: &str, params: Params) -> Result<QueryResult> {
        let start = Instant::now();
        let mut r = self.run(&parse(query)?, &params)?;
        r.elapsed = start.elapsed();
        Ok(r)
    }

    fn run(&mut self, s: &Statement, params: &Params) -> Result<QueryResult> {
        let save: Savepoint = self.store.savepoint();
        let access = if is_write(s) { Access::Write(&mut self.store) } else { Access::Read(&self.store) };
        let r = run(s, access, params, self.interrupts);
        if r.is_err() {
            self.store.rollback_to(save);
        }
        r
    }

    pub fn commit(mut self) -> Result<()> {
        self.store.commit()
    }
    pub fn rollback(self) {}

    fn intern_props(&mut self, props: &[(&str, Value)]) -> Props {
        props.iter().map(|(k, v)| (self.store.intern(k), v.clone())).collect()
    }

    /// Creates a node directly, without going through a query.
    pub fn create_node(&mut self, labels: &[&str], props: &[(&str, Value)]) -> Result<NodeId> {
        let labels = labels.iter().map(|l| self.store.intern(l)).collect();
        let props = self.intern_props(props);
        self.store.create_node(labels, props)
    }
    pub fn create_rel(&mut self, from: NodeId, rel_type: &str, to: NodeId, props: &[(&str, Value)]) -> Result<RelId> {
        let ty = self.store.intern(rel_type);
        let props = self.intern_props(props);
        self.store.create_rel(from, ty, to, props)
    }
    /// Setting `Value::Null` removes the property.
    pub fn set_node_prop(&mut self, id: NodeId, key: &str, value: impl Into<Value>) -> Result<()> {
        let key = self.store.intern(key);
        self.store.set_prop(Entity::Node(id), key, value.into()).map(drop)
    }
    pub fn set_rel_prop(&mut self, id: RelId, key: &str, value: impl Into<Value>) -> Result<()> {
        let key = self.store.intern(key);
        self.store.set_prop(Entity::Rel(id), key, value.into()).map(drop)
    }
    pub fn add_label(&mut self, id: NodeId, label: &str) -> Result<()> {
        let label = self.store.intern(label);
        self.store.set_label(id, label, true).map(drop)
    }
    pub fn remove_label(&mut self, id: NodeId, label: &str) -> Result<()> {
        let label = self.store.intern(label);
        self.store.set_label(id, label, false).map(drop)
    }
    /// Deletes a node together with its relationships. Returns false if it did not exist.
    pub fn delete_node(&mut self, id: NodeId) -> Result<bool> {
        Ok(self.store.delete_node(id, true)?.is_some())
    }
    pub fn delete_rel(&mut self, id: RelId) -> Result<bool> {
        Ok(self.store.delete_rel(id))
    }
    pub fn node(&self, id: NodeId) -> Option<Node> {
        node(&self.store, id)
    }
    pub fn rel(&self, id: RelId) -> Option<Relationship> {
        rel(&self.store, id)
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        // After a successful commit there is nothing left to undo.
        self.store.rollback();
    }
}

fn is_write(s: &Statement) -> bool {
    match s {
        Statement::Query(q) => q.clauses.iter().any(|c| c.is_write()),
        Statement::ShowIndexes => false,
        Statement::CreateIndex { .. } | Statement::DropIndex { .. } => true,
    }
}

fn run(s: &Statement, access: Access, params: &Params, interrupts: &AtomicU64) -> Result<QueryResult> {
    match (s, access) {
        (Statement::Query(q), access) => exec::run(q, access, params, interrupts),
        (Statement::ShowIndexes, access) => {
            let store = match &access {
                Access::Read(s) => *s,
                Access::Write(s) => &**s,
            };
            let rows = indexes(store)
                .into_iter()
                .map(|i| vec![i.name.into(), i.label.into(), i.key.into(), i.unique.into()])
                .collect();
            let columns = ["name", "label", "property", "unique"].map(String::from).to_vec();
            Ok(QueryResult { columns, rows, ..Default::default() })
        }
        (Statement::CreateIndex { name, label, key, unique, if_not_exists }, Access::Write(store)) => {
            let mut r = QueryResult::default();
            let (l, k) = (store.intern(label), store.intern(key));
            let kind = if *unique { "unique" } else { "index" };
            let name = name.clone().unwrap_or_else(|| format!("{kind}_{label}_{key}"));
            let exists = store.index(l, k).is_some() || store.indexes().iter().any(|i| i.name == name);
            if !(*if_not_exists && exists) {
                store.create_index(name, l, k, *unique)?;
                r.counters.indexes_added = 1;
            }
            Ok(r)
        }
        (Statement::DropIndex { name, if_exists }, Access::Write(store)) => {
            let mut r = QueryResult::default();
            if store.drop_index(name) {
                r.counters.indexes_removed = 1;
            } else if !if_exists {
                return query_err(format!("There is no index named {name}"));
            }
            Ok(r)
        }
        (_, Access::Read(_)) => unreachable!("writing statements get write access"),
    }
}

fn indexes(s: &Store) -> Vec<IndexInfo> {
    let mut v: Vec<_> = s
        .indexes()
        .iter()
        .map(|i| IndexInfo {
            name: i.name.clone(),
            label: s.name(i.label).to_string(),
            key: s.name(i.key).to_string(),
            unique: i.unique,
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

fn named_props(s: &Store, props: &Props) -> BTreeMap<Arc<str>, Value> {
    props.iter().map(|(k, v)| (s.name(*k).clone(), v.clone())).collect()
}
fn node(s: &Store, id: NodeId) -> Option<Node> {
    let n = s.node(id)?;
    let labels = n.labels.iter().map(|l| s.name(*l).clone()).collect();
    Some(Node { id, labels, props: named_props(s, &n.props) })
}
fn rel(s: &Store, id: RelId) -> Option<Relationship> {
    let r = s.rel(id)?;
    Some(Relationship { id, rel_type: s.name(r.ty).clone(), from: r.from, to: r.to, props: named_props(s, &r.props) })
}
