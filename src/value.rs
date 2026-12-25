use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RelId(pub u64);

/// A path through the graph; `nodes.len() == rels.len() + 1`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Path {
    pub nodes: Vec<NodeId>,
    pub rels: Vec<RelId>,
}

/// Any value a query can produce. Cloning is cheap: larger payloads are shared.
///
/// `==`, `Ord` and `Hash` follow Cypher's *ordering* semantics (`1 == 1.0`, `Null == Null`),
/// which is what grouping and sorting need. The three-valued `=` operator lives in `equals`.
#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    List(Arc<Vec<Value>>),
    Map(Arc<BTreeMap<Arc<str>, Value>>),
    /// Look the contents up with `QueryResult::node` or `Database::node`.
    Node(NodeId),
    /// Look the contents up with `QueryResult::rel` or `Database::rel`.
    Rel(RelId),
    Path(Arc<Path>),
}

impl Value {
    pub fn list(v: Vec<Value>) -> Value {
        Value::List(Arc::new(v))
    }
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
    pub fn as_i64(&self) -> Option<i64> {
        if let Value::Int(i) = self { Some(*i) } else { None }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        if let Value::String(s) = self { Some(s) } else { None }
    }
    pub fn as_bool(&self) -> Option<bool> {
        if let Value::Bool(b) = self { Some(*b) } else { None }
    }
    pub fn as_node(&self) -> Option<NodeId> {
        if let Value::Node(n) = self { Some(*n) } else { None }
    }
    pub fn as_rel(&self) -> Option<RelId> {
        if let Value::Rel(r) = self { Some(*r) } else { None }
    }
    pub fn as_list(&self) -> Option<&[Value]> {
        if let Value::List(l) = self { Some(l) } else { None }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "Null",
            Value::Bool(_) => "Boolean",
            Value::Int(_) => "Integer",
            Value::Float(_) => "Float",
            Value::String(_) => "String",
            Value::List(_) => "List",
            Value::Map(_) => "Map",
            Value::Node(_) => "Node",
            Value::Rel(_) => "Relationship",
            Value::Path(_) => "Path",
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Value::Map(_) => 0,
            Value::Node(_) => 1,
            Value::Rel(_) => 2,
            Value::List(_) => 3,
            Value::Path(_) => 4,
            Value::String(_) => 5,
            Value::Bool(_) => 6,
            Value::Int(_) | Value::Float(_) => 7,
            Value::Null => 8,
        }
    }

    /// Cypher `=`: `None` means null (unknown).
    pub(crate) fn equals(&self, other: &Value) -> Option<bool> {
        use Value::*;
        match (self, other) {
            (Null, _) | (_, Null) => None,
            (Float(a), Float(b)) => Some(a == b),
            (Int(_), Float(f)) | (Float(f), Int(_)) if f.is_nan() => Some(false),
            (List(a), List(b)) => {
                if a.len() != b.len() {
                    return Some(false);
                }
                all3(a.iter().zip(b.iter()).map(|(x, y)| x.equals(y)))
            }
            (Map(a), Map(b)) => {
                if a.len() != b.len() || !a.keys().eq(b.keys()) {
                    return Some(false);
                }
                all3(a.values().zip(b.values()).map(|(x, y)| x.equals(y)))
            }
            _ => Some(self.cmp(other) == Ordering::Equal),
        }
    }

    /// Cypher `<`, `>` and friends: only defined within one type family.
    pub(crate) fn compare(&self, other: &Value) -> Option<Ordering> {
        use Value::*;
        match (self, other) {
            (Int(_) | Float(_), Int(_) | Float(_)) => {
                let nan = |v: &Value| matches!(v, Float(f) if f.is_nan());
                if nan(self) || nan(other) { None } else { Some(self.cmp(other)) }
            }
            (String(_), String(_)) | (Bool(_), Bool(_)) => Some(self.cmp(other)),
            _ => None,
        }
    }
}

fn all3(items: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    let mut unknown = false;
    for i in items {
        match i {
            Some(false) => return Some(false),
            None => unknown = true,
            Some(true) => {}
        }
    }
    if unknown { None } else { Some(true) }
}

fn cmp_float(a: f64, b: f64) -> Ordering {
    // NaN sorts after every other number and equals itself.
    a.partial_cmp(&b).unwrap_or_else(|| a.is_nan().cmp(&b.is_nan()))
}

/// Exact comparison, without rounding large integers through f64.
fn cmp_int_float(i: i64, f: f64) -> Ordering {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if f.is_nan() || f >= LIMIT {
        Ordering::Less
    } else if f < -LIMIT {
        Ordering::Greater
    } else {
        let whole = f.trunc();
        i.cmp(&(whole as i64)).then(cmp_float(0.0, f - whole))
    }
}

