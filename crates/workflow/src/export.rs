//! Moving a workflow between machines as a JSON file (ADR-040). A file never
//! carries a host, a device or a secret, and nothing in it is trusted when it
//! comes back in: bindings and secret settings are removed again, scripts
//! wait for the user's review (ADR-030), and every id is made new.

use crate::graph::{Permissions, Workflow, GRAPH_VERSION};
use crate::load::{load_graph, LoadError};
use crate::module::{ParamKind, Permission};
use crate::Catalog;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::fmt;

/// The `format` of every exported file.
pub const FORMAT: &str = "senvakara-workflow";
/// Version of the envelope around the graph. Bump it when the envelope
/// changes meaning; the graph inside has its own version.
pub const FORMAT_VERSION: u32 = 1;
/// The largest file [`import`] reads.
pub const MAX_IMPORT_BYTES: usize = 4 * 1024 * 1024;
/// Same limit as a saved workflow's name.
const MAX_NAME_CHARS: usize = 120;
const MAX_SHOWN_CHARS: usize = 40;
const MAX_SHOWN_IDS: usize = 5;

/// A workflow read from a file, ready to be saved as a new one.
#[derive(Debug, Clone, PartialEq)]
pub struct Imported {
    /// The name in the file, cleaned up; never empty.
    pub name: String,
    pub workflow: Workflow,
    /// Short sentences for the user: what to do before the first run.
    pub notes: Vec<String>,
}

/// Why a file could not be imported; each reads as a sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    TooLarge,
    NotJson,
    /// JSON, but not a Senvakara workflow file.
    WrongFormat,
    /// The file, or the graph in it, has a newer version than this build.
    Newer,
    /// It claims to be a workflow but does not fit the format; the reason is
    /// the parser's.
    Unreadable(String),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("the file is larger than 4 MB, too big for a workflow"),
            Self::NotJson => f.write_str("the file is not a Senvakara workflow (it is not JSON)"),
            Self::WrongFormat => f.write_str("the file is not a Senvakara workflow"),
            Self::Newer => f.write_str("this file was made by a newer Senvakara"),
            Self::Unreadable(reason) => {
                write!(f, "the workflow in the file is not readable ({reason})")
            }
        }
    }
}

impl std::error::Error for ImportError {}

/// The file text for `wf` under `name`: pretty JSON, an envelope around the
/// graph. The graph holds no host or device (every binding is removed; an
/// anchor keeps its module, title and position) and no secret setting (every
/// setting the module declares as a secret is removed, whatever it holds).
/// A node whose module this catalog does not know loses all its settings,
/// because there is no telling which are secret. Script overrides, the
/// viewport and the permissions stay as they are ([`import`] does not take
/// the permissions back).
pub fn export(wf: &Workflow, name: &str, catalog: &Catalog) -> String {
    let mut graph = wf.clone();
    graph.version = GRAPH_VERSION;
    strip(&mut graph, catalog);
    let envelope = json!({
        "format": FORMAT,
        "format_version": FORMAT_VERSION,
        "name": name,
        "exported_by": env!("CARGO_PKG_VERSION"),
        "graph": graph,
    });
    format!("{envelope:#}\n")
}

/// Removes what must never travel: bindings and secret settings.
fn strip(wf: &mut Workflow, catalog: &Catalog) {
    for node in &mut wf.nodes {
        node.binding = None;
        match catalog.get(&node.module) {
            Some(module) => node.params.retain(|name, _| {
                !module
                    .param(name)
                    .is_some_and(|spec| spec.kind == ParamKind::Secret)
            }),
            None => node.params.clear(),
        }
    }
}

