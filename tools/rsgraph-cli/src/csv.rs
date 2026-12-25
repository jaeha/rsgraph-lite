//! RFC 4180 CSV reading and the typing of cells.

use rsgraph::Value;

/// Splits CSV text into records. Quoted fields may contain commas, quotes and newlines.
/// Blank lines are skipped.
pub fn parse(text: &str) -> Result<Vec<Vec<String>>, String> {
    let mut chars = text.strip_prefix('\u{feff}').unwrap_or(text).chars().peekable();
    let (mut rows, mut row, mut field) = (Vec::new(), Vec::new(), String::new());
    let (mut quoted, mut was_quoted) = (false, false);
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => quoted = false,
                c => field.push(c),
            }
            continue;
        }
        match c {
            '"' if field.is_empty() && !was_quoted => (quoted, was_quoted) = (true, true),
            ',' => {
                row.push(std::mem::take(&mut field));
                was_quoted = false;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                if !row.is_empty() || !field.is_empty() || was_quoted {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                was_quoted = false;
            }
            c => field.push(c),
        }
    }
    if quoted {
        return Err("a quoted field is never closed".into());
    }
    if !row.is_empty() || !field.is_empty() || was_quoted {
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

/// Guesses the type of a cell. Text that would change if read as a number (`007`, `+1`)
/// stays text.
pub fn infer(s: &str) -> Value {
    match s {
        "true" => return true.into(),
        "false" => return false.into(),
        _ => {}
    }
    let digits = s.strip_prefix('-').unwrap_or(s);
    let plain = digits.starts_with(|c: char| c.is_ascii_digit())
        && !(digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0."));
    if plain {
        if let Ok(i) = s.parse::<i64>() {
            return i.into();
        }
        // Integers too large for 64 bits stay text rather than losing digits.
        if s.contains(['.', 'e', 'E'])
            && let Ok(f) = s.parse::<f64>()
            && f.is_finite()
        {
            return f.into();
        }
    }
    s.into()
}

#[derive(Clone, Copy)]
pub enum Kind {
    Auto,
    String,
    Int,
    Float,
    Bool,
}

/// A column header: `name` or `name:type`.
pub fn column(header: &str) -> (&str, Kind) {
    match header.rsplit_once(':') {
        Some((name, "string")) => (name, Kind::String),
        Some((name, "int")) => (name, Kind::Int),
        Some((name, "float")) => (name, Kind::Float),
        Some((name, "bool")) => (name, Kind::Bool),
        _ => (header, Kind::Auto),
    }
}

/// An empty cell means "no value".
pub fn cell(s: &str, kind: Kind) -> Result<Value, String> {
    if s.is_empty() {
        return Ok(Value::Null);
    }
    let bad = |what: &str| format!("'{s}' is not {what}");
    Ok(match kind {
        Kind::Auto => infer(s),
        Kind::String => s.into(),
        Kind::Int => s.parse::<i64>().map_err(|_| bad("an integer"))?.into(),
        Kind::Float => s.parse::<f64>().map_err(|_| bad("a number"))?.into(),
        Kind::Bool => s.parse::<bool>().map_err(|_| bad("true or false"))?.into(),
    })
}
