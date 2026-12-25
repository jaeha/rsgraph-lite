use crate::error::{Error, Result};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Tok {
    /// `quoted` identifiers (in backticks) are never keywords.
    Ident { name: String, quoted: bool },
    Param(String),
    Str(String),
    Int(i64),
    Float(f64),
    /// Integer too large for i64; only valid directly after a minus sign (i64::MIN).
    BigInt,
    Sym(&'static str),
    Eof,
}

#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub tok: Tok,
    pub span: Range<usize>,
}

const SYMBOLS: &[&str] = &[
    "<=", ">=", "<>", "+=", "..", "(", ")", "[", "]", "{", "}", ",", ":", ".", ";", "|", "+", "-",
    "*", "/", "%", "^", "=", "<", ">",
];

struct Lexer<'a> {
    src: &'a str,
    pos: usize,
}

fn err<T>(message: &str, offset: usize) -> Result<T> {
    Err(Error::Syntax { message: message.into(), offset })
}

impl Lexer<'_> {
    fn rest(&self) -> &str {
        &self.src[self.pos..]
    }
    fn take_while(&mut self, f: impl Fn(char) -> bool) -> &str {
        let start = self.pos;
        self.pos += self.rest().find(|c| !f(c)).unwrap_or(self.rest().len());
        &self.src[start..self.pos]
    }

    /// Skips one run of whitespace or one comment.
    fn skip_trivia(&mut self) -> Result<bool> {
        let start = self.pos;
        self.take_while(char::is_whitespace);
        if self.rest().starts_with("//") {
            self.take_while(|c| c != '\n');
        } else if self.rest().starts_with("/*") {
            match self.rest().find("*/") {
                Some(n) => self.pos += n + 2,
                None => return err("Unterminated comment", self.pos),
            }
        }
        Ok(self.pos > start)
    }

    fn next(&mut self) -> Result<Tok> {
        let start = self.pos;
        let Some(c) = self.rest().chars().next() else { return Ok(Tok::Eof) };
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        Ok(match c {
            'a'..='z' | 'A'..='Z' | '_' => {
                Tok::Ident { name: self.take_while(ident).into(), quoted: false }
            }
            '0'..='9' => return self.number(),
            '.' if self.rest()[1..].starts_with(|c: char| c.is_ascii_digit()) => return self.number(),
            '\'' | '"' => return self.string(c),
            '`' => Tok::Ident { name: self.backticks()?, quoted: true },
            '$' => {
                self.pos += 1;
                let name = if self.rest().starts_with('`') {
                    self.backticks()?
                } else {
                    self.take_while(ident).into()
                };
                if name.is_empty() {
                    return err("Expected a parameter name after $", start);
                }
                Tok::Param(name)
            }
            c if c.is_alphabetic() => {
                Tok::Ident { name: self.take_while(ident).into(), quoted: false }
            }
            _ => match SYMBOLS.iter().find(|s| self.rest().starts_with(**s)) {
                Some(s) => {
                    self.pos += s.len();
                    Tok::Sym(s)
                }
                None => return err(&format!("Unexpected character {c:?}"), start),
            },
        })
    }

    fn backticks(&mut self) -> Result<String> {
        let start = self.pos;
        let mut out = String::new();
        loop {
            self.pos += 1;
            let part = self.take_while(|c| c != '`');
            out.push_str(part);
            if self.rest().is_empty() {
                return err("Unterminated quoted name", start);
            }
            self.pos += 1;
            if !self.rest().starts_with('`') {
                break;
            }
            out.push('`');
        }
        if out.is_empty() { err("Empty name", start) } else { Ok(out) }
    }

    fn number(&mut self) -> Result<Tok> {
        let start = self.pos;
        if self.rest().starts_with("0x") {
            self.pos += 2;
            let digits = self.take_while(|c| c.is_ascii_hexdigit());
            return match i64::from_str_radix(digits, 16) {
                Ok(i) => Ok(Tok::Int(i)),
                Err(_) => err("Invalid hexadecimal number", start),
            };
        }
        let digit = |c: char| c.is_ascii_digit();
        self.take_while(digit);
        let mut float = false;
        // `1..3` is a range, not a float.
        if self.rest().starts_with('.') && self.rest()[1..].starts_with(digit) {
            self.pos += 1;
            self.take_while(digit);
            float = true;
        }
        if self.rest().starts_with(['e', 'E']) {
            let sign = usize::from(self.rest()[1..].starts_with(['+', '-']));
            if self.rest()[1 + sign..].starts_with(digit) {
                self.pos += 1 + sign;
                self.take_while(digit);
                float = true;
            }
        }
        if self.rest().starts_with(|c: char| c.is_alphabetic() || c == '_') {
            return err("Invalid number", start);
        }
        let text = &self.src[start..self.pos];
        if float {
            return Ok(Tok::Float(text.parse().expect("validated digits")));
        }
        match text.parse::<i64>() {
            Ok(i) => Ok(Tok::Int(i)),
            Err(_) if text == "9223372036854775808" => Ok(Tok::BigInt),
            Err(_) => err("Integer is too large", start),
        }
    }

    fn string(&mut self, quote: char) -> Result<Tok> {
        let start = self.pos;
        self.pos += 1;
        let mut out = String::new();
        loop {
            let part = self.take_while(|c| c != quote && c != '\\');
            out.push_str(part);
            let Some(c) = self.rest().chars().next() else {
                return err("Unterminated string", start);
            };
            let at = self.pos;
            self.pos += 1;
            if c == quote {
                return Ok(Tok::Str(out));
            }
            let Some(e) = self.rest().chars().next() else {
                return err("Unterminated string", start);
            };
            self.pos += e.len_utf8();
            out.push(match e {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'b' => '\u{8}',
                'f' => '\u{c}',
                '\\' | '\'' | '"' | '`' => e,
                'u' => {
                    let hex = self.rest().get(..4).unwrap_or("");
                    match u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
                        Some(c) => {
                            self.pos += 4;
                            c
                        }
                        None => return err("Invalid \\u escape", at),
                    }
                }
                _ => return err("Unknown escape sequence", at),
            });
        }
    }
}