/// Reads a file made by [`export`] (or by hand) into a workflow that is safe
/// to save as a new one.
///
/// The graph goes through [`load_graph`], so an older graph is migrated and
/// a newer one refused. Whatever the file says, nothing is granted (the
/// permissions come back as the default), no node keeps a binding or a
/// secret setting, every script a node carries is marked unreviewed, and
/// every node and group gets a new id (connections and inputs follow;
/// one that points at something not in the file is left out). A node whose
/// module this catalog lacks is kept and reported in the notes.
///
/// # Errors
///
/// [`ImportError`] for a file over [`MAX_IMPORT_BYTES`], text that is not a
/// Senvakara workflow, or one from a newer Senvakara.
pub fn import(text: &str, catalog: &Catalog) -> Result<Imported, ImportError> {
    if text.len() > MAX_IMPORT_BYTES {
        return Err(ImportError::TooLarge);
    }
    let mut envelope: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|_| ImportError::NotJson)?;
    if envelope.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(ImportError::WrongFormat);
    }
    match envelope.get("format_version").and_then(Value::as_u64) {
        Some(v) if v > u64::from(FORMAT_VERSION) => return Err(ImportError::Newer),
        Some(v) if v >= 1 => {}
        _ => {
            return Err(ImportError::Unreadable(
                "the format version is missing or not a number".into(),
            ))
        }
    }
    let graph = envelope
        .get_mut("graph")
        .map(Value::take)
        .filter(|g| !g.is_null())
        .ok_or_else(|| ImportError::Unreadable("the file has no graph".into()))?;
    let mut workflow = load_graph(graph).map_err(|e| match e {
        LoadError::Newer => ImportError::Newer,
        LoadError::Unreadable(reason) => ImportError::Unreadable(reason),
    })?;

    strip(&mut workflow, catalog);
    for node in &mut workflow.nodes {
        node.unreviewed = node.scripts.keys().cloned().collect();
        // A setting the module runs as a command is code from the file too
        // (ADR-040, amended 2026-12-04).
        let executed = catalog
            .get(&node.module)
            .map(|m| m.manifest.params.iter().filter(|p| p.executes))
            .into_iter()
            .flatten();
        for p in executed {
            let mark = crate::review::param_mark(&p.name);
            if crate::review::mark_is_live(node, &mark) {
                node.unreviewed.insert(mark);
            }
        }
    }
    // A file never grants anything: the user turns permissions on (SECURITY §6).
    let asked = permissions_asked(&std::mem::take(&mut workflow.permissions));
    let left_out = renumber(&mut workflow, catalog);
    let notes = notes(&workflow, catalog, left_out, asked);
    Ok(Imported {
        name: clean_name(envelope.get("name")),
        workflow,
        notes,
    })
}

fn clean_name(name: Option<&Value>) -> String {
    let name: String = name
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let name = name.trim();
    if name.is_empty() {
        "Imported workflow".to_string()
    } else {
        name.to_string()
    }
}

/// Gives every node `n1`, `n2`, .. and every group `g1`, `g2`, .. in file
/// order, and rewrites connections, inputs and `host_node` settings to
/// match. When two nodes share an id the connections follow the first.
/// Returns how many connections and inputs pointed at a node that is not in
/// the graph and were removed.
fn renumber(wf: &mut Workflow, catalog: &Catalog) -> usize {
    let mut new_id: HashMap<String, String> = HashMap::new();
    for (i, node) in wf.nodes.iter_mut().enumerate() {
        let fresh = format!("n{}", i + 1);
        new_id
            .entry(std::mem::replace(&mut node.id, fresh.clone()))
            .or_insert(fresh);
    }
    for (i, group) in wf.groups.iter_mut().enumerate() {
        group.id = format!("g{}", i + 1);
    }
    let mut left_out = 0;
    let edges = wf.edges.len();
    wf.edges.retain_mut(|e| {
        let (Some(from), Some(to)) = (new_id.get(&e.from), new_id.get(&e.to)) else {
            return false;
        };
        e.from.clone_from(from);
        e.to.clone_from(to);
        true
    });
    left_out += edges - wf.edges.len();
    for node in &mut wf.nodes {
        let host_params = catalog.get(&node.module).into_iter().flat_map(|m| {
            m.manifest
                .params
                .iter()
                .filter(|p| p.kind == ParamKind::HostNode)
        });
        for spec in host_params {
            if let Some(Value::String(id)) = node.params.get_mut(&spec.name) {
                match new_id.get(id.as_str()) {
                    Some(fresh) => id.clone_from(fresh),
                    None => id.clear(),
                }
            }
        }
        node.inputs.retain(|_, source| {
            let moved = source
                .split_once('.')
                .and_then(|(from, key)| Some(format!("{}.{key}", new_id.get(from)?)));
            match moved {
                Some(text) => {
                    *source = text;
                    true
                }
                None => {
                    left_out += 1;
                    false
                }
            }
        });
    }
    left_out
}

