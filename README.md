# rsGraph

**Version 1.0.0** · released 24 December 2026 · by Jaeha Lee

A small, fast **embedded graph database**: Neo4j's property-graph model and Cypher query language, deployed like SQLite. A database is one file, and there is no server process. Use it in five ways:

- **`rsgraph-app`**: browse and edit the graph visually.
- **`rsgraph` command**: create a database, add nodes and relationships, import CSV or a JSON graph file, run Cypher.
- **`rsgraph-mcp` MCP server**: lets AI clients query and change a database.
- **Rust library**: `rsgraph::Database::open("app.gd")`.
- **C library**: `rsgraph.h` plus `librsgraph_c`, for Swift, Python, Go or anything else that can call C.

## Contents

| Path | What it is |
|---|---|
| `src/`, `tests/`, `examples/` | The `rsgraph` library, at the repository root: storage, transactions, Cypher. Depends only on `crc32fast`. |
| `tools/rsgraph-capi` | C interface (`include/rsgraph.h`), built as `.dylib` / `.a`. |
| `tools/rsgraph-app` | Desktop app (egui) styled after macOS. |
| `tools/rsgraph-cli` | The `rsgraph` command-line tool. |
| `tools/rsgraph-json` | JSON conversion of values and results, shared by the C library, the CLI and the MCP server. |
| `tools/rsgraph-mcp` | The `rsgraph-mcp` MCP server: `query` and `schema` tools for AI clients. |
| `build.sh` | Release build of everything, into `dist/`: `rsGraph.app`, both commands and the C library. `--package` adds a `.dmg`. |

## Requirements

- Rust 1.92 or later (`rustup update`).
- macOS 11 or later for the app as designed. The engine and C library are portable, and the app also builds on Linux and Windows (with fallback fonts and no native menu bar).

## The app

```sh
cargo run --release -p rsgraph-app                    # welcome screen
cargo run --release -p rsgraph-app -- my.gd      # open (or create) a file
./build.sh                                            # dist/: rsGraph.app, rsgraph, rsgraph-mcp, C library
./build.sh --package                                  # the same, plus dist/rsGraph-<version>.dmg
open dist/rsGraph.app
```

What you can do:

- **Create, open or try the sample.** The welcome screen has *Create New Database…*, *Open Existing Database…* and *Explore Sample Movies* (an in-memory movie graph), plus your recent files.
- **Query.** Type Cypher in the editor and press **⌘↩** or the blue ▶ button. Syntax errors are underlined where they occur. **⌘.** stops a running query.
- **View** results as a **Graph** (⌘1), **Table** (⌘2) or **Text** (⌘3) using the segmented control in the toolbar.
  - **Graph:** drag the background to pan, pinch or ⌘-scroll to zoom, drag nodes to pin them. **Double-click a node** to expand its neighbours. Right-click for *Expand / Hide / Delete*. **⌘0** zooms to fit.
  - **Table:** hover over a row to see full values.
- **Sidebar.** Lists labels, relationship types (with counts), indexes and recent queries. Click a label or type to show those nodes.
- **Inspector.** Click a node or relationship to see and edit it:
  - Edit a property and press Return or click away to save it.
  - Add properties and labels, and remove them.
  - **Connect…** creates a relationship: click the target node next, then name the type.
  - **Delete** asks for confirmation first.
- **New node:** **⇧⌘N** or the **+** button.
- **File ▸ Compact Database** rewrites the file without space left behind by updates and deletions.

Values you type are read as Cypher literals when they look like one (`42`, `3.5`, `true`, `[1, 2]`, `'quoted'`). Anything else is stored as text.

Light and dark mode follow the system. The app uses the system San Francisco fonts, read from `/System/Library/Fonts` at run time and never bundled.

## The `rsgraph` command

```sh
cargo install --path tools/rsgraph-cli        # or: cargo build --release → target/release/rsgraph
```

