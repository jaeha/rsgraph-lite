//! The in-memory graph, its indexes, and the undo/redo journal that makes changes transactional.

use crate::error::{Error, Result, query_err};
use crate::log::{Decoder, LogFile, Op, encode_node, encode_rel};
use crate::value::{FxMap, NodeId, RelId, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

/// Interned label, relationship type or property key.
pub(crate) type Sym = u32;
/// Entities have few properties, so a flat list beats a map in both size and speed.
pub(crate) type Props = Vec<(Sym, Value)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Entity {
    Node(NodeId),
    Rel(RelId),
}

/// Adjacency entry: carries the type and far node so traversal skips the relationship record.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Adj {
    pub rel: RelId,
    pub node: NodeId,
    pub ty: Sym,
}

#[derive(Debug, Default)]
pub(crate) struct NodeRec {
    pub labels: Vec<Sym>,
    pub props: Props,
    pub out: Vec<Adj>,
    pub inc: Vec<Adj>,
}

#[derive(Debug)]
pub(crate) struct RelRec {
    pub ty: Sym,
    pub from: NodeId,
    pub to: NodeId,
    pub props: Props,
}

#[derive(Debug)]
pub(crate) struct Index {
    pub name: String,
    pub label: Sym,
    pub key: Sym,
    pub unique: bool,
    entries: BTreeSet<(Value, NodeId)>,
}

impl Index {
    pub fn lookup(&self, v: &Value) -> impl Iterator<Item = NodeId> + '_ {
        self.entries
            .range((v.clone(), NodeId(0))..=(v.clone(), NodeId(u64::MAX)))
            .map(|(_, n)| *n)
    }
}

enum Undo {
    CreatedNode(NodeId),
    CreatedRel(RelId),
    DeletedNode(NodeId, NodeRec),
    DeletedRel(RelId, RelRec),
    Prop(Entity, Sym, Option<Value>),
    Label(NodeId, Sym, bool),
    CreatedIndex,
    DroppedIndex(usize, Index),
}

/// Position in the journal that can be rolled back to.
#[derive(Clone, Copy)]
pub(crate) struct Savepoint {
    undo: usize,
    redo: usize,
}

pub(crate) fn prop(props: &Props, key: Sym) -> Option<&Value> {
    props.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
}

#[derive(Default)]
pub(crate) struct Store {
    // Indexed by id; ids are dense and never reused once committed.
    nodes: Vec<Option<NodeRec>>,
    rels: Vec<Option<RelRec>>,
    node_count: usize,
    rel_count: usize,
    symbols: Vec<Arc<str>>,
    symbol_ids: FxMap<Arc<str>, Sym>,
    /// How many symbols the file already knows about.
    saved_symbols: usize,
    by_label: FxMap<Sym, BTreeSet<NodeId>>,
    by_type: FxMap<Sym, usize>,
    indexes: Vec<Index>,
    undo: Vec<Undo>,
    redo: Vec<u8>,
    log: Option<LogFile>,
}

impl Store {
    pub fn open(path: &Path, sync: bool) -> Result<Store> {
        let mut s = Store::default();
        let log = LogFile::open(path, sync, |payload| {
            let mut d = Decoder(payload);
            while let Some(op) = d.next()? {
                s.replay(op)?;
            }
            Ok(())
        })?;
        s.saved_symbols = s.symbols.len();
        s.log = Some(log);
        Ok(s)
    }