/// What the user should know before the first run.
fn notes(wf: &Workflow, catalog: &Catalog, left_out: usize, asked: Option<String>) -> Vec<String> {
    let mut notes = Vec::new();
    let unknown: Vec<&str> = wf
        .nodes
        .iter()
        .map(|n| n.module.as_str())
        .filter(|m| catalog.get(m).is_none())
        .collect();
    if !unknown.is_empty() {
        notes.push(unknown_note(&unknown));
    }
    let marks = || wf.nodes.iter().flat_map(|n| n.unreviewed.iter());
    let commands = marks()
        .filter(|m| m.starts_with(crate::review::PARAM_MARK))
        .count();
    let scripts = marks().count() - commands;
    if scripts > 0 {
        notes.push(format!(
            "{scripts} custom script{} need{} a review before the first run",
            plural(scripts),
            if scripts == 1 { "s" } else { "" }
        ));
    }
    if commands > 0 {
        notes.push(format!(
            "{commands} command setting{} need{} a review before the first run",
            plural(commands),
            if commands == 1 { "s" } else { "" }
        ));
    }
    let modules = || wf.nodes.iter().filter_map(|n| catalog.get(&n.module));
    if modules().any(|m| m.is_anchor()) {
        notes.push("Hosts are not part of the file: choose a host for each machine".into());
    }
    let with_secrets = modules()
        .filter(|m| {
            m.manifest
                .params
                .iter()
                .any(|p| p.kind == ParamKind::Secret)
        })
        .count();
    if with_secrets > 0 {
        notes.push(format!(
            "Secrets are not part of the file: enter the secret settings of {with_secrets} node{} again",
            plural(with_secrets)
        ));
    }
    if let Some(asked) = asked {
        notes.push(format!(
            "Permissions are not taken from the file: grant what this workflow needs before the first run (the file had: {asked})"
        ));
    }
    if left_out > 0 {
        notes.push(format!(
            "{left_out} connection{} or input{} pointed at something that is not in the file and {} left out",
            plural(left_out),
            plural(left_out),
            if left_out == 1 { "was" } else { "were" }
        ));
    }
    notes
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn unknown_note(modules: &[&str]) -> String {
    let distinct: BTreeSet<String> = modules.iter().map(|m| shown(m)).collect();
    let mut list: Vec<&str> = distinct
        .iter()
        .map(String::as_str)
        .take(MAX_SHOWN_IDS)
        .collect();
    let more = distinct.len().saturating_sub(MAX_SHOWN_IDS);
    let extra = format!("and {more} more");
    if more > 0 {
        list.push(&extra);
    }
    let n = modules.len();
    format!(
        "{n} node{} {} a module this version does not have: {}",
        plural(n),
        if n == 1 { "uses" } else { "use" },
        list.join(", ")
    )
}

/// Text from a file, safe to put in a sentence: no control characters, short.
fn shown(text: &str) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    if clean.chars().count() > MAX_SHOWN_CHARS {
        let head: String = clean.chars().take(MAX_SHOWN_CHARS).collect();
        format!("{head}...")
    } else {
        clean
    }
}

/// "run as root (sudo), install / uninstall", or `None` when nothing is asked.
fn permissions_asked(p: &Permissions) -> Option<String> {
    let asked: Vec<&str> = [
        (p.root, Permission::Root),
        (p.shell, Permission::Shell),
        (p.install, Permission::Install),
        (p.network, Permission::Network),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, permission)| permission.label())
    .collect();
    (!asked.is_empty()).then(|| asked.join(", "))
}

#[cfg(test)]
mod tests;
