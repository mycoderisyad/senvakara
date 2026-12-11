//! Writing a query back as text for the search box.

use super::{Filter, Term};
use crate::logline::Level;

impl Term {
    /// The term as the parser reads it back: a negated label is written with
    /// `!=`, other negated terms with a leading `-`.
    pub(super) fn to_text(&self) -> String {
        let minus = if self.negated { "-" } else { "" };
        match &self.filter {
            Filter::Label(label, value) => {
                let op = if self.negated { "!=" } else { "=" };
                format!("{}{op}{}", label.name(), quote_value(value, false))
            }
            Filter::Text(needle) => format!("{minus}{}", quote_value(&needle.text, true)),
            Filter::Regex(pattern) => format!("{minus}/{}/", escape_slashes(&pattern.source)),
            Filter::Levels(set) => {
                let op = if self.negated { "!=" } else { "=" };
                let names: Vec<&str> = set.levels().map(Level::name).collect();
                format!("level{op}{}", names.join(","))
            }
            Filter::MinLevel(level) => format!("{minus}level>={}", level.name()),
        }
    }
}

/// A value as a bare word when the parser reads it back unchanged, else
/// quoted. A text word with `=` is quoted so it is not read as a label.
fn quote_value(value: &str, is_text: bool) -> String {
    let bare = !value.is_empty()
        && !value
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\\' || (is_text && c == '='))
        && !(is_text && (value.starts_with('-') || value.starts_with('/')));
    if bare {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// Writes a pattern between slashes: a bare `/` becomes `\/`, escape pairs
/// stay as they are.
fn escape_slashes(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push('\\');
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '/' => out.push_str("\\/"),
            other => out.push(other),
        }
    }
    out
}