impl Ord for Value {
    fn cmp(&self, other: &Self) -> Ordering {
        use Value::*;
        match (self, other) {
            (Null, Null) => Ordering::Equal,
            (Bool(a), Bool(b)) => a.cmp(b),
            (Int(a), Int(b)) => a.cmp(b),
            (Float(a), Float(b)) => cmp_float(*a, *b),
            (Int(a), Float(b)) => cmp_int_float(*a, *b),
            (Float(a), Int(b)) => cmp_int_float(*b, *a).reverse(),
            (String(a), String(b)) => a.cmp(b),
            (List(a), List(b)) => a.cmp(b),
            (Map(a), Map(b)) => a.cmp(b),
            (Node(a), Node(b)) => a.cmp(b),
            (Rel(a), Rel(b)) => a.cmp(b),
            (Path(a), Path(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }
}
impl PartialOrd for Value {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Value {}

impl Hash for Value {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.rank().hash(h);
        match self {
            Value::Null => {}
            Value::Bool(b) => b.hash(h),
            Value::Int(i) => i.hash(h),
            Value::Float(f) => {
                // Must agree with Int for equal numbers.
                let i = *f as i64;
                if cmp_int_float(i, *f) == Ordering::Equal {
                    i.hash(h)
                } else if f.is_nan() {
                    f64::NAN.to_bits().hash(h)
                } else {
                    f.to_bits().hash(h)
                }
            }
            Value::String(s) => s.hash(h),
            Value::List(l) => l.hash(h),
            Value::Map(m) => m.hash(h),
            Value::Node(n) => n.hash(h),
            Value::Rel(r) => r.hash(h),
            Value::Path(p) => p.hash(h),
        }
    }
}

pub(crate) fn write_quoted(f: &mut impl fmt::Write, s: &str) -> fmt::Result {
    f.write_char('\'')?;
    for c in s.chars() {
        match c {
            '\'' => f.write_str("\\'")?,
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            '\r' => f.write_str("\\r")?,
            '\t' => f.write_str("\\t")?,
            c => f.write_char(c)?,
        }
    }
    f.write_char('\'')
}

/// Formats as a Cypher literal where one exists.
impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => f.write_str("null"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Int(i) => write!(f, "{i}"),
            Value::Float(x) => write!(f, "{x:?}"),
            Value::String(s) => write_quoted(f, s),
            Value::List(l) => {
                f.write_str("[")?;
                for (i, v) in l.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{v}")?;
                }
                f.write_str("]")
            }
            Value::Map(m) => {
                f.write_str("{")?;
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{}: {v}", quote_name(k))?;
                }
                f.write_str("}")
            }
            Value::Node(n) => write!(f, "(#{})", n.0),
            Value::Rel(r) => write!(f, "[#{}]", r.0),
            Value::Path(p) => {
                write!(f, "(#{})", p.nodes[0].0)?;
                for (r, n) in p.rels.iter().zip(&p.nodes[1..]) {
                    write!(f, "-[#{}]-(#{})", r.0, n.0)?;
                }
                Ok(())
            }
        }
    }
}

/// Quotes a label, relationship type or property key with backticks when needed.
pub fn quote_name(name: &str) -> String {
    let plain = name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    if plain { name.to_owned() } else { format!("`{}`", name.replace('`', "``")) }
}

macro_rules! from {
    ($($t:ty => |$v:ident| $e:expr),* $(,)?) => {
        $(impl From<$t> for Value { fn from($v: $t) -> Value { $e } })*
    };
}
from! {
    bool => |v| Value::Bool(v),
    i64 => |v| Value::Int(v),
    i32 => |v| Value::Int(v.into()),
    u32 => |v| Value::Int(v.into()),
    f64 => |v| Value::Float(v),
    &str => |v| Value::String(v.into()),
    String => |v| Value::String(v.into()),
    Arc<str> => |v| Value::String(v),
    NodeId => |v| Value::Node(v),
    RelId => |v| Value::Rel(v),
}
impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(v: Vec<T>) -> Value {
        Value::list(v.into_iter().map(Into::into).collect())
    }
}
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(v: Option<T>) -> Value {
        v.map_or(Value::Null, Into::into)
    }
}

/// Query parameters, usually built with the [`params!`](crate::params) macro.
pub type Params = HashMap<String, Value>;

/// ```
/// let p = rsgraph::params! { "name" => "Ada", "born" => 1815 };
/// assert_eq!(p.len(), 2);
/// ```
#[macro_export]
macro_rules! params {
    ($($k:expr => $v:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut p = $crate::Params::new();
        $(p.insert(::std::string::String::from($k), $crate::Value::from($v));)*
        p
    }};
}

/// FxHash: much faster than SipHash for the short keys used here. Keys come from the
/// application's own data, so collision-flooding resistance is not needed.
#[derive(Default)]
pub(crate) struct Fx(u64);
impl Fx {
    #[inline]
    fn add(&mut self, w: u64) {
        self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}
impl Hasher for Fx {
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rest) = bytes.as_chunks::<8>();
        for c in chunks {
            self.add(u64::from_le_bytes(*c));
        }
        for &b in rest {
            self.add(b.into());
        }
    }
    fn write_u8(&mut self, i: u8) {
        self.add(i.into())
    }
    fn write_u32(&mut self, i: u32) {
        self.add(i.into())
    }
    fn write_u64(&mut self, i: u64) {
        self.add(i)
    }
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64)
    }
    fn finish(&self) -> u64 {
        // The table uses the top bits and the low bits; mix them.
        self.0 ^ (self.0 >> 32)
    }
}
pub(crate) type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;
pub(crate) type FxSet<K> = std::collections::HashSet<K, BuildHasherDefault<Fx>>;