```sh
rsgraph create social.gd
rsgraph add-node social.gd Person name=Ada born=1815
rsgraph add-node social.gd Person:Scientist name=Grace zip='007'
rsgraph add-rel  social.gd Person:name=Ada KNOWS Person:name=Grace since=1840
rsgraph add-rel  social.gd '#0' ADMIRES '#1'          # nodes by id
rsgraph query    social.gd "MATCH (a)-[:KNOWS]->(b) RETURN a.name, b.name"
rsgraph query    social.gd "MATCH (n) RETURN n" --json
rsgraph query    social.gd < load.cypher              # a script, as one transaction
rsgraph query    social.gd                            # interactive shell
rsgraph schema   social.gd
```

- Values are typed: `42`, `3.5` and `true` are numbers and booleans, anything else is text. Quote a value to keep it as text (`zip='007'`).
- Only `create` makes a file, so a mistyped path is an error rather than a new, empty database.

**CSV import.** The first row names the properties. Write `name:string` (or `:int`, `:float`, `:bool`) to fix a column's type; otherwise each cell's type is guessed. Empty cells set nothing. Each import is one transaction, so a bad row saves nothing.

```sh
# people.csv: name,born,email
rsgraph import social.gd --nodes Person people.csv --key email

# knows.csv: from,to,since    (from and to hold the key values)
rsgraph import social.gd --rels KNOWS knows.csv --from Person.email --to Person.email
```

With `--key`, a row whose key matches an existing node updates it instead of adding another, so re-running an import is safe.

**JSON graph files.** `rsgraph import-json` loads a whole graph, with any number of labels and relationship types, from one file:

```sh
rsgraph import-json shop.gd graph.json
```

```json
{
  "nodes": [
    {"id": "c1", "labels": ["Customer"], "key": "email",
     "properties": {"email": "ada@example.com", "name": "Ada"}},
    {"id": "p1", "labels": ["Product"], "key": "sku",
     "properties": {"sku": "A-100", "price": 9.5, "tags": ["new"]}}
  ],
  "relationships": [
    {"type": "BOUGHT", "from": "c1", "to": "p1", "properties": {"qty": 2}}
  ]
}
```

| Field | Meaning |
|---|---|
| `nodes[].id` | Local to the file: a string or integer that relationships use to name their ends. Optional for nodes nothing points at. |
| `nodes[].labels` | List of labels. |
| `nodes[].key` | Optional. The property that identifies the node. A node with the same first label and key value is updated (properties set, labels added) instead of added again. |
| `relationships[].type`, `from`, `to` | The type and the `id`s of its two ends. |
| `properties` | On both: strings, numbers, booleans and lists of them. `null` sets nothing; objects are rejected. |

- A relationship of the same type between the same two nodes is updated rather than repeated. So a file whose nodes all have keys can be loaded again safely. Model repeated events, such as two purchases, as nodes (`:Order`).
- The file loads as one transaction, so a mistake anywhere saves nothing. Errors name the place, as in `relationships[3].to: no node has the id 'p9'`.
- Unknown fields are errors, so a misspelt `label` is not silently ignored.

**Building a graph from CSV with an AI.** Give an AI the CSV and this format, and ask it to write `graph.json`. It decides which columns are things (nodes), which are links between them (relationships), and what identifies each thing (`key`). It can also clean values as it goes: split names, normalise companies. Then load the file with `import-json`, after reading it if you like. Because the AI writes every node, this suits files of up to a few thousand rows. For larger, regular files, use `rsgraph import` above. `rsgraph help` prints the format too, so an AI with a shell can look it up itself.

## The MCP server (`rsgraph-mcp`)

