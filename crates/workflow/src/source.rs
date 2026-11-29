//! A node that takes its source from another node (ADR-032): the Deploy from
//! GitHub node builds the repository a GitHub repository node names. The
//! manifest names the source module, the graph links the two with one "uses
//! the service of" connection, and the run hands the source node's public
//! settings to the scripts as `SV_SOURCE_*`. The deploy key travels the other
//! way: `key.sh` prints it on the host and Senvakara registers it on GitHub,
//! so the access token never reaches the host.

use crate::graph::{EdgeKind, Workflow};
use crate::module::{Executor, Manifest, Module};
use crate::params::{exports, ParamValue};
use crate::Catalog;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The line `key.sh` prints the public deploy key on.
const KEY_MARKER: &str = "SV_DEPLOY_KEY ";
const KEY_TYPE: &str = "ssh-ed25519";
/// Base64 of the fixed head of an ed25519 public key blob: the length and
/// the name `ssh-ed25519`, then the length of the 32-byte key.
const ED25519_HEAD: &str = "AAAAC3NzaC1lZDI1NTE5AAAAI";
/// The blob is 51 bytes, which is 68 base64 characters with no padding.
const ED25519_BODY_LEN: usize = 68;
const MAX_KEY_COMMENT: usize = 64;

/// Manifest rules for `source` and `key.sh`. Whether the named module exists
/// and talks to GitHub is checked once the whole catalog is in (see
/// [`Catalog::bundled`]).
pub(crate) fn check_manifest(m: &Manifest, files: &BTreeMap<String, String>) -> Result<(), String> {
    if let Some(source) = &m.source {
        if m.executor != Executor::SshScript || m.user_scripts {
            return Err(format!(
                "module {}: only bundled ssh_script modules take a source",
                m.id
            ));
        }
        if source == &m.id {
            return Err(format!(
                "module {}: a module cannot be its own source",
                m.id
            ));
        }
    } else if files.contains_key("key.sh") {
        return Err(format!(
            "module {}: key.sh belongs to a module with a source",
            m.id
        ));
    }
    Ok(())
}

/// Every `source` names a GitHub module of the catalog. Run once the whole
/// catalog is in: modules load in folder order, so a deploy module comes
/// before the integration module it names.
pub(crate) fn check_catalog(catalog: &Catalog) -> Result<(), String> {
    for m in catalog.by_category().values().flatten() {
        let Some(source) = &m.manifest.source else {
            continue;
        };
        let is_github = catalog
            .get(source)
            .is_some_and(|s| s.manifest.executor == Executor::Github);
        if !is_github {
            return Err(format!(
                "module {}: source {source} is not a github module of the catalog",
                m.manifest.id
            ));
        }
    }
    Ok(())
}

/// The id of the node `node_id` takes its source from: the one node of
/// module `source` with a "uses the service of" connection into it. Other
/// such connections are fine. The error is a sentence for the canvas.
pub(crate) fn source_node(
    wf: &Workflow,
    modules: &HashMap<&str, &Module>,
    catalog: &Catalog,
    node_id: &str,
    source: &str,
) -> Result<String, String> {
    let found: BTreeSet<&str> = wf
        .edges
        .iter()
        .filter(|e| e.kind == EdgeKind::DependsOn && e.to == node_id && e.from != node_id)
        .filter(|e| {
            modules
                .get(e.from.as_str())
                .is_some_and(|m| m.manifest.id == source)
        })
        .map(|e| e.from.as_str())
        .collect();
    let name = catalog.get(source).map_or(source, |m| &m.manifest.name);
    let mut found = found.into_iter();
    match (found.next(), found.next()) {
        (Some(one), None) => Ok(one.to_string()),
        (None, _) => Err(format!(
            "connect a {name} node to this node with \"uses the service of\""
        )),
        (Some(_), Some(_)) => Err(format!(
            "connect only one {name} node to this node with \"uses the service of\""
        )),
    }
}

/// `export SV_SOURCE_<NAME>='…'` lines for the source node's settings, in
/// map order. Secrets are left out: the access token stays on this PC.
///
/// Fails when a value holds a NUL byte, which checked values never do.
pub fn source_exports(values: &BTreeMap<String, ParamValue>) -> Result<String, String> {
    let public = crate::secrets::without_secrets(values);
    exports("SV_SOURCE_", &public, &BTreeMap::new())
}

/// The public deploy key from the output of `key.sh`: its one line
/// `SV_DEPLOY_KEY ssh-ed25519 <base64> [comment]`, returned as
/// `ssh-ed25519 <base64> [comment]`. Only a plain ed25519 key is taken,
/// because that line is registered on GitHub as it is.
///
/// Fails with a sentence when there is no such line, more than one, another
/// key type, options before the key, a malformed key or more than a plain
/// comment after it.
pub fn parse_deploy_key(output: &str) -> Result<String, String> {
    let mut lines = output
        .lines()
        .filter_map(|line| line.trim_end_matches('\r').strip_prefix(KEY_MARKER));
    let line = match (lines.next(), lines.next()) {
        (Some(line), None) => line,
        (None, _) => return Err("key.sh printed no deploy key".into()),
        (Some(_), Some(_)) => return Err("key.sh printed more than one deploy key".into()),
    };
    let mut words = line.split_whitespace();
    if words.next() != Some(KEY_TYPE) {
        return Err("the deploy key is not a plain ssh-ed25519 key".into());
    }
    let body = words.next().unwrap_or("");
    let body_ok = body.len() == ED25519_BODY_LEN
        && body.starts_with(ED25519_HEAD)
        && body
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/'));
    if !body_ok {
        return Err("the deploy key is not a valid ssh-ed25519 public key".into());
    }
    let comment = words.next();
    let comment_ok = comment.is_none_or(|c| {
        c.len() <= MAX_KEY_COMMENT
            && c.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '@' | '-'))
    });
    if !comment_ok || words.next().is_some() {
        return Err("the deploy key line holds more than a key and a short comment".into());
    }
    Ok(match comment {
        Some(c) => format!("{KEY_TYPE} {body} {c}"),
        None => format!("{KEY_TYPE} {body}"),
    })
}

#[cfg(test)]
mod tests;