pub(crate) fn lex(src: &str) -> Result<Vec<Token>> {
    let mut l = Lexer { src, pos: 0 };
    let mut out = Vec::new();
    loop {
        while l.skip_trivia()? {}
        let start = l.pos;
        let tok = l.next()?;
        let done = tok == Tok::Eof;
        out.push(Token { tok, span: start..l.pos });
        if done {
            return Ok(out);
        }
    }
}

/// Token classes for syntax highlighting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Keyword,
    Name,
    Label,
    Function,
    Parameter,
    String,
    Number,
    Symbol,
    Comment,
    /// Text that cannot be tokenized, for example an unterminated string.
    Invalid,
}

const KEYWORDS: &[&str] = &[
    "ALL", "AND", "ANY", "AS", "ASC", "ASCENDING", "BY", "CASE", "CONSTRAINT", "CONTAINS", "CREATE",
    "DELETE", "DESC", "DESCENDING", "DETACH", "DISTINCT", "DROP", "ELSE", "END", "ENDS", "EXISTS",
    "FALSE", "FOR", "IF", "IN", "INDEX", "INDEXES", "IS", "LIMIT", "MATCH", "MERGE", "NONE", "NOT",
    "NULL", "ON", "OPTIONAL", "OR", "ORDER", "REMOVE", "REQUIRE", "RETURN", "SET", "SHOW", "SINGLE",
    "SKIP", "STARTS", "THEN", "TRUE", "UNIQUE", "UNWIND", "WHEN", "WHERE", "WITH", "XOR",
];

/// Splits a query into coloured spans. Whitespace is not reported; never fails.
pub fn highlight(src: &str) -> Vec<(Range<usize>, TokenKind)> {
    let mut l = Lexer { src, pos: 0 };
    let mut out: Vec<(Range<usize>, TokenKind)> = Vec::new();
    let mut after_colon = false;
    loop {
        l.take_while(char::is_whitespace);
        let start = l.pos;
        let step = l.skip_trivia();
        if let Ok(true) = step {
            out.push((start..l.pos, TokenKind::Comment));
            continue;
        }
        let tok = step.and_then(|_| l.next());
        let kind = match &tok {
            Err(_) => {
                out.push((start..src.len(), TokenKind::Invalid));
                return out;
            }
            Ok(Tok::Eof) => return out,
            Ok(Tok::Ident { .. }) if after_colon => TokenKind::Label,
            Ok(Tok::Ident { name, quoted: false }) => {
                if KEYWORDS.contains(&name.to_ascii_uppercase().as_str()) {
                    TokenKind::Keyword
                } else if l.rest().starts_with('(') {
                    TokenKind::Function
                } else {
                    TokenKind::Name
                }
            }
            Ok(Tok::Ident { .. }) => TokenKind::Name,
            Ok(Tok::Param(_)) => TokenKind::Parameter,
            Ok(Tok::Str(_)) => TokenKind::String,
            Ok(Tok::Int(_) | Tok::Float(_) | Tok::BigInt) => TokenKind::Number,
            Ok(Tok::Sym(_)) => TokenKind::Symbol,
        };
        after_colon = matches!(tok, Ok(Tok::Sym(":" | "|")));
        out.push((start..l.pos, kind));
    }
}
