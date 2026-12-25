//! `rsgraph-mcp`: an MCP server for one rsgraph database file.

mod mcp;

const HELP: &str = "\
rsgraph-mcp: an MCP server for a rsgraph database

  rsgraph-mcp <db>     serve the database over MCP on standard input/output

Tools: query (run one Cypher statement, with parameters) and schema (labels,
relationship types, their properties, and indexes). The file must exist; make it with
`rsgraph create <db>`. It is opened only while a tool runs, so the app and the rsgraph
command can use it in between.
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if matches!(flag.as_str(), "help" | "-h" | "--help") => print!("{HELP}"),
        [flag] if matches!(flag.as_str(), "version" | "-V" | "--version") => {
            println!("rsgraph-mcp {} ({}) by {}", rsgraph::VERSION, rsgraph::RELEASE_DATE, rsgraph::AUTHOR);
        }
        [db] => {
            let server = mcp::Server::new(db.into());
            if let Err(e) = server.serve(std::io::stdin().lock(), std::io::stdout().lock()) {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        _ => {
            eprint!("{HELP}");
            std::process::exit(2);
        }
    }
}