    fn replay(&mut self, op: Op) -> std::result::Result<(), String> {
        let known = |s: &Store, sym: Sym| {
            if (sym as usize) < s.symbols.len() { Ok(()) } else { Err("undefined symbol".to_string()) }
        };
        let missing = || "record refers to a missing entity".to_string();
        match op {
            Op::Symbol(s) => {
                if self.symbol_ids.contains_key(s.as_str()) {
                    return Err("duplicate symbol".into());
                }
                self.intern(&s);
            }
            Op::Counters { nodes, rels } => {
                let grow = |now: usize, to: u64| usize::try_from(to).ok().filter(|&n| n >= now);
                let n = grow(self.nodes.len(), nodes).ok_or("bad counters")?;
                let r = grow(self.rels.len(), rels).ok_or("bad counters")?;
                self.nodes.try_reserve(n - self.nodes.len()).map_err(|e| e.to_string())?;
                self.rels.try_reserve(r - self.rels.len()).map_err(|e| e.to_string())?;
                self.nodes.resize_with(n, || None);
                self.rels.resize_with(r, || None);
            }
            Op::CreateNode { id, labels, props } => {
                labels.iter().chain(props.iter().map(|(k, _)| k)).try_for_each(|s| known(self, *s))?;
                if id.0 > self.nodes.len() as u64 || self.node(id).is_some() {
                    return Err("bad node id".into());
                }
                self.insert_node(id, NodeRec { labels, props, ..Default::default() });
            }
            Op::CreateRel { id, ty, from, to, props } => {
                std::iter::once(&ty).chain(props.iter().map(|(k, _)| k)).try_for_each(|s| known(self, *s))?;
                if id.0 > self.rels.len() as u64 || self.rel(id).is_some() {
                    return Err("bad relationship id".into());
                }
                if self.node(from).is_none() || self.node(to).is_none() {
                    return Err(missing());
                }
                self.insert_rel(id, RelRec { ty, from, to, props });
            }
            Op::DeleteNode(id) => {
                let n = self.node(id).ok_or_else(missing)?;
                if !n.out.is_empty() || !n.inc.is_empty() {
                    return Err("deleted node still has relationships".into());
                }
                self.take_node(id);
            }
            Op::DeleteRel(id) => {
                self.rel(id).ok_or_else(missing)?;
                self.take_rel(id);
            }
            Op::SetProp { entity, key, value } => {
                known(self, key)?;
                self.props(entity).ok_or_else(missing)?;
                self.put_prop(entity, key, Some(value).filter(|v| !v.is_null()));
            }
            Op::SetLabel { node, label, on } => {
                known(self, label)?;
                self.node(node).ok_or_else(missing)?;
                self.put_label(node, label, on);
            }
            Op::CreateIndex { name, label, key, unique } => {
                known(self, label)?;
                known(self, key)?;
                let index = self.build_index(name, label, key, unique);
                self.indexes.push(index);
            }
            Op::DropIndex(name) => {
                let i = self.indexes.iter().position(|i| i.name == name).ok_or_else(missing)?;
                self.indexes.remove(i);
            }
        }
        Ok(())
    }

    // ---- reading ----

