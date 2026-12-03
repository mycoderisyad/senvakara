//! The two reads that need root, shown only after the user pressed their button (ADR-038): the
//! firewall rules as a small table and the last log lines as plain text. The backend caps them
//! (32 rows, 20 journal lines); the caps here keep the screen safe whatever arrives.

use senvakara_app::{DetailKind, NodeDetail};

use super::MAX_ROWS;

/// Journal lines the backend asks for; never more are shown.
pub const MAX_LOG_LINES: usize = 20;

/// Firewall rules as three columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    pub heads: [&'static str; 3],
    pub rows: Vec<[String; 3]>,
    /// A sentence when there are no rules to list ("No firewall is active.").
    pub note: String,
    pub more: usize,
}

fn rows_of(
    details: &[NodeDetail],
    kind: DetailKind,
) -> Vec<&std::collections::BTreeMap<String, String>> {
    details
        .iter()
        .filter(|d| d.kind == kind)
        .flat_map(|d| &d.rows)
        .collect()
}

/// A rule line of `ufw status numbered` ("[ 1] 22/tcp   ALLOW IN   Anywhere") as To, Action and
/// From; `None` for the header lines around the rules.
fn ufw_columns(line: &str) -> Option<[String; 3]> {
    let rest = line.trim_start().strip_prefix('[')?;
    let (number, rest) = rest.split_once(']')?;
    if number.trim().parse::<u32>().is_err() {
        return None;
    }
    // Columns are separated by two or more spaces; single spaces stay inside a column.
    let mut cols: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut spaces = 0;
    for c in rest.trim().chars() {
        if c == ' ' {
            spaces += 1;
            continue;
        }
        if spaces >= 2 && !current.is_empty() {
            cols.push(std::mem::take(&mut current));
        } else if spaces == 1 {
            current.push(' ');
        }
        spaces = 0;
        current.push(c);
    }
    if !current.is_empty() {
        cols.push(current);
    }
    let first = cols.first().cloned().unwrap_or_default();
    let last = if cols.len() > 1 {
        cols.last().cloned().unwrap_or_default()
    } else {
        String::new()
    };
    let middle = if cols.len() > 2 {
        cols[1..cols.len() - 1].join(" ")
    } else {
        String::new()
    };
    Some([first, middle, last])
}

/// The firewall rules the root read found; `None` when it printed no firewall rows at all.
pub fn rules(details: &[NodeDetail]) -> Option<Rules> {
    let rows = rows_of(details, DetailKind::Fw);
    let first = rows.first()?;
    let get = |row: &std::collections::BTreeMap<String, String>, key: &str| {
        row.get(key).cloned().unwrap_or_default()
    };
    let tool = get(first, "tool");
    let (heads, mut table, empty) = match tool.as_str() {
        "ufw" => (
            ["To", "Action", "From"],
            rows.iter()
                .filter_map(|r| ufw_columns(&get(r, "line")))
                .collect::<Vec<_>>(),
            "ufw is active and lists no rules.",
        ),
        "firewalld" => (
            ["Zone", "Ports", "Services"],
            rows.iter()
                .map(|r| [get(r, "zone"), get(r, "ports"), get(r, "services")])
                .collect(),
            "firewalld is active and lists no zones.",
        ),
        _ => (
            ["To", "Action", "From"],
            Vec::new(),
            "No firewall is active on this host.",
        ),
    };
    let more = table.len().saturating_sub(MAX_ROWS);
    table.truncate(MAX_ROWS);
    let note = if table.is_empty() { empty } else { "" };
    Some(Rules {
        heads,
        rows: table,
        note: note.into(),
        more,
    })
}

/// The journal lines of the root read, at most [`MAX_LOG_LINES`]; `None` when it printed none.
pub fn log_lines(details: &[NodeDetail]) -> Option<Vec<String>> {
    let lines: Vec<String> = rows_of(details, DetailKind::Journal)
        .into_iter()
        .filter_map(|row| row.get("line").cloned())
        .take(MAX_LOG_LINES)
        .collect();
    (!lines.is_empty()).then_some(lines)
}