`rsgraph-mcp` lets an AI client query and change one rsgraph file over the [Model Context Protocol](https://modelcontextprotocol.io), on standard input and output. It has two tools:

| Tool | What it does |
|---|---|
| `query` | Runs one Cypher statement, with optional `params`. Returns one object per row (at most 1000) and the changes it made. |
| `schema` | Node and relationship counts; each label and relationship type with its count and property names; the indexes. |

```sh
cargo install --path tools/rsgraph-mcp
rsgraph create ~/data/shop.gd                       # the file must exist

# Claude Code
claude mcp add shop -- rsgraph-mcp ~/data/shop.gd
```

For Claude Desktop, add the following to `claude_desktop_config.json`:

```json
{ "mcpServers": { "shop": { "command": "rsgraph-mcp", "args": ["/Users/you/data/shop.gd"] } } }
```

- Each `query` call is its own transaction, so a statement that fails changes nothing.
- Errors, including syntax errors with their position, come back as tool results that the model can read and correct.
- The server opens the file only while a tool runs. The app and `rsgraph` can use the file in between.

## The Rust library

The library is published on crates.io as [`rsgraph-lite`](https://crates.io/crates/rsgraph-lite). To add it to a project:

- Run `cargo add rsgraph-lite` in the project folder, or
- copy the line under **Install** on the crate's crates.io page into the `[dependencies]` section of your `Cargo.toml`.

The crates.io page also lists the released versions and links to the API documentation on docs.rs. The package is named `rsgraph-lite`, but code imports it as `rsgraph`:

```toml
[dependencies]
rsgraph-lite = "1.0"      # used in code as `rsgraph`
```

```rust
use rsgraph::{Database, params};

let db = Database::open("social.gd")?;          // or Database::open_in_memory()
db.execute("CREATE (:Person {name: 'Ada'})-[:KNOWS]->(:Person {name: 'Grace'})")?;

let r = db.execute_with(
    "MATCH (:Person {name: $name})-[:KNOWS]->(f) RETURN f.name AS friend",
    params! { "name" => "Ada" },
)?;
assert_eq!(r.get(0, "friend").and_then(|v| v.as_str()), Some("Grace"));

// Several statements and direct calls in one atomic transaction:
let mut tx = db.begin()?;
let paris = tx.create_node(&["City"], &[("name", "Paris".into())])?;
tx.execute("MATCH (c:City) SET c.visited = true")?;
tx.commit()?;                                         // dropping `tx` instead rolls back
```

- `QueryResult` has `columns`, `rows` (of `Value`), and `nodes` / `rels` holding the contents of every node and relationship that appears in the rows, so no second lookup is needed. It also has `counters` and `elapsed`.
- `Database` is `Clone + Send + Sync`. Readers run in parallel and writers one at a time. `interrupt()` cancels running queries from another thread.
- **Don't call `db.execute` on the same thread while a `Transaction` is open.** The transaction holds the write lock, so that call deadlocks. Use `tx.execute` instead.
- `Options { sync: false }` skips the `fsync` on each commit. That is much faster for bulk loads, but a power failure can lose the latest commits. The file stays consistent either way.
- The full example is in `examples/quickstart.rs`; run it with `cargo run --example quickstart`.

## The C library

```sh
cargo build --release -p rsgraph-capi    # target/release/librsgraph_c.{dylib,a}
cc tools/rsgraph-capi/examples-c/hello.c -Itools/rsgraph-capi/include \
   -Ltarget/release -lrsgraph_c -Wl,-rpath,target/release -o target/hello && ./target/hello
```

```c
rsgraph *db; char *json, *err;
rsgraph_open("app.gd", &db, &err);                 // NULL path = in memory
rsgraph_exec(db, "MATCH (n:Person) WHERE n.age > $min RETURN n", "{\"min\": 30}", &json, &err);
// json = {"columns":["n"],"rows":[[{"id":0,"labels":["Person"],"properties":{...}}]],"counters":{...}}
rsgraph_free(json);
rsgraph_close(db);
```

Every function returns `RSGRAPH_OK` (0) or `RSGRAPH_ERROR` (1) and sets `*error`. Strings returned by the library are freed with `rsgraph_free`. Panics never cross into C.

## Cypher support

**Clauses**
- `MATCH`, `OPTIONAL MATCH`, `WHERE`, `RETURN`, `WITH` (including `WITH … WHERE`), `ORDER BY`, `SKIP`, `LIMIT`, `DISTINCT`, `UNWIND`
- `CREATE`, `MERGE` (with `ON CREATE SET` / `ON MATCH SET`), `SET` (`n.p = v`, `n = map`, `n += map`, `n:Label`), `REMOVE`, `DELETE`, `DETACH DELETE`

**Patterns**
- Directed and undirected relationships, multiple types (`[:A|B]`)
- Variable length (`*`, `*2`, `*1..3`, `*..5`)
- Named paths (`p = (a)-->(b)`), `shortestPath(...)`
- Property maps in patterns
- Pattern predicates (`WHERE (a)-->(b)`, `EXISTS { … }`)
- Each relationship is used at most once per match, as in Neo4j.

**Expressions**
- Arithmetic, comparison (chained: `1 < x < 5`), `AND / OR / XOR / NOT`
- `IN`, `STARTS WITH`, `ENDS WITH`, `CONTAINS`, `IS [NOT] NULL`
- `CASE`, list indexing and slicing, map access, list comprehensions, `all/any/none/single(...)`
- Cypher's three-valued null logic

**Aggregates**
- `count`, `sum`, `avg`, `min`, `max`, `collect`, with `DISTINCT`

**Functions**
- Graph: `id`, `labels`, `type`, `properties`, `keys`, `startNode`, `endNode`, `degree`, `nodes`, `relationships`, `length`
- Lists and conversion: `size`, `head`, `last`, `tail`, `reverse`, `range`, `coalesce`, `toInteger`, `toFloat`, `toString`, `toBoolean`
- Text: `toLower`, `toUpper`, `trim`, `ltrim`, `rtrim`, `replace`, `split`, `substring`, `left`, `right`
- Maths: `abs`, `sign`, `ceil`, `floor`, `round`, `sqrt`, `exp`, `log`, `log10`, `sin`, `cos`, `tan`, `pi`, `rand`, `timestamp`

**Schema**
- `CREATE INDEX [name] [IF NOT EXISTS] FOR (n:Label) ON (n.prop)`
- `CREATE CONSTRAINT [name] FOR (n:Label) REQUIRE n.prop IS UNIQUE`
- `DROP INDEX name`, `SHOW INDEXES`
- Equality lookups (`{prop: v}`, `WHERE n.prop = v`) and `WHERE id(n) = v` use an index automatically.

**Property values:** booleans, 64-bit integers, floats, strings, and lists of these.

**Not supported (yet):**
- `UNION`, `CALL` / procedures, `FOREACH`, `LOAD CSV`, and subqueries other than `EXISTS { … }`
- Temporal and spatial types, map-valued properties
- Indexes on relationship properties, and range scans on indexes (only equality lookups use one)

## How it works, in brief

The whole graph lives in memory, with adjacency lists for direct neighbour access. The file is a log of committed transactions. Each commit appends one checksummed frame, so a crash mid-write loses at most the transaction being written. Damage in the middle of the file is reported and nothing is overwritten. Opening the file replays the log. *Compact Database* (`db.compact()`) rewrites the file atomically to drop the space left by updates and deletions. A lock prevents two processes from opening the same file. Details are in `CLAUDE.md`.

The practical limit is memory: the graph must fit in RAM.

## Performance

`cargo run --release --example bench` on an Apple-silicon Mac, with a 100k-node, 500k-relationship graph:

| Operation | Result |
|---|---|
| Bulk insert, one transaction | 172 ms (3.5 M nodes+relationships/s) |
| Durable commit (`fsync`) | ~365/s; much faster with `sync: false` |
| Lookup by unique property (Cypher, parsed each time) | ~210k queries/s |
| Two-hop neighbourhood count | ~120k queries/s |
| Shortest path between two random nodes | ~270 queries/s |
| Walk all 500k relationships | 38 ms |
| Open (replay) the 7.3 MB file | 71 ms |

The release library is about 0.9 MB (`librsgraph_c.dylib`), and the app bundle about 7.4 MB.

## Tests

```sh
cargo test --workspace
```

- **Engine:** Cypher semantics; crash recovery at every truncation point of a file; bit-flip detection; randomized transactions checked against rollback and replay; concurrency.
- **App:** headless tests drive the real interface (welcome, browsing, table, errors, creating, editing and deleting) and save screenshots to `target/screenshots/`.
