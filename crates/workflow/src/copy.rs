//! The Copy files node (WF-PROD-35): Senvakara itself copies one file or
//! one folder from a path on another SSH host of the workflow into a folder
//! on the host the node runs on, through this PC, then compares the SHA-256
//! of every file on both hosts. This module holds the rules the graph is
//! checked with and the fixed checksum script; the app does the copy.
//!
//! The source host is named by a `host_node` setting: the id of an SSH host
//! node of the same workflow, so the graph keeps no address and an import
//! renumbers it with the node.

use crate::graph::{Binding, Node, Workflow};
use crate::module::{Module, ParamKind};
use crate::params::ParamValue;
use std::collections::BTreeMap;

/// The module id of the Copy files node.
pub const COPY_FILES: &str = "automation.copy_files";
/// Largest copy a node may allow, in bytes (20 GiB).
pub const COPY_HARD_MAX_BYTES: u64 = 20 * 1024 * 1024 * 1024;
/// The input that, when set, replaces the source path setting.
pub const SOURCE_INPUT: &str = "from_path";
/// Files a copied folder may hold; more cannot be verified in one exec.
pub const COPY_MAX_FILES: usize = 50_000;
const MAX_PATH: usize = 4096;

/// SHA-256 of a file (one line ending in `-`) or of every regular file below
/// a folder (`./relative/path`, sorted), as the signed-in user, with
/// `sha256sum` or else `shasum -a 256`. `$1` the path. Exit 3: no tool, 4:
/// no such file or folder. Reviewed text, not built from input.
pub const SUM_SCRIPT: &str = r#"exec </dev/null
p=$1
if command -v sha256sum >/dev/null 2>&1; then set -- sha256sum
elif command -v shasum >/dev/null 2>&1; then set -- shasum -a 256
else echo "neither sha256sum nor shasum is installed" >&2; exit 3; fi
if [ -d "$p" ]; then
  cd -- "$p" || exit 4
  find . -type f -print0 | LC_ALL=C sort -z | xargs -0 -r "$@" --
elif [ -f "$p" ]; then
  "$@" <"$p"
else
  echo "no such file or folder" >&2
  exit 4
fi
"#;

/// What is wrong with `path` as a copy path, as a sentence naming `label`:
/// it must be absolute, one line without control characters, and have no
/// `..` part.
pub fn copy_path_problem(label: &str, path: &str) -> Option<String> {
    if !path.starts_with('/') {
        return Some(format!("{label} must be a full path starting with /"));
    }
    if path.len() > MAX_PATH || path.contains(char::is_control) {
        return Some(format!(
            "{label} must be one line of at most {MAX_PATH} characters"
        ));
    }
    if path.split('/').any(|part| part == "..") {
        return Some(format!("{label} may not contain .."));
    }
    None
}

/// The SSH host a `host_node` value names: the binding of that node of the
/// workflow when it is an SSH host node.
pub fn host_of_node<'a>(wf: &'a Workflow, node_id: &str) -> Option<&'a str> {
    match wf.node(node_id)?.binding.as_ref()? {
        Binding::Host { host_id } => Some(host_id),
        _ => None,
    }
}

/// What is wrong with node `node` of module `m` beyond its settings: every
/// `host_node` setting must name an SSH host node of the workflow, and a
/// Copy files node must run on an SSH host and have both paths.
pub(crate) fn node_problem(
    wf: &Workflow,
    node: &Node,
    m: &Module,
    target: Option<&Binding>,
    params: &BTreeMap<String, ParamValue>,
) -> Option<String> {
    for spec in m
        .manifest
        .params
        .iter()
        .filter(|p| p.kind == ParamKind::HostNode)
    {
        if let Some(ParamValue::Text(id)) = params.get(&spec.name) {
            if host_of_node(wf, id).is_none() {
                return Some(format!(
                    "{} must name an SSH host node of this workflow",
                    spec.label
                ));
            }
        }
    }
    if m.manifest.id != COPY_FILES {
        return None;
    }
    if !matches!(target, Some(Binding::Host { .. })) {
        return Some("Copy files runs on an SSH host; connect it to one".into());
    }
    match params.get("from_path") {
        Some(ParamValue::Text(path)) => {
            if let Some(problem) = copy_path_problem("The source path", path) {
                return Some(problem);
            }
        }
        _ if node.inputs.contains_key(SOURCE_INPUT) => {}
        _ => {
            return Some(
                "set the source path, or take it from an earlier node as the input from_path"
                    .into(),
            )
        }
    }
    match params.get("dest_path") {
        Some(ParamValue::Text(path)) => copy_path_problem("The destination folder", path),
        _ => Some("set the destination folder".into()),
    }
}

/// The files of one checksum listing, by relative path (`-` for a single
/// file), each with its lowercase hex SHA-256.
///
/// # Errors
///
/// A sentence when a line is not `<64 hex> <space><space or *><name>`, or
/// the listing names more than [`COPY_MAX_FILES`] files.
pub fn parse_sums(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        // An escaped name (backslash or newline in it) starts the line with `\`.
        let line = line.strip_prefix('\\').unwrap_or(line);
        let (hash, rest) = line
            .split_at_checked(64)
            .ok_or("a checksum line is too short")?;
        let name = rest
            .strip_prefix("  ")
            .or_else(|| rest.strip_prefix(" *"))
            .ok_or("a checksum line has no file name")?;
        if !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("a checksum is not hexadecimal".into());
        }
        let name = name.strip_prefix("./").unwrap_or(name);
        out.insert(name.to_string(), hash.to_ascii_lowercase());
        if out.len() > COPY_MAX_FILES {
            return Err(format!("more than {COPY_MAX_FILES} files to verify"));
        }
    }
    Ok(out)
}

/// Compares the checksums of the source with those at the destination;
/// files only at the destination do not count. Returns how many files
/// match, or a sentence naming the first file that does not.
pub fn compare_sums(
    source: &BTreeMap<String, String>,
    dest: &BTreeMap<String, String>,
) -> Result<usize, String> {
    for (name, hash) in source {
        let shown = if name == "-" { "the file" } else { name };
        match dest.get(name) {
            None => return Err(format!("{shown} is missing at the destination")),
            Some(other) if other != hash => {
                return Err(format!("{shown} has another SHA-256 at the destination"))
            }
            Some(_) => {}
        }
    }
    Ok(source.len())
}

#[cfg(test)]
mod tests;