    #[inline]
    pub fn node(&self, id: NodeId) -> Option<&NodeRec> {
        self.nodes.get(id.0 as usize)?.as_ref()
    }
    #[inline]
    pub fn rel(&self, id: RelId) -> Option<&RelRec> {
        self.rels.get(id.0 as usize)?.as_ref()
    }
    pub fn props(&self, e: Entity) -> Option<&Props> {
        match e {
            Entity::Node(n) => self.node(n).map(|n| &n.props),
            Entity::Rel(r) => self.rel(r).map(|r| &r.props),
        }
    }
    pub fn node_ids(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.nodes.iter().enumerate().filter(|(_, n)| n.is_some()).map(|(i, _)| NodeId(i as u64))
    }
    pub fn node_count(&self) -> usize {
        self.node_count
    }
    pub fn rel_count(&self) -> usize {
        self.rel_count
    }
    pub fn with_label(&self, label: Sym) -> Option<&BTreeSet<NodeId>> {
        self.by_label.get(&label)
    }
    pub fn label_counts(&self) -> impl Iterator<Item = (Sym, usize)> + '_ {
        self.by_label.iter().map(|(l, s)| (*l, s.len())).filter(|(_, n)| *n > 0)
    }
    pub fn type_counts(&self) -> impl Iterator<Item = (Sym, usize)> + '_ {
        self.by_type.iter().map(|(t, n)| (*t, *n)).filter(|(_, n)| *n > 0)
    }
    pub fn name(&self, s: Sym) -> &Arc<str> {
        &self.symbols[s as usize]
    }
    pub fn symbol(&self, name: &str) -> Option<Sym> {
        self.symbol_ids.get(name).copied()
    }
    pub fn indexes(&self) -> &[Index] {
        &self.indexes
    }
    pub fn index(&self, label: Sym, key: Sym) -> Option<&Index> {
        self.indexes.iter().find(|i| i.label == label && i.key == key)
    }
    pub fn log(&self) -> Option<&LogFile> {
        self.log.as_ref()
    }

    // ---- raw changes: used by transactions, undo and replay alike ----

    fn insert_node(&mut self, id: NodeId, rec: NodeRec) {
        for l in &rec.labels {
            self.by_label.entry(*l).or_default().insert(id);
        }
        for i in self.indexes.iter_mut().filter(|i| rec.labels.contains(&i.label)) {
            if let Some(v) = prop(&rec.props, i.key) {
                i.entries.insert((v.clone(), id));
            }
        }
        let slot = id.0 as usize;
        if slot == self.nodes.len() {
            self.nodes.push(Some(rec));
        } else {
            self.nodes[slot] = Some(rec);
        }
        self.node_count += 1;
    }

    fn take_node(&mut self, id: NodeId) -> NodeRec {
        let rec = self.nodes[id.0 as usize].take().expect("node exists");
        for l in &rec.labels {
            if let Some(s) = self.by_label.get_mut(l) {
                s.remove(&id);
            }
        }
        for i in self.indexes.iter_mut().filter(|i| rec.labels.contains(&i.label)) {
            if let Some(v) = prop(&rec.props, i.key) {
                i.entries.remove(&(v.clone(), id));
            }
        }
        self.node_count -= 1;
        rec
    }

    fn node_mut(&mut self, id: NodeId) -> &mut NodeRec {
        self.nodes[id.0 as usize].as_mut().expect("node exists")
    }

    fn insert_rel(&mut self, id: RelId, rec: RelRec) {
        let RelRec { ty, from, to, .. } = rec;
        self.node_mut(from).out.push(Adj { rel: id, node: to, ty });
        self.node_mut(to).inc.push(Adj { rel: id, node: from, ty });
        *self.by_type.entry(ty).or_default() += 1;
        let slot = id.0 as usize;
        if slot == self.rels.len() {
            self.rels.push(Some(rec));
        } else {
            self.rels[slot] = Some(rec);
        }
        self.rel_count += 1;
    }

    fn take_rel(&mut self, id: RelId) -> RelRec {
        let rec = self.rels[id.0 as usize].take().expect("relationship exists");
        // Search from the end: detaching a hub deletes newest-first, making each removal O(1) there.
        fn drop_adj(list: &mut Vec<Adj>, id: RelId) {
            if let Some(i) = list.iter().rposition(|a| a.rel == id) {
                list.swap_remove(i);
            }
        }
        drop_adj(&mut self.node_mut(rec.from).out, id);
        drop_adj(&mut self.node_mut(rec.to).inc, id);
        if let Some(n) = self.by_type.get_mut(&rec.ty) {
            *n -= 1;
        }
        self.rel_count -= 1;
        rec
    }

    fn put_prop(&mut self, e: Entity, key: Sym, value: Option<Value>) -> Option<Value> {
        let props = match e {
            Entity::Node(n) => &mut self.nodes[n.0 as usize].as_mut().expect("node exists").props,
            Entity::Rel(r) => &mut self.rels[r.0 as usize].as_mut().expect("relationship exists").props,
        };
        let at = props.iter().position(|(k, _)| *k == key);
        let old = match (at, value.clone()) {
            (Some(i), Some(v)) => Some(std::mem::replace(&mut props[i].1, v)),
            (Some(i), None) => Some(props.remove(i).1),
            (None, Some(v)) => {
                props.push((key, v));
                None
            }
            (None, None) => None,
        };
        if let Entity::Node(n) = e {
            let labels = &self.nodes[n.0 as usize].as_ref().expect("node exists").labels;
            for i in self.indexes.iter_mut().filter(|i| i.key == key && labels.contains(&i.label)) {
                if let Some(v) = &old {
                    i.entries.remove(&(v.clone(), n));
                }
                if let Some(v) = &value {
                    i.entries.insert((v.clone(), n));
                }
            }
        }
        old
    }

    /// Returns whether anything changed.
    fn put_label(&mut self, id: NodeId, label: Sym, on: bool) -> bool {
        let rec = self.nodes[id.0 as usize].as_mut().expect("node exists");
        let at = rec.labels.iter().position(|l| *l == label);
        let set = self.by_label.entry(label).or_default();
        match (at, on) {
            (None, true) => {
                rec.labels.push(label);
                set.insert(id);
            }
            (Some(i), false) => {
                rec.labels.remove(i);
                set.remove(&id);
            }
            _ => return false,
        }
        for i in self.indexes.iter_mut().filter(|i| i.label == label) {
            if let Some(v) = prop(&rec.props, i.key) {
                if on {
                    i.entries.insert((v.clone(), id));
                } else {
                    i.entries.remove(&(v.clone(), id));
                }
            }
        }
        true
    }

    fn build_index(&self, name: String, label: Sym, key: Sym, unique: bool) -> Index {
        let entries = self
            .with_label(label)
            .into_iter()
            .flatten()
            .filter_map(|id| Some((prop(&self.node(*id)?.props, key)?.clone(), *id)))
            .collect();
        Index { name, label, key, unique, entries }
    }

    // ---- transactional changes ----

    pub fn intern(&mut self, name: &str) -> Sym {
        if let Some(s) = self.symbol(name) {
            return s;
        }
        let id = Sym::try_from(self.symbols.len()).expect("fewer than 2^32 distinct names");
        let name: Arc<str> = name.into();
        self.symbols.push(name.clone());
        self.symbol_ids.insert(name, id);
        id
    }

    fn check_unique(&self, id: Option<NodeId>, label: Sym, key: Sym, value: &Value) -> Result<()> {
        if let Some(i) = self.index(label, key).filter(|i| i.unique)
            && i.lookup(value).any(|n| Some(n) != id)
        {
            return Err(Error::Constraint(format!(
                "A node with label {} and {} = {value} already exists",
                self.name(label),
                self.name(key)
            )));
        }
        Ok(())
    }

    pub fn create_node(&mut self, mut labels: Vec<Sym>, props: Props) -> Result<NodeId> {
        let mut seen = Vec::with_capacity(labels.len());
        labels.retain(|l| !seen.contains(l) && { seen.push(*l); true });
        let props = storable_props(props)?;
        for l in &labels {
            for (k, v) in &props {
                self.check_unique(None, *l, *k, v)?;
            }
        }
        let id = NodeId(self.nodes.len() as u64);
        encode_node(&mut self.redo, id, &labels, &props);
        self.insert_node(id, NodeRec { labels, props, ..Default::default() });
        self.undo.push(Undo::CreatedNode(id));
        Ok(id)
    }

    pub fn create_rel(&mut self, from: NodeId, ty: Sym, to: NodeId, props: Props) -> Result<RelId> {
        if self.node(from).is_none() || self.node(to).is_none() {
            return query_err("Cannot create a relationship: an end node does not exist");
        }
        let props = storable_props(props)?;
        let id = RelId(self.rels.len() as u64);
        encode_rel(&mut self.redo, id, ty, from, to, &props);
        self.insert_rel(id, RelRec { ty, from, to, props });
        self.undo.push(Undo::CreatedRel(id));
        Ok(id)
    }

    /// Setting null removes the property. Returns whether anything changed.
    pub fn set_prop(&mut self, entity: Entity, key: Sym, value: Value) -> Result<bool> {
        check_storable(&value)?;
        let Some(props) = self.props(entity) else {
            return query_err("Cannot set a property: the entity does not exist");
        };
        if value.is_null() && prop(props, key).is_none() {
            return Ok(false);
        }
        if let Entity::Node(n) = entity {
            for l in &self.node(n).expect("checked above").labels {
                self.check_unique(Some(n), *l, key, &value)?;
            }
        }
        let old = self.put_prop(entity, key, Some(value.clone()).filter(|v| !v.is_null()));
        Op::SetProp { entity, key, value }.encode(&mut self.redo);
        self.undo.push(Undo::Prop(entity, key, old));
        Ok(true)
    }

    pub fn set_label(&mut self, node: NodeId, label: Sym, on: bool) -> Result<bool> {
        let Some(rec) = self.node(node) else {
            return query_err("Cannot change labels: the node does not exist");
        };
        if on {
            for (k, v) in &rec.props {
                self.check_unique(Some(node), label, *k, v)?;
            }
        }
        let changed = self.put_label(node, label, on);
        if changed {
            Op::SetLabel { node, label, on }.encode(&mut self.redo);
            self.undo.push(Undo::Label(node, label, !on));
        }
        Ok(changed)
    }

    pub fn delete_rel(&mut self, id: RelId) -> bool {
        if self.rel(id).is_none() {
            return false;
        }
        let rec = self.take_rel(id);
        Op::DeleteRel(id).encode(&mut self.redo);
        self.undo.push(Undo::DeletedRel(id, rec));
        true
    }

    /// Returns the number of relationships removed with the node, or `None` if it was already gone.
    pub fn delete_node(&mut self, id: NodeId, detach: bool) -> Result<Option<usize>> {
        let Some(rec) = self.node(id) else { return Ok(None) };
        let connected = !rec.out.is_empty() || !rec.inc.is_empty();
        if connected && !detach {
            return query_err(format!(
                "Cannot delete node {} because it still has relationships; use DETACH DELETE",
                id.0
            ));
        }
        let rels: Vec<RelId> = rec.out.iter().rev().chain(rec.inc.iter().rev()).map(|a| a.rel).collect();
        // A self-loop is listed twice; the second delete is a no-op.
        let removed = rels.into_iter().filter(|r| self.delete_rel(*r)).count();
        let rec = self.take_node(id);
        Op::DeleteNode(id).encode(&mut self.redo);
        self.undo.push(Undo::DeletedNode(id, rec));
        Ok(Some(removed))
    }

    pub fn create_index(&mut self, name: String, label: Sym, key: Sym, unique: bool) -> Result<()> {
        if self.indexes.iter().any(|i| i.name == name) {
            return query_err(format!("An index named {name} already exists"));
        }
        if self.index(label, key).is_some() {
            return query_err(format!(
                "An index on {}.{} already exists",
                self.name(label),
                self.name(key)
            ));
        }
        let index = self.build_index(name.clone(), label, key, unique);
        if unique
            && let Some((a, _)) = index.entries.iter().zip(index.entries.iter().skip(1)).find(|(a, b)| a.0 == b.0)
        {
            return Err(Error::Constraint(format!(
                "Cannot create the constraint: several {} nodes have {} = {}",
                self.name(label),
                self.name(key),
                a.0
            )));
        }
        self.indexes.push(index);
        Op::CreateIndex { name, label, key, unique }.encode(&mut self.redo);
        self.undo.push(Undo::CreatedIndex);
        Ok(())
    }

    pub fn drop_index(&mut self, name: &str) -> bool {
        let Some(at) = self.indexes.iter().position(|i| i.name == name) else { return false };
        let index = self.indexes.remove(at);
        Op::DropIndex(name.into()).encode(&mut self.redo);
        self.undo.push(Undo::DroppedIndex(at, index));
        true
    }

    pub fn savepoint(&self) -> Savepoint {
        Savepoint { undo: self.undo.len(), redo: self.redo.len() }
    }

    pub fn rollback_to(&mut self, s: Savepoint) {
        while self.undo.len() > s.undo {
            match self.undo.pop().expect("length checked") {
                Undo::CreatedNode(id) => {
                    self.take_node(id);
                    self.nodes.pop();
                }
                Undo::CreatedRel(id) => {
                    self.take_rel(id);
                    self.rels.pop();
                }
                Undo::DeletedNode(id, rec) => self.insert_node(id, rec),
                Undo::DeletedRel(id, rec) => self.insert_rel(id, rec),
                Undo::Prop(e, key, old) => {
                    self.put_prop(e, key, old);
                }
                Undo::Label(id, label, on) => {
                    self.put_label(id, label, on);
                }
                Undo::CreatedIndex => {
                    self.indexes.pop();
                }
                Undo::DroppedIndex(at, index) => self.indexes.insert(at, index),
            }
        }
        self.redo.truncate(s.redo);
    }

    pub fn rollback(&mut self) {
        self.rollback_to(Savepoint { undo: 0, redo: 0 });
    }

    pub fn commit(&mut self) -> Result<()> {
        if self.redo.is_empty() {
            return Ok(());
        }
        if let Some(log) = &mut self.log {
            let mut payload = Vec::with_capacity(self.redo.len() + 64);
            for s in &self.symbols[self.saved_symbols..] {
                Op::Symbol(s.to_string()).encode(&mut payload);
            }
            payload.append(&mut self.redo);
            if let Err(e) = log.append(&payload) {
                self.rollback();
                return Err(e);
            }
            self.saved_symbols = self.symbols.len();
        }
        self.undo.clear();
        self.redo.clear();
        Ok(())
    }

    /// Rewrites the file so it holds only live data.
    pub fn compact(&mut self) -> Result<()> {
        const CHUNK: usize = 16 << 20;
        let Some(mut log) = self.log.take() else { return Ok(()) };
        let result = log.replace(|emit| {
            let mut b = Vec::new();
            for s in &self.symbols {
                Op::Symbol(s.to_string()).encode(&mut b);
            }
            Op::Counters { nodes: self.nodes.len() as u64, rels: self.rels.len() as u64 }.encode(&mut b);
            for (i, n) in self.nodes.iter().enumerate() {
                if let Some(n) = n {
                    encode_node(&mut b, NodeId(i as u64), &n.labels, &n.props);
                }
                if b.len() >= CHUNK {
                    emit(&b)?;
                    b.clear();
                }
            }
            for (i, r) in self.rels.iter().enumerate() {
                if let Some(r) = r {
                    encode_rel(&mut b, RelId(i as u64), r.ty, r.from, r.to, &r.props);
                }
                if b.len() >= CHUNK {
                    emit(&b)?;
                    b.clear();
                }
            }
            for i in &self.indexes {
                Op::CreateIndex { name: i.name.clone(), label: i.label, key: i.key, unique: i.unique }
                    .encode(&mut b);
            }
            emit(&b)
        });
        self.log = Some(log);
        if result.is_ok() {
            self.saved_symbols = self.symbols.len();
        }
        result
    }
}

fn check_storable(v: &Value) -> Result<()> {
    let scalar = |v: &Value| matches!(v, Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::String(_));
    match v {
        Value::Null => Ok(()),
        Value::List(l) => match l.iter().find(|v| !scalar(v)) {
            Some(v) => query_err(format!("A list property cannot contain a {}", v.type_name())),
            None => Ok(()),
        },
        v if scalar(v) => Ok(()),
        v => query_err(format!("A {} cannot be stored as a property", v.type_name())),
    }
}

/// Drops nulls, keeps the last of duplicate keys, and rejects unsupported types.
fn storable_props(props: Props) -> Result<Props> {
    let mut out: Props = Vec::with_capacity(props.len());
    for (k, v) in props {
        check_storable(&v)?;
        out.retain(|(o, _)| *o != k);
        if !v.is_null() {
            out.push((k, v));
        }
    }
    Ok(out)
}
