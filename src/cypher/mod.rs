//! Cypher: text -> tokens (`lexer`) -> AST with resolved variables (`parser`)
//! -> per-MATCH plans (`plan`) -> streaming execution (`exec`, `eval`).

pub(crate) mod ast;
pub(crate) mod eval;
pub(crate) mod exec;
mod functions;
mod lexer;
pub(crate) mod parser;
mod plan;

pub use lexer::{TokenKind, highlight};
