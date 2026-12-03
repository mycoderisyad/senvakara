//! Reading `SV_DETAIL` lines. Pure and strict: a line over 512 bytes, an
//! unknown kind or key, or a key outside `[a-z][a-z0-9_]{0,23}` is ignored;
//! values are percent-decoded and cleaned like a health detail; at most 32
//! lines count per node and 64 KiB per host.

use super::{
    DetailKind, NodeDetail, MAX_DETAIL_BYTES, MAX_DETAIL_LINE, MAX_DETAIL_LINES, MAX_DETAIL_VALUE,
};
use std::collections::BTreeMap;

const MARK: &str = "SV_DETAIL ";
const SECTION: &str = "SV_DETAILS ";
const END: &str = "SV_DETAILS_END";
const MAX_KEY: usize = 24;

/// The details of each probe of a [`super::detail_batch`], by index. Lines
/// before the first section, after its end or in a section out of range
/// count for nothing, and so do root-only kinds, which the batch never
/// asks for; the byte cap covers every section together.
pub fn parse_detail_batch(output: &str, count: usize) -> Vec<Vec<NodeDetail>> {
    let mut sections: Vec<Vec<&str>> = vec![Vec::new(); count];
    let mut current: Option<usize> = None;
    let mut budget = MAX_DETAIL_BYTES;
    for line in output.lines() {
        if line == END {
            current = None;
            continue;
        }
        if let Some(n) = line.strip_prefix(SECTION) {
            current = n.trim().parse().ok().filter(|i| *i < count);
            continue;
        }
        let Some(i) = current else {
            continue;
        };
        if !line.starts_with(MARK) || sections[i].len() >= MAX_DETAIL_LINES {
            continue;
        }
        if line.len() > budget {
            break;
        }
        budget -= line.len();
        sections[i].push(line);
    }
    sections
        .iter()
        .map(|lines| {
            let mut found = parse_details(lines);
            found.retain(|d| !d.kind.root_only());
            found
        })
        .collect()
}

/// The details of one node from its lines, grouped by kind in the order
/// each kind first appears. At most [`MAX_DETAIL_LINES`] lines count.
pub fn parse_details(lines: &[&str]) -> Vec<NodeDetail> {
    let mut out: Vec<NodeDetail> = Vec::new();
    for line in lines
        .iter()
        .filter(|l| l.starts_with(MARK))
        .take(MAX_DETAIL_LINES)
    {
        let Some((kind, row)) = parse_line(line) else {
            continue;
        };
        match out.iter_mut().find(|d| d.kind == kind) {
            Some(detail) => detail.rows.push(row),
            None => out.push(NodeDetail {
                kind,
                rows: vec![row],
            }),
        }
    }
    out
}

/// One `SV_DETAIL <kind> <k>=<v> ...` line; `None` when it is too long, of
/// an unknown kind, or carries no known key.
fn parse_line(line: &str) -> Option<(DetailKind, BTreeMap<String, String>)> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.len() > MAX_DETAIL_LINE {
        return None;
    }
    let mut words = line.strip_prefix(MARK)?.split(' ');
    let kind = DetailKind::parse(words.next()?)?;
    let mut row = BTreeMap::new();
    for word in words {
        let Some((key, value)) = word.split_once('=') else {
            continue;
        };
        if !valid_key(key) || !kind.keys().contains(&key) {
            continue;
        }
        row.insert(key.to_string(), clean(&decode(value)));
    }
    (!row.is_empty()).then_some((kind, row))
}

fn valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && key.len() <= MAX_KEY
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// `%XX` sequences as bytes; anything else as it is. A broken sequence is
/// kept as text.
fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One line of printable text of at most [`MAX_DETAIL_VALUE`] bytes, as a
/// health detail is cleaned: control characters become spaces.
fn clean(text: &str) -> String {
    let one: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let one = one.trim();
    if one.len() <= MAX_DETAIL_VALUE {
        return one.to_string();
    }
    let mut cut = MAX_DETAIL_VALUE - 3;
    while !one.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}...", &one[..cut])
}
