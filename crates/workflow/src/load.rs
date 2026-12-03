//! Reading a stored graph (ADR-040). The version is checked first: a graph
//! from a newer Senvakara is refused, an older one is migrated to the
//! current format, so nothing else in the app sees a version 1 graph.

use crate::graph::{valid_id, Workflow, GRAPH_VERSION, MAX_NODE_ID_LEN};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;

/// Why a stored graph could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// The graph carries a version this build does not know.
    Newer,
    /// The text is not a workflow; the reason is the parser's.
    Unreadable(String),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Newer => f.write_str("this workflow was made by a newer Senvakara"),
            Self::Unreadable(reason) => write!(f, "the workflow is not readable ({reason})"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Turns a stored graph into a current-version [`Workflow`]. A missing
/// version means version 1.
///
/// # Errors
///
/// [`LoadError::Newer`] when the version is above [`GRAPH_VERSION`],
/// [`LoadError::Unreadable`] when the value does not fit the format.
pub fn load_graph(value: Value) -> Result<Workflow, LoadError> {
    let version = match value.get("version") {
        None | Some(Value::Null) => 1,
        Some(v) => v
            .as_u64()
            .ok_or_else(|| LoadError::Unreadable("the version is not a number".into()))?,
    };
    if version > u64::from(GRAPH_VERSION) {
        return Err(LoadError::Newer);
    }
    let mut wf: Workflow =
        serde_json::from_value(value).map_err(|e| LoadError::Unreadable(e.to_string()))?;
    if version < 2 {
        migrate_v1(&mut wf);
    }
    // A review mark that names nothing could never be cleared in the editor
    // (amended 2026-12-04).
    crate::review::drop_dead_marks(&mut wf);
    Ok(wf)
}

/// [`load_graph`] for JSON text.
///
/// # Errors
///
/// The same as [`load_graph`], plus [`LoadError::Unreadable`] for text that
/// is not JSON.
pub fn load_graph_str(text: &str) -> Result<Workflow, LoadError> {
    let value = serde_json::from_str(text).map_err(|e| LoadError::Unreadable(e.to_string()))?;
    load_graph(value)
}

/// Version 1 to 2: every field new in 2 has a default, so only the ids need
/// work. A node id outside the safe set gets a fresh safe one and the
/// connections that ended at it follow. When two nodes share one unsafe id,
/// each gets its own new id and the connections follow the first.
fn migrate_v1(wf: &mut Workflow) {
    let mut taken: HashSet<String> = wf
        .nodes
        .iter()
        .filter(|n| valid_id(&n.id))
        .map(|n| n.id.clone())
        .collect();
    let mut renamed: HashMap<String, String> = HashMap::new();
    for node in &mut wf.nodes {
        if valid_id(&node.id) {
            continue;
        }
        let fresh = fresh_id(&node.id, &taken);
        taken.insert(fresh.clone());
        let old = std::mem::replace(&mut node.id, fresh.clone());
        renamed.entry(old).or_insert(fresh);
    }
    for edge in &mut wf.edges {
        for end in [&mut edge.from, &mut edge.to] {
            if let Some(fresh) = renamed.get(end.as_str()) {
                end.clone_from(fresh);
            }
        }
    }
    wf.version = GRAPH_VERSION;
}

/// A safe id close to `old` that is not in `taken`: unsafe characters turn
/// into `_`, and `_2`, `_3`, .. is added when the name is already used.
fn fresh_id(old: &str, taken: &HashSet<String>) -> String {
    let mut base: String = old
        .chars()
        .take(MAX_NODE_ID_LEN)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if base.is_empty() {
        base.push_str("node");
    }
    let mut candidate = base.clone();
    let mut n = 2;
    while taken.contains(&candidate) {
        let suffix = format!("_{n}");
        candidate = format!(
            "{}{suffix}",
            &base[..base.len().min(MAX_NODE_ID_LEN - suffix.len())]
        );
        n += 1;
    }
    candidate
}

#[cfg(test)]
mod tests;
