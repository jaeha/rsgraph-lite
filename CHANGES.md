# Changes

## Unreleased

- The project is named rsGraph again: the engine crate is `rsgraph`, the C library is `rsgraph.h` with `rsgraph_*` functions and `RSGRAPH_*` codes, and the app is `rsGraph.app`. The file format is unchanged.

## 1.0.0 — 2026-12-24

By Jaeha Lee.

- The project is named rsGraph: crates, commands (`rsgraph`, `rsgraph-mcp`), the C library (`rsgraph.h`, `librsgraph_c`, `rsgraph_*` functions, `RSGRAPH_*` codes) and `rsGraph.app`. The file format is unchanged, so existing `.gd` files still open.
- The app icon is green.
- `rsgraph --version` and `rsgraph-mcp --version` print the version and release date. The About panel and welcome screen show the release date too.

- New `rsgraph` command-line tool: `create`, `add-node`, `add-rel`, `import` (CSV nodes and relationships, with `--key` to update rather than duplicate), `import-json` (a whole graph from a `{"nodes", "relationships"}` file, for example one an AI wrote from a CSV), `query` (one statement, a piped script as one transaction, or an interactive shell; `--json` output) and `schema`.
- New `rsgraph-mcp` MCP server for one database file (`rsgraph-mcp <db>`), with two tools: `query` (Cypher with parameters) and `schema` (labels, relationship types, their properties, indexes).
- New `rsgraph-json` crate: the JSON conversion of values and results, now shared by the C library, the CLI and the MCP server. The C library's output is unchanged.
- `scripts/bundle-macos.sh` is gone; `build.sh` now builds `rsGraph.app` itself.
- Database files now use the `.gd` extension in the app's New and Open panels and in the docs.
- The sidebar has no show/hide buttons any more. As in Finder, drag its edge past the minimum width to hide it, drag the window's left edge to bring it back, or use View ▸ Show Sidebar (⌃⌘S).
- Graph nodes are drawn in light blue with dark captions.
- `build.sh` builds everything in release mode into `dist/`: `rsGraph.app`, the `rsgraph` and `rsgraph-mcp` commands, and `librsgraph_c` (`.dylib`, `.a`) with `include/rsgraph.h`. `./build.sh --package` also creates a drag-to-install `rsGraph-<version>.dmg` there.

## 0.1.0 — 2026-12-24

First release.

### Engine (`rsgraph`)
- Property-graph store held in memory and saved as an append-only, checksummed transaction log. Crash recovery discards only an interrupted final commit; damage anywhere else is reported and the file is left untouched.
- ACID transactions: `Database::execute` commits each statement on its own, and `Database::begin` groups statements and direct API calls. A failed statement inside a transaction undoes only itself.
- Many readers or one writer at a time, `interrupt()` to cancel queries, and a file lock that stops a second process from opening the file.
- `compact()` rewrites the file atomically, dropping space left by updates and deletions.
- Cypher subset:
  - MATCH, OPTIONAL MATCH, WITH, UNWIND and RETURN, with ORDER BY, SKIP, LIMIT and DISTINCT
  - CREATE, MERGE, SET, REMOVE and DELETE
  - Variable-length and shortest paths
  - Aggregates, list comprehensions, ~50 functions and parameters
- Indexes and unique constraints, used automatically for equality lookups. `id(n) = …` is a direct lookup.
- Syntax errors carry a byte offset. `highlight()` exposes the tokenizer for editors.

### C interface (`rsgraph-capi`)
- `rsgraph_open`, `rsgraph_exec` (JSON parameters in, JSON results out), `rsgraph_interrupt`, `rsgraph_free`, `rsgraph_close`.

### App (`rsgraph-app`)
- macOS-style window with a unified, transparent title bar, a sidebar, a toolbar with a segmented control, and an inspector. Supports light and dark mode and uses the San Francisco fonts.
- Native menu bar with standard shortcuts.
- Graph view with force layout, curved parallel edges, pan, zoom, drag, and double-click to expand. Table and text views.
- Query editor with Cypher highlighting in Xcode's colours and inline error marking.
- Create nodes and relationships, edit labels and properties, and delete with confirmation.
- Welcome screen with recent files and a sample movie database. `scripts/bundle-macos.sh` builds `rsGraph.app`.
