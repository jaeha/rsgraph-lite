//! A small, fast embedded property-graph database: Neo4j's model and query language with
//! SQLite's deployment. One file, no server.
//!
//! ```
//! use rsgraph::{Database, params};
//!
//! let db = Database::open_in_memory(); // or Database::open("social.gd")?
//! db.execute("CREATE (:Person {name: 'Ada'})-[:KNOWS]->(:Person {name: 'Grace'})")?;
//! let r = db.execute_with(
//!     "MATCH (:Person {name: $name})-[:KNOWS]->(friend) RETURN friend.name AS name",
//!     params! { "name" => "Ada" },
//! )?;
//! assert_eq!(r.get(0, "name").and_then(|v| v.as_str()), Some("Grace"));
//! # Ok::<(), rsgraph::Error>(())
//! ```

mod cypher;
mod db;
mod error;
mod log;
mod store;
mod value;

pub use cypher::{TokenKind, highlight};
pub use db::{
    Counters, Database, IndexInfo, Node, Options, QueryResult, Relationship, Schema, Transaction,
};
pub use error::{Error, Result};
pub use value::{NodeId, Params, Path, RelId, Value, quote_name};

/// This release's version, shared by every crate in the workspace.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// When this version was released (ISO 8601). Update it with the version.
pub const RELEASE_DATE: &str = "2026-12-24";
pub const AUTHOR: &str = "Jaeha Lee";
