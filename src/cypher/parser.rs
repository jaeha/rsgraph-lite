//! Recursive-descent parser. Variables are resolved to row slots while parsing,
//! so an undefined variable is reported with its exact position.

use super::ast::*;
use super::functions;
use super::lexer::{Tok, Token, lex};
use crate::error::{Error, Result};
use crate::value::Value;
use std::sync::{Arc, OnceLock};

/// Limits recursion so hostile input cannot overflow the stack.
const MAX_NESTING: usize = 60;
const MAX_CHAIN: usize = 200;

struct Parser<'a> {
    src: &'a str,
    toks: Vec<Token>,
    pos: usize,
    scope: Vec<(String, Slot)>,
    slots: usize,
    names: Vec<Arc<str>>,
    depth: usize,
    aggs_allowed: bool,
}

pub(crate) fn parse(src: &str) -> Result<Statement> {
    let mut p = Parser {
        src,
        toks: lex(src)?,
        pos: 0,
        scope: Vec::new(),
        slots: 0,
        names: Vec::new(),
        depth: 0,
        aggs_allowed: false,
    };
    let s = p.statement()?;
    while p.eat(";") {}
    if *p.peek() != Tok::Eof {
        return p.unexpected("the end of the query");
    }
    Ok(s)
}

impl Parser<'_> {
    // ---- tokens ----

    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }
    fn peek_at(&self, n: usize) -> &Tok {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)].tok
    }
    fn offset(&self) -> usize {
        self.toks[self.pos].span.start
    }
    fn advance(&mut self) {
        self.pos = (self.pos + 1).min(self.toks.len() - 1);
    }
    fn is(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Sym(t) if *t == s)
    }
    fn eat(&mut self, s: &str) -> bool {
        let hit = self.is(s);
        if hit {
            self.advance();
        }
        hit
    }
    fn expect(&mut self, s: &str) -> Result<()> {
        if self.eat(s) { Ok(()) } else { self.unexpected(&format!("'{s}'")) }
    }
    fn is_kw_at(&self, n: usize, kw: &str) -> bool {
        matches!(self.peek_at(n), Tok::Ident { name, quoted: false } if name.eq_ignore_ascii_case(kw))
    }
    fn is_kw(&self, kw: &str) -> bool {
        self.is_kw_at(0, kw)
    }
    /// Consumes a sequence of keywords, or nothing.
    fn eat_kw(&mut self, kws: &str) -> bool {
        let n = kws.split(' ').count();
        let hit = kws.split(' ').enumerate().all(|(i, k)| self.is_kw_at(i, k));
        if hit {
            (0..n).for_each(|_| self.advance());
        }
        hit
    }
    fn expect_kw(&mut self, kw: &str) -> Result<()> {
        if self.eat_kw(kw) { Ok(()) } else { self.unexpected(kw) }
    }
    fn err_at<T>(&self, message: impl Into<String>, offset: usize) -> Result<T> {
        Err(Error::Syntax { message: message.into(), offset })
    }
    fn err<T>(&self, message: impl Into<String>) -> Result<T> {
        self.err_at(message, self.offset())
    }
    fn unexpected<T>(&self, wanted: &str) -> Result<T> {
        let found = match self.peek() {
            Tok::Eof => "the end of the query".to_string(),
            _ => format!("'{}'", &self.src[self.toks[self.pos].span.clone()]),
        };
        self.err(format!("Expected {wanted} but found {found}"))
    }
    fn ident(&mut self, what: &str) -> Result<String> {
        match self.peek() {
            Tok::Ident { name, .. } => {
                let name = name.clone();
                self.advance();
                Ok(name)
            }
            _ => self.unexpected(what),
        }
    }
    fn name(&mut self, what: &str) -> Result<Name> {
        let s = self.ident(what)?;
        Ok(self.intern(&s))
    }
    fn intern(&mut self, s: &str) -> Name {
        self.names.iter().position(|n| **n == *s).unwrap_or_else(|| {
            self.names.push(s.into());
            self.names.len() - 1
        })
    }
    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= MAX_NESTING {
            return self.err("The expression is nested too deeply");
        }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    // ---- scope ----

    fn new_slot(&mut self) -> Slot {
        self.slots += 1;
        self.slots - 1
    }
    fn lookup(&self, name: &str) -> Option<Slot> {
        self.scope.iter().rev().find(|(n, _)| n == name).map(|(_, s)| *s)
    }
    fn declare(&mut self, name: String) -> Slot {
        let s = self.new_slot();
        self.scope.push((name, s));
        s
    }
    fn declare_new(&mut self, what: &str) -> Result<Slot> {
        let at = self.offset();
        let name = self.ident(what)?;
        if self.lookup(&name).is_some() {
            return self.err_at(format!("Variable {name} is already defined"), at);
        }
        Ok(self.declare(name))
    }
    fn bound(&self) -> Vec<Slot> {
        self.scope.iter().map(|(_, s)| *s).collect()
    }

    // ---- statements ----

    fn statement(&mut self) -> Result<Statement> {
        if self.eat_kw("SHOW INDEXES") {
            return Ok(Statement::ShowIndexes);
        }
        if self.is_kw("CREATE") && (self.is_kw_at(1, "INDEX") || self.is_kw_at(1, "CONSTRAINT")) {
            return self.create_index();
        }
        if self.eat_kw("DROP") {
            if !self.eat_kw("INDEX") {
                self.expect_kw("CONSTRAINT")?;
            }
            let name = self.ident("an index name")?;
            return Ok(Statement::DropIndex { name, if_exists: self.eat_kw("IF EXISTS") });
        }
        self.query().map(Statement::Query)
    }

    fn create_index(&mut self) -> Result<Statement> {
        self.advance();
        let unique = self.is_kw("CONSTRAINT");
        self.advance();
        let named = !self.is_kw("FOR") && !self.is_kw("IF");
        let name = if named { Some(self.ident("an index name")?) } else { None };
        let if_not_exists = self.eat_kw("IF NOT EXISTS");
        self.expect_kw("FOR")?;
        self.expect("(")?;
        let var = self.ident("a variable")?;
        self.expect(":")?;
        let label = self.ident("a label")?;
        self.expect(")")?;
        self.expect_kw(if unique { "REQUIRE" } else { "ON" })?;
        let paren = self.eat("(");
        if !unique && !paren {
            return self.unexpected("'('");
        }
        let at = self.offset();
        if self.ident("a variable")? != var {
            return self.err_at(format!("Expected the variable {var}"), at);
        }
        self.expect(".")?;
        let key = self.ident("a property name")?;
        if paren {
            self.expect(")")?;
        }
        if unique {
            self.expect_kw("IS")?;
            self.expect_kw("UNIQUE")?;
        }
        Ok(Statement::CreateIndex { name, label, key, unique, if_not_exists })
    }

    fn query(&mut self) -> Result<Query> {
        let mut clauses = Vec::new();
        let mut columns = Vec::new();
        loop {
            let clause = if self.eat_kw("RETURN") {
                let (p, c) = self.projection(true)?;
                columns = c;
                clauses.push(Clause::Project(p));
                break;
            } else if self.eat_kw("WITH") {
                Clause::Project(self.projection(false)?.0)
            } else if self.eat_kw("OPTIONAL MATCH") {
                Clause::Match { optional: true, pattern: self.match_body()? }
            } else if self.eat_kw("MATCH") {
                Clause::Match { optional: false, pattern: self.match_body()? }
            } else if self.eat_kw("UNWIND") {
                let list = self.expr()?;
                self.expect_kw("AS")?;
                Clause::Unwind { list, slot: self.declare_new("a variable")? }
            } else if self.eat_kw("CREATE") {
                let at = self.offset();
                let paths = self.paths()?;
                self.check_creatable(&paths, at, false)?;
                Clause::Create(paths)
            } else if self.eat_kw("MERGE") {
                self.merge()?
            } else if self.eat_kw("SET") {
                Clause::Set(self.set_items()?)
            } else if self.eat_kw("REMOVE") {
                Clause::Remove(self.remove_items()?)
            } else if self.is_kw("DELETE") || self.is_kw("DETACH") {
                let detach = self.eat_kw("DETACH");
                self.expect_kw("DELETE")?;
                let mut targets = vec![self.expr()?];
                while self.eat(",") {
                    targets.push(self.expr()?);
                }
                Clause::Delete { detach, targets }
            } else if clauses.is_empty() || !(self.is(";") || *self.peek() == Tok::Eof) {
                return self.unexpected("a clause such as MATCH, CREATE or RETURN");
            } else {
                break;
            };
            clauses.push(clause);
        }
        if columns.is_empty() && !clauses.last().is_some_and(Clause::is_write) {
            return self.err("The query must end with RETURN or with a clause that changes data");
        }
        Ok(Query { clauses, names: std::mem::take(&mut self.names), slots: self.slots, columns })
    }

    fn match_body(&mut self) -> Result<SubPattern> {
        let bound = self.bound();
        let at = self.offset();
        let paths = self.paths()?;
        self.check_no_prop_map(&paths, at)?;
        let filter = if self.eat_kw("WHERE") { Some(self.expr()?) } else { None };
        Ok(SubPattern { paths, filter, bound, plan: OnceLock::new() })
    }

    fn merge(&mut self) -> Result<Clause> {
        let bound = self.bound();
        let at = self.offset();
        let paths = vec![self.path()?];
        self.check_creatable(&paths, at, true)?;
        self.check_no_prop_map(&paths, at)?;
        let (mut on_create, mut on_match) = (Vec::new(), Vec::new());
        loop {
            if self.eat_kw("ON CREATE SET") {
                on_create.extend(self.set_items()?);
            } else if self.eat_kw("ON MATCH SET") {
                on_match.extend(self.set_items()?);
            } else {
                break;
            }
        }
        let pattern = SubPattern { paths, filter: None, bound, plan: OnceLock::new() };
        Ok(Clause::Merge { pattern, on_create, on_match })
    }

    fn check_no_prop_map(&self, paths: &[PathPat], at: usize) -> Result<()> {
        let any = paths.iter().any(|p| {
            p.nodes.iter().any(|n| n.prop_map.is_some()) || p.rels.iter().any(|r| r.prop_map.is_some())
        });
        if any { self.err_at("A parameter map is only allowed in CREATE; list the properties", at) } else { Ok(()) }
    }

    fn check_creatable(&self, paths: &[PathPat], at: usize, merge: bool) -> Result<()> {
        for p in paths {
            if p.shortest {
                return self.err_at("shortestPath cannot be used to create data", at);
            }
            for r in &p.rels {
                if r.range.is_some() {
                    return self.err_at("A variable-length relationship cannot be created", at);
                }
                if r.types.len() != 1 {
                    return self.err_at("A new relationship needs exactly one type", at);
                }
                if r.dir == Dir::Both && !merge {
                    return self.err_at("A new relationship needs a direction", at);
                }
            }
            for n in p.nodes.iter().filter(|n| !n.new) {
                if !n.labels.is_empty() || !n.props.is_empty() || n.prop_map.is_some() {
                    return self.err_at("A variable that is already defined cannot get labels or properties here", at);
                }
                if p.rels.is_empty() {
                    return self.err_at("The variable is already defined", at);
                }
            }
        }
        Ok(())
    }

    fn set_target(&mut self) -> Result<Expr> {
        let at = self.offset();
        let name = self.ident("a variable")?;
        match self.lookup(&name) {
            Some(s) => Ok(Expr::Slot(s)),
            None => self.err_at(format!("Variable {name} is not defined"), at),
        }
    }

    fn set_items(&mut self) -> Result<Vec<SetItem>> {
        let mut items = Vec::new();
        loop {
            let mut target = self.set_target()?;
            items.push(if self.is(":") {
                SetItem::Labels { target, labels: self.labels()?, on: true }
            } else if self.eat("+=") {
                SetItem::Map { target, value: self.expr()?, replace: false }
            } else if self.eat("=") {
                SetItem::Map { target, value: self.expr()?, replace: true }
            } else {
                self.expect(".")?;
                let mut key = self.name("a property name")?;
                while self.eat(".") {
                    target = Expr::Prop(Box::new(target), key);
                    key = self.name("a property name")?;
                }
                self.expect("=")?;
                SetItem::Prop { target, key, value: self.expr()? }
            });
            if !self.eat(",") {
                return Ok(items);
            }
        }
    }

    fn remove_items(&mut self) -> Result<Vec<SetItem>> {
        let mut items = Vec::new();
        loop {
            let target = self.set_target()?;
            items.push(if self.is(":") {
                SetItem::Labels { target, labels: self.labels()?, on: false }
            } else {
                self.expect(".")?;
                SetItem::Prop { target, key: self.name("a property name")?, value: Expr::Lit(Value::Null) }
            });
            if !self.eat(",") {
                return Ok(items);
            }
        }
    }

    fn projection(&mut self, is_return: bool) -> Result<(Projection, Vec<String>)> {
        let mut p = Projection { distinct: self.eat_kw("DISTINCT"), ..Default::default() };
        let mut items: Vec<(Expr, String)> = Vec::new();
        self.aggs_allowed = true;
        if self.eat("*") {
            let mut seen: Vec<(String, Slot)> = Vec::new();
            for (n, s) in &self.scope {
                seen.push((n.clone(), *s));
            }
            if seen.is_empty() && is_return {
                return self.err("RETURN * needs at least one variable");
            }
            items.extend(seen.into_iter().map(|(n, s)| (Expr::Slot(s), n)));
            if self.eat(",") {
                self.projection_items(&mut items, is_return)?;
            }
        } else {
            self.projection_items(&mut items, is_return)?;
        }

        for (i, (_, name)) in items.iter().enumerate() {
            if items[..i].iter().any(|(_, n)| n == name) {
                return self.err(format!("Two columns are named {name}; rename one with AS"));
            }
        }

        // ORDER BY sees the new names first, then the old variables.
        let old_scope = std::mem::take(&mut self.scope);
        let new_scope: Vec<(String, Slot)> =
            items.iter().map(|(_, n)| (n.clone(), self.new_slot())).collect();
        self.scope = old_scope.iter().chain(&new_scope).cloned().collect();

        let order_at = self.offset();
        if self.eat_kw("ORDER BY") {
            loop {
                let mut e = self.expr()?;
                undo_renames(&mut e, &items, &new_scope);
                replace_items(&mut e, &items, &new_scope);
                let desc = self.eat_kw("DESC") || self.eat_kw("DESCENDING");
                if !desc && !self.eat_kw("ASC") {
                    self.eat_kw("ASCENDING");
                }
                p.order.push((e, desc));
                if !self.eat(",") {
                    break;
                }
            }
        }
        self.aggs_allowed = false;

        for ((mut expr, _), (_, slot)) in items.into_iter().zip(&new_scope) {
            let before = p.aggs.len();
            self.extract_aggs(&mut expr, &mut p.aggs)?;
            p.items.push(ProjItem { expr, slot: *slot, grouping: p.aggs.len() == before });
        }
        let grouped = !p.aggs.is_empty();
        let mut order = std::mem::take(&mut p.order);
        for (e, _) in &mut order {
            self.extract_aggs(e, &mut p.aggs)?;
            if !grouped && !p.aggs.is_empty() {
                return self.err_at("ORDER BY can only aggregate if the result is aggregated", order_at);
            }
            let old = |s: &Slot| old_scope.iter().any(|(_, o)| o == s);
            if (grouped || p.distinct) && e.free_slots().iter().any(old) {
                return self.err_at("After aggregation or DISTINCT, ORDER BY can only use returned columns", order_at);
            }
        }
        p.order = order;

        self.scope.clear();
        if self.eat_kw("SKIP") {
            p.skip = Some(self.expr()?);
        }
        if self.eat_kw("LIMIT") {
            p.limit = Some(self.expr()?);
        }
        self.scope = new_scope;
        if !is_return && self.eat_kw("WHERE") {
            p.filter = Some(self.expr()?);
        }
        let columns = self.scope.iter().map(|(n, _)| n.clone()).collect();
        Ok((p, columns))
    }

    fn projection_items(&mut self, items: &mut Vec<(Expr, String)>, is_return: bool) -> Result<()> {
        loop {
            let start = self.offset();
            let e = self.expr()?;
            let end = self.toks[self.pos - 1].span.end;
            let name = if self.eat_kw("AS") {
                self.ident("a column name")?
            } else if is_return || matches!(e, Expr::Slot(_)) {
                self.src[start..end].trim_matches('`').to_owned()
            } else {
                return self.err_at("Expressions in WITH need a name: add AS name", start);
            };
            items.push((e, name));
            if !self.eat(",") {
                return Ok(());
            }
        }
    }

    fn extract_aggs(&mut self, e: &mut Expr, aggs: &mut Vec<AggSpec>) -> Result<()> {
        if let Expr::Agg { kind, distinct, arg } = e {
            let slot = self.new_slot();
            let arg = arg.take().map(|a| *a);
            aggs.push(AggSpec { kind: *kind, distinct: *distinct, arg, slot });
            *e = Expr::Slot(slot);
            return Ok(());
        }
        e.children_mut().into_iter().try_for_each(|c| self.extract_aggs(c, aggs))
    }

    // ---- patterns ----

    fn paths(&mut self) -> Result<Vec<PathPat>> {
        let mut v = vec![self.path()?];
        while self.eat(",") {
            v.push(self.path()?);
        }
        Ok(v)
    }

    fn path(&mut self) -> Result<PathPat> {
        let slot = if matches!(self.peek(), Tok::Ident { .. }) && *self.peek_at(1) == Tok::Sym("=") {
            let s = self.declare_new("a path variable")?;
            self.advance();
            Some(s)
        } else {
            None
        };
        let at = self.offset();
        let shortest = self.eat_kw("shortestPath");
        if shortest {
            self.expect("(")?;
        }
        let mut p = self.chain()?;
        p.slot = slot;
        p.shortest = shortest;
        if shortest {
            self.expect(")")?;
            let ok = p.rels.len() == 1 && p.rels[0].range.is_some_and(|(min, _)| min <= 1);
            if !ok {
                return self.err_at(
                    "shortestPath needs one variable-length relationship, for example (a)-[*]-(b)",
                    at,
                );
            }
        }
        Ok(p)
    }

    fn chain(&mut self) -> Result<PathPat> {
        let mut nodes = vec![self.node_pat()?];
        let mut rels = Vec::new();
        while self.is("-") || (self.is("<") && *self.peek_at(1) == Tok::Sym("-")) {
            rels.push(self.rel_pat()?);
            nodes.push(self.node_pat()?);
        }
        Ok(PathPat { slot: None, shortest: false, nodes, rels })
    }

    fn labels(&mut self) -> Result<Vec<Name>> {
        let mut v = Vec::new();
        while self.eat(":") {
            v.push(self.name("a label")?);
        }
        Ok(v)
    }

    #[allow(clippy::type_complexity)]
    fn pattern_props(&mut self) -> Result<(Vec<(Name, Expr)>, Option<Expr>)> {
        if let Tok::Param(p) = self.peek() {
            let e = Expr::Param(p.clone());
            self.advance();
            return Ok((vec![], Some(e)));
        }
        if !self.is("{") {
            return Ok((vec![], None));
        }
        match self.nested(Self::map_literal)? {
            Expr::Map(m) => Ok((m, None)),
            _ => unreachable!("map_literal returns a map"),
        }
    }

    fn node_pat(&mut self) -> Result<NodePat> {
        self.expect("(")?;
        let (slot, new) = match self.peek() {
            Tok::Ident { name, .. } => {
                let name = name.clone();
                self.advance();
                match self.lookup(&name) {
                    Some(s) => (s, false),
                    None => (self.declare(name), true),
                }
            }
            _ => (self.new_slot(), true),
        };
        let labels = self.labels()?;
        let (props, prop_map) = self.pattern_props()?;
        self.expect(")")?;
        Ok(NodePat { slot, new, labels, props, prop_map })
    }

    fn rel_pat(&mut self) -> Result<RelPat> {
        let left = self.eat("<");
        self.expect("-")?;
        let mut r = RelPat {
            slot: 0,
            types: vec![],
            dir: Dir::Both,
            props: vec![],
            prop_map: None,
            range: None,
        };
        if self.eat("[") {
            r.slot = if matches!(self.peek(), Tok::Ident { .. }) {
                self.declare_new("a relationship variable")?
            } else {
                self.new_slot()
            };
            if self.eat(":") {
                r.types.push(self.name("a relationship type")?);
                while self.eat("|") {
                    self.eat(":");
                    r.types.push(self.name("a relationship type")?);
                }
            }
            if self.eat("*") {
                r.range = Some(self.range()?);
            }
            (r.props, r.prop_map) = self.pattern_props()?;
            self.expect("]")?;
        } else {
            r.slot = self.new_slot();
        }
        self.expect("-")?;
        let right = self.eat(">");
        r.dir = match (left, right) {
            (true, false) => Dir::In,
            (false, true) => Dir::Out,
            _ => Dir::Both,
        };
        Ok(r)
    }

    fn range(&mut self) -> Result<(u32, u32)> {
        let at = self.offset();
        let bound = |p: &mut Self| -> Result<Option<u32>> {
            let Tok::Int(i) = *p.peek() else { return Ok(None) };
            match u32::try_from(i) {
                Ok(n) => {
                    p.advance();
                    Ok(Some(n))
                }
                Err(_) => p.err("The path length is too large"),
            }
        };
        let min = bound(self)?;
        let (min, max) = if self.eat("..") {
            (min.unwrap_or(1), bound(self)?.unwrap_or(u32::MAX))
        } else {
            (min.unwrap_or(1), min.unwrap_or(u32::MAX))
        };
        if min > max { self.err_at("The minimum length is larger than the maximum", at) } else { Ok((min, max)) }
    }

    // ---- expressions, loosest binding first ----

    fn expr(&mut self) -> Result<Expr> {
        self.nested(|p| {
            let mut v = vec![p.xor()?];
            while p.eat_kw("OR") {
                v.push(p.xor()?);
            }
            Ok(if v.len() == 1 { v.remove(0) } else { Expr::Or(v) })
        })
    }

    /// Parses a left-associative chain of binary operators.
    fn chain_of(
        &mut self,
        next: fn(&mut Self) -> Result<Expr>,
        op: impl Fn(&mut Self) -> Option<fn(Box<Expr>, Box<Expr>) -> Expr>,
    ) -> Result<Expr> {
        let mut e = next(self)?;
        let mut n = 0;
        while let Some(make) = op(self) {
            n += 1;
            if n > MAX_CHAIN {
                return self.err("The expression is too long");
            }
            e = make(Box::new(e), Box::new(next(self)?));
        }
        Ok(e)
    }

    fn xor(&mut self) -> Result<Expr> {
        self.chain_of(Self::and, |p| p.eat_kw("XOR").then_some(Expr::Xor as _))
    }

    fn and(&mut self) -> Result<Expr> {
        let mut v = vec![self.not()?];
        while self.eat_kw("AND") {
            v.push(self.not()?);
        }
        Ok(if v.len() == 1 { v.remove(0) } else { Expr::And(v) })
    }

    fn not(&mut self) -> Result<Expr> {
        if self.eat_kw("NOT") {
            return Ok(Expr::Not(Box::new(self.nested(Self::not)?)));
        }
        self.comparison()
    }

    fn comparison(&mut self) -> Result<Expr> {
        let mut left = self.additive()?;
        let mut parts = Vec::new();
        loop {
            let op = match self.peek() {
                Tok::Sym("=") => BinOp::Eq,
                Tok::Sym("<>") => BinOp::Ne,
                Tok::Sym("<") => BinOp::Lt,
                Tok::Sym("<=") => BinOp::Le,
                Tok::Sym(">") => BinOp::Gt,
                Tok::Sym(">=") => BinOp::Ge,
                _ => {
                    let e = if self.eat_kw("IS NOT NULL") {
                        Expr::Not(Box::new(Expr::IsNull(Box::new(left))))
                    } else if self.eat_kw("IS NULL") {
                        Expr::IsNull(Box::new(left))
                    } else if self.eat_kw("IN") {
                        Expr::Bin(BinOp::In, Box::new(left), Box::new(self.additive()?))
                    } else if self.eat_kw("STARTS WITH") {
                        Expr::Bin(BinOp::StartsWith, Box::new(left), Box::new(self.additive()?))
                    } else if self.eat_kw("ENDS WITH") {
                        Expr::Bin(BinOp::EndsWith, Box::new(left), Box::new(self.additive()?))
                    } else if self.eat_kw("CONTAINS") {
                        Expr::Bin(BinOp::Contains, Box::new(left), Box::new(self.additive()?))
                    } else {
                        // `a < b < c` means `a < b AND b < c`.
                        return Ok(match parts.len() {
                            0 => left,
                            1 => parts.remove(0),
                            _ => Expr::And(parts),
                        });
                    };
                    if !parts.is_empty() {
                        return self.err("Use parentheses to combine these comparisons");
                    }
                    return Ok(e);
                }
            };
            self.advance();
            let right = self.additive()?;
            parts.push(Expr::Bin(op, Box::new(left), Box::new(right.clone())));
            left = right;
        }
    }

    fn additive(&mut self) -> Result<Expr> {
        self.chain_of(Self::multiplicative, |p| {
            if p.eat("+") {
                Some(|a, b| Expr::Bin(BinOp::Add, a, b))
            } else if p.eat("-") {
                Some(|a, b| Expr::Bin(BinOp::Sub, a, b))
            } else {
                None
            }
        })
    }

    fn multiplicative(&mut self) -> Result<Expr> {
        self.chain_of(Self::power, |p| {
            if p.eat("*") {
                Some(|a, b| Expr::Bin(BinOp::Mul, a, b))
            } else if p.eat("/") {
                Some(|a, b| Expr::Bin(BinOp::Div, a, b))
            } else if p.eat("%") {
                Some(|a, b| Expr::Bin(BinOp::Mod, a, b))
            } else {
                None
            }
        })
    }

    fn power(&mut self) -> Result<Expr> {
        self.chain_of(Self::unary, |p| p.eat("^").then_some(|a, b| Expr::Bin(BinOp::Pow, a, b)))
    }

    fn unary(&mut self) -> Result<Expr> {
        if self.eat("+") {
            return self.nested(Self::unary);
        }
        if self.eat("-") {
            if *self.peek() == Tok::BigInt {
                self.advance();
                return Ok(Expr::Lit(Value::Int(i64::MIN)));
            }
            return Ok(match self.nested(Self::unary)? {
                Expr::Lit(Value::Int(i)) if i != i64::MIN => Expr::Lit(Value::Int(-i)),
                Expr::Lit(Value::Float(f)) => Expr::Lit(Value::Float(-f)),
                e => Expr::Neg(Box::new(e)),
            });
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr> {
        let mut e = self.primary()?;
        for _ in 0..MAX_CHAIN {
            if self.eat(".") {
                e = Expr::Prop(Box::new(e), self.name("a property name")?);
            } else if self.is(":") && matches!(e, Expr::Slot(_)) {
                return Ok(Expr::HasLabels(Box::new(e), self.labels()?));
            } else if self.eat("[") {
                let start = if self.is("..") { None } else { Some(Box::new(self.expr()?)) };
                if self.eat("..") {
                    let end = if self.is("]") { None } else { Some(Box::new(self.expr()?)) };
                    e = Expr::Slice(Box::new(e), start, end);
                } else {
                    e = Expr::Index(Box::new(e), start.expect("no '..' seen"));
                }
                self.expect("]")?;
            } else {
                return Ok(e);
            }
        }
        self.err("The expression is too long")
    }

    fn primary(&mut self) -> Result<Expr> {
        let lit = |p: &mut Self, v: Value| {
            p.advance();
            Ok(Expr::Lit(v))
        };
        match self.peek().clone() {
            Tok::Int(i) => lit(self, Value::Int(i)),
            Tok::Float(f) => lit(self, Value::Float(f)),
            Tok::BigInt => self.err("Integer is too large"),
            Tok::Str(s) => lit(self, s.into()),
            Tok::Param(p) => {
                self.advance();
                Ok(Expr::Param(p))
            }
            Tok::Sym("(") => {
                if let Some(e) = self.try_pattern_predicate()? {
                    return Ok(e);
                }
                self.advance();
                let e = self.expr()?;
                self.expect(")")?;
                Ok(e)
            }
            Tok::Sym("[") => self.list(),
            Tok::Sym("{") => self.map_literal(),
            Tok::Ident { name, quoted } => {
                if !quoted {
                    if *self.peek_at(1) == Tok::Sym("(") || *self.peek_at(1) == Tok::Sym("{") {
                        if let Some(e) = self.call(&name)? {
                            return Ok(e);
                        }
                    } else if name.eq_ignore_ascii_case("true") {
                        return lit(self, Value::Bool(true));
                    } else if name.eq_ignore_ascii_case("false") {
                        return lit(self, Value::Bool(false));
                    } else if name.eq_ignore_ascii_case("null") {
                        return lit(self, Value::Null);
                    } else if name.eq_ignore_ascii_case("CASE") && self.lookup(&name).is_none() {
                        return self.case();
                    }
                }
                match self.lookup(&name) {
                    Some(s) => {
                        self.advance();
                        Ok(Expr::Slot(s))
                    }
                    None => self.err(format!("Variable {name} is not defined")),
                }
            }
            _ => self.unexpected("an expression"),
        }
    }

    /// `(a)-[:KNOWS]->(b)` used as a condition. Backtracks if this is just a parenthesis.
    fn try_pattern_predicate(&mut self) -> Result<Option<Expr>> {
        let (pos, scope) = (self.pos, self.scope.len());
        let bound = self.bound();
        let pattern = self.chain();
        let introduced = self.scope.len() > scope;
        let has_map = |p: &PathPat| {
            p.nodes.iter().any(|n| n.prop_map.is_some()) || p.rels.iter().any(|r| r.prop_map.is_some())
        };
        self.scope.truncate(scope);
        match pattern {
            Ok(p) if !p.rels.is_empty() && !has_map(&p) => {
                if introduced {
                    return self.err_at(
                        "A pattern used as a condition cannot introduce variables; use EXISTS { ... }",
                        self.toks[pos].span.start,
                    );
                }
                Ok(Some(Expr::Exists(Box::new(SubPattern {
                    paths: vec![p],
                    filter: None,
                    bound,
                    plan: OnceLock::new(),
                }))))
            }
            _ => {
                self.pos = pos;
                Ok(None)
            }
        }
    }

    fn list(&mut self) -> Result<Expr> {
        self.expect("[")?;
        if matches!(self.peek(), Tok::Ident { .. }) && self.is_kw_at(1, "IN") {
            let save = (self.pos, self.scope.len());
            let var = self.ident("a variable")?;
            self.advance();
            let list = Box::new(self.additive()?);
            // `[x IN list]` with a bound x could also be a one-element list holding a boolean.
            let plain_list = self.is("]") && self.lookup(&var).is_some();
            if !plain_list && (self.is("|") || self.is_kw("WHERE") || self.is("]")) {
                let slot = self.declare(var);
                let filter = if self.eat_kw("WHERE") { Some(Box::new(self.expr()?)) } else { None };
                let map = if self.eat("|") { Some(Box::new(self.expr()?)) } else { None };
                self.scope.truncate(save.1);
                self.expect("]")?;
                return Ok(Expr::ListComp { slot, list, filter, map });
            }
            self.pos = save.0;
        }
        let mut v = Vec::new();
        if !self.eat("]") {
            loop {
                v.push(self.expr()?);
                if !self.eat(",") {
                    break;
                }
            }
            self.expect("]")?;
        }
        Ok(Expr::List(v))
    }

    fn map_literal(&mut self) -> Result<Expr> {
        self.expect("{")?;
        let mut v = Vec::new();
        if !self.eat("}") {
            loop {
                let key = match self.peek().clone() {
                    Tok::Str(s) => {
                        self.advance();
                        self.intern(&s)
                    }
                    _ => self.name("a property name")?,
                };
                self.expect(":")?;
                v.push((key, self.expr()?));
                if !self.eat(",") {
                    break;
                }
            }
            self.expect("}")?;
        }
        Ok(Expr::Map(v))
    }

    fn case(&mut self) -> Result<Expr> {
        self.advance();
        let subject = if self.is_kw("WHEN") { None } else { Some(Box::new(self.expr()?)) };
        let mut whens = Vec::new();
        while self.eat_kw("WHEN") {
            let c = self.expr()?;
            self.expect_kw("THEN")?;
            whens.push((c, self.expr()?));
        }
        if whens.is_empty() {
            return self.unexpected("WHEN");
        }
        let default = if self.eat_kw("ELSE") { Some(Box::new(self.expr()?)) } else { None };
        self.expect_kw("END")?;
        Ok(Expr::Case { subject, whens, default })
    }

    /// Function calls and call-like syntax. `None` if `name` is not callable here.
    fn call(&mut self, name: &str) -> Result<Option<Expr>> {
        let at = self.offset();
        let lower = name.to_ascii_lowercase();
        if *self.peek_at(1) == Tok::Sym("{") {
            if lower != "exists" {
                return Ok(None);
            }
            self.advance();
            self.advance();
            self.eat_kw("MATCH");
            let scope = self.scope.len();
            let sub = self.match_body()?;
            self.scope.truncate(scope);
            self.expect("}")?;
            return Ok(Some(Expr::Exists(Box::new(sub))));
        }
        self.advance();
        self.advance();
        let quant = match lower.as_str() {
            "all" => Some(Quant::All),
            "any" => Some(Quant::Any),
            "none" => Some(Quant::None),
            "single" => Some(Quant::Single),
            _ => None,
        };
        if let Some(kind) = quant {
            let var = self.ident("a variable")?;
            self.expect_kw("IN")?;
            let list = Box::new(self.expr()?);
            self.expect_kw("WHERE")?;
            let slot = self.declare(var);
            let pred = Box::new(self.expr()?);
            self.scope.pop();
            self.expect(")")?;
            return Ok(Some(Expr::Quant { kind, slot, list, pred }));
        }
        let agg = match lower.as_str() {
            "count" => Some(AggKind::Count),
            "sum" => Some(AggKind::Sum),
            "avg" => Some(AggKind::Avg),
            "min" => Some(AggKind::Min),
            "max" => Some(AggKind::Max),
            "collect" => Some(AggKind::Collect),
            _ => None,
        };
        if let Some(kind) = agg {
            if !self.aggs_allowed {
                return self.err_at(format!("{lower}() is only allowed in WITH, RETURN and ORDER BY, and not inside another aggregate"), at);
            }
            if kind == AggKind::Count && self.eat("*") {
                self.expect(")")?;
                return Ok(Some(Expr::Agg { kind, distinct: false, arg: None }));
            }
            let distinct = self.eat_kw("DISTINCT");
            self.aggs_allowed = false;
            let arg = self.expr();
            self.aggs_allowed = true;
            let arg = Some(Box::new(arg?));
            self.expect(")")?;
            return Ok(Some(Expr::Agg { kind, distinct, arg }));
        }
        let mut args = Vec::new();
        if !self.eat(")") {
            loop {
                args.push(self.expr()?);
                if !self.eat(",") {
                    break;
                }
            }
            self.expect(")")?;
        }
        if lower == "exists" && args.len() == 1 {
            // exists(n.prop) and exists((a)-->(b)).
            return Ok(Some(match args.remove(0) {
                e @ Expr::Exists(_) => e,
                e => Expr::Not(Box::new(Expr::IsNull(Box::new(e)))),
            }));
        }
        match functions::find(&lower) {
            None => self.err_at(format!("Unknown function {name}()"), at),
            Some((id, f)) if (f.min..=f.max).contains(&args.len()) => Ok(Some(Expr::Func(id, args))),
            Some(_) => self.err_at(format!("Wrong number of arguments for {name}()"), at),
        }
    }
}

/// In `RETURN n, count(n) ORDER BY count(n)`, `n` resolves to the new column; point it back at
/// the original variable so the whole expression can be recognised by `replace_items`.
fn undo_renames(e: &mut Expr, items: &[(Expr, String)], slots: &[(String, Slot)]) {
    if let Expr::Slot(s) = e {
        if let Some(i) = slots.iter().position(|(_, n)| n == s)
            && let Expr::Slot(old) = items[i].0
        {
            *s = old;
        }
        return;
    }
    e.children_mut().into_iter().for_each(|c| undo_renames(c, items, slots));
}

/// Lets ORDER BY refer to a returned expression, e.g. `RETURN n.age ORDER BY n.age`.
fn replace_items(e: &mut Expr, items: &[(Expr, String)], slots: &[(String, Slot)]) {
    if let Some(i) = items.iter().position(|(item, _)| item == e) {
        *e = Expr::Slot(slots[i].1);
        return;
    }
    e.children_mut().into_iter().for_each(|c| replace_items(c, items, slots));
}
