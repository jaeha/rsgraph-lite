# CLAUDE.md: implementation notes for AI assistants

Read this before changing code. README.md is for users. CHANGES.md records what changed; update it with every user-visible change.

## Layout

```
Cargo.toml              the rsgraph library (engine, at the root) and the workspace; only dependency is crc32fast
src/value.rs            Value, NodeId/RelId, ordering and hashing rules, params!, FxHash
src/log.rs              file format: header + checksummed frames; Op encoding/decoding; file lock
src/store.rs            in-memory graph, label sets, indexes, undo/redo journal, commit/compact
src/db.rs               public API: Database, Transaction, QueryResult, Schema
src/cypher/lexer.rs     tokens; also highlight() for editors
src/cypher/parser.rs    recursive descent → AST; variables resolved to row slots here
src/cypher/ast.rs       AST types
src/cypher/plan.rs      pattern → ordered steps (start at cheapest node, push filters down)
src/cypher/exec.rs      streaming execution, MATCH search, projection/aggregation, writes
src/cypher/eval.rs      expression evaluation
src/cypher/functions.rs scalar function table (ID must stay at index 0: the planner uses it)
tests/cypher.rs         query semantics
tests/storage.rs        durability, recovery, damage, compaction, transactions, randomized model test
examples/bench.rs       performance numbers quoted in README
tools/rsgraph-capi/       C ABI (JSON in/out), header in include/rsgraph.h
tools/rsgraph-json/       Value/QueryResult ⇄ JSON, shared by capi, cli and mcp (keep the C result format stable)
tools/rsgraph-cli/        `rsgraph` command: create, add-node, add-rel, import, import-json, query, schema
  src/csv.rs              CSV reader and cell typing (also used for key=value arguments)
  src/import_json.rs      `import-json`: {"nodes", "relationships"} graph files
  src/output.rs           result tables and JSON rows
  tests/cli.rs            runs the built binary
tools/rsgraph-mcp/        `rsgraph-mcp <db>` MCP server with two tools, query and schema
  src/mcp.rs              JSON-RPC, one message per line on stdio; tool schemas and handlers
  tests/mcp.rs            drives `serve` end to end
tools/rsgraph-app/        egui app; lib + thin main.rs so tests/ui.rs can drive it headlessly
  src/theme.rs            Apple palette (light/dark), fonts, egui Style
  src/widgets.rs          AppKit-like controls and line icons
  src/graph.rs            graph canvas and force layout
  src/app.rs              window layout, query running, inspector, sheets, welcome
  src/menu.rs             Action enum, shortcuts, native macOS menu (muda)
  src/icon.rs             app icon rasterised from SDFs; PNG writer used by build.sh
```

## Engine invariants (keep these true)

- **Every change goes through `Store`'s transactional methods** (`create_node`, `set_prop`, …). Each one pushes an `Undo` entry *and* appends its `Op` to `redo`.
  - The raw helpers (`insert_node`, `take_rel`, `put_prop`, …) are shared by transactions, rollback and replay. Never call them directly from outside the store.
- `commit()` writes symbols first (names that are new since the last commit), then the redo bytes, as **one frame**.
  - If the append fails, the in-memory state is rolled back, so memory never gets ahead of disk.
- **IDs are dense and never reused once committed.**
  - Rollback pops the slots it created.
  - Compaction writes `Op::Counters` so deleted IDs stay retired.
- Replay validates every record: the symbol is known, the entity exists, IDs are in range, and no edge touches a deleted node.
  - Invalid records return `Corrupt` instead of panicking. **Hostile files must not panic or allocate unboundedly.**
- Each frame header has its own CRC. How a bad CRC (header or payload) is handled depends on where it is:
  - Not at the end of the file: corruption. Return an error.
  - At the end of the file: a torn write. Truncate it.
  - A run of zeros after the last frame is a torn extension. Truncate it.
  - Never truncate anything else.
- `Value`'s `Eq/Ord/Hash` implement *grouping* semantics (`1 == 1.0`, null == null), and all three must agree with each other.
  - Cypher's three-valued `=` is `Value::equals`, and `<` is `Value::compare`.
- Index entries are `(Value, NodeId)` in a BTreeSet. Every path that changes a node's labels or properties must update the indexes.
  - Today that happens in `insert_node`, `take_node`, `put_prop` and `put_label`.
- Parser recursion is bounded (`MAX_NESTING`, `MAX_CHAIN` in parser.rs). Keep new recursive rules inside `nested()`.
- Long loops must call `ctx.check_interrupt()`.

## Execution model

- Each statement is parsed once.
  - Every variable gets its own slot in a fixed-width row (`Query::slots`), so scopes never clash.
- Reading clauses (`MATCH`, `UNWIND`) **stream** rows through a callback sink, reusing one row.
  - `WITH`, `RETURN` and writing clauses collect their rows first.
  - So writes never affect an earlier clause's iteration, which matches Neo4j's semantics.
- `SubPattern::plan` is built lazily (OnceLock) from live statistics.
  - The starting point is the first available of: bound node, `id(n) =`, unique index, index, smallest label, all nodes.
  - Each condition is attached to the first step where all of its variables are bound.
- Variable-length expansion uses an explicit stack, and `shortestPath` uses BFS.
  - Neither reuses a relationship within one match.
- A writing query interns all its names up front, so a `MERGE` running across rows sees names it created.
  - Read-only queries resolve names to `Option<Sym>`, and an unknown name matches nothing.

## App notes

- Queries run on a background thread (`App::start`), and results come back over a channel.
  - The UI disables editing while a query runs, because writes need the lock the query holds.
- Edits from the inspector or sheets go straight through `Transaction` methods rather than generated Cypher, which avoids quoting problems.
- Colours come from `theme::Palette` (`LIGHT`, `DARK`). Don't hard-code colours in widgets.
- Fonts are read from `/System/Library/Fonts`, falling back to egui's defaults on other systems.
- Every custom widget sets an accessibility label (`describe` / `widget_info`).
  - UI tests find widgets by that label, so keep labels stable or update `tests/ui.rs`.
- Text fields: `widgets::field` draws the background and the focus ring.
  - `desired_width(width - 16.0)` accounts for the margin plus the stroke, because egui adds the Frame stroke to the width.
  - Getting this wrong makes resizable panels grow every frame. A test catches this.
- On macOS, the native menu delivers shortcuts. Elsewhere, and in tests, `menu::SHORTCUTS` handles them inside egui.
  - Add each new command to the `Action` enum and to both paths.
- egui 0.38 API differences from older examples:
  - Panels are shown with `Panel::left(..).show(ui, ..)`.
  - The app trait method is `App::ui(&mut self, ui, frame)`.
  - `egui::Role` replaces `WidgetType`.
  - `Ui::scope_id` replaces `Ui::id`.

## CLI and MCP server notes

- Both tools only use the public `rsgraph` API. Writes that must be all-or-nothing (an import, a piped script, a tool call) run in one `Transaction`.
- `rsgraph-mcp` is deliberately generic: it knows nothing about how a graph is shaped. Keep domain logic (knowledge graphs, CSV mapping) out of it.
- `import-json` is strict on purpose (unknown fields are errors), because the files are often written by an AI. Relationships are merged by (from, type, to), which makes reloading idempotent.
- `rsgraph-mcp` opens the database per call (retrying briefly while it is locked), so it never holds the file lock between calls. Keep it that way.
- Tool errors are returned as `isError: true` results, not JSON-RPC errors, so the model sees them. Adding a tool means adding it to `Server::call`, `mcp::tools()` and the README table.

## Commands

```sh
cargo test --workspace                     # everything
cargo test -p rsgraph                      # engine only
cargo test -p rsgraph-app                  # UI tests; screenshots → target/screenshots/*.png
cargo clippy --workspace --all-targets     # must stay warning-free
cargo run --release --example bench        # performance
./build.sh [--package]                     # release build into dist/: app, CLIs, C library [+ .dmg]
```

When you change the look, run the UI tests and *look at* the screenshots in both light and dark mode.

## Known limitations / good next steps

- The whole graph lives in memory; there is no paging.
- There are no index range scans. `ORDER BY … LIMIT` uses a bounded sort, not an index.
- Not implemented: `UNION`, `CALL`, `FOREACH`, temporal types, map properties, relationship indexes.
- Opening `.gd` files by double-clicking them in Finder needs an Apple Event handler, which winit does not provide. For now the bundle declares no document types.
- Releasing: bump `version` in the root `Cargo.toml`, set `RELEASE_DATE` in `src/lib.rs`, the copyright in `build.sh`'s Info.plist and the line under the README title, and turn CHANGES.md's top section into the release.
- The file format version is 1 (`log.rs::VERSION`). Bump it for any incompatible change to the `Op` encoding.
