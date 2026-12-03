//! Inputs between nodes (ADR-040 neighbours, WF-PROD-34): a node can take a value an earlier node
//! printed as `SV_OUT <name> <value>`; the script reads it as `SV_IN_<NAME>`. The rules of the
//! "Add input" form are here, pure and unit-tested: the name, the value name, which nodes it may
//! read from (those this node waits for, directly or not), the variable the script sees, and the
//! edit that stores it. The backend checks the same rules again before a run.

use std::collections::{BTreeMap, HashMap, HashSet};

use senvakara_app::workflow::{valid_input_name, valid_output_key, COPY_FILES, SOURCE_INPUT};
use senvakara_app::{Catalog, OutputSpec, Workflow};

use super::view::title_of;

/// The variable a script reads input `name` from: `SV_IN_VERSION` for `version`.
pub fn variable(name: &str) -> String {
    format!("SV_IN_{}", name.to_ascii_uppercase())
}

/// Why `name` cannot be a new input of a node that already has `taken`, as a sentence; `None`
/// when it can. Said under the field as the user types.
pub fn name_problem(name: &str, taken: &BTreeMap<String, String>) -> Option<String> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Some("Give the input a name, such as version or address.".into());
    };
    if !first.is_ascii_lowercase() {
        return Some("Start the name with a lowercase letter.".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Some("Use only lowercase letters, digits and _ in the name.".into());
    }
    if !valid_input_name(name) {
        return Some("Use at most 32 characters in the name.".into());
    }
    taken
        .contains_key(name)
        .then(|| format!("This node already has an input named {name}."))
}

/// Why `key` cannot name a value another node prints, or `None`.
pub fn key_problem(key: &str) -> Option<String> {
    if key.is_empty() {
        return Some("Choose a value, or type the name a script prints.".into());
    }
    (!valid_output_key(key)).then(|| {
        "A value name starts with a lowercase letter and uses lowercase letters, digits and _, up to 32."
            .to_string()
    })
}

/// The action nodes that run before `id` through its connections, directly or not, as (node id,
/// "Title (Category)") in graph order. Only these may be read from: the backend refuses a source
/// that does not run first.
pub fn upstream_nodes(wf: &Workflow, catalog: &Catalog, id: &str) -> Vec<(String, String)> {
    let mut before: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in wf.edges.iter().filter(|e| e.kind.orders()) {
        before.entry(&edge.to).or_default().push(&edge.from);
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut todo = vec![id];
    while let Some(at) = todo.pop() {
        for &from in before.get(at).into_iter().flatten() {
            if seen.insert(from) {
                todo.push(from);
            }
        }
    }
    wf.nodes
        .iter()
        .filter(|n| n.id != id && seen.contains(n.id.as_str()))
        .filter(|n| catalog.get(&n.module).is_none_or(|m| !m.is_anchor()))
        .map(|n| {
            let kind = catalog
                .get(&n.module)
                .map_or("Unknown", |m| m.manifest.category.label());
            (n.id.clone(), format!("{} ({kind})", title_of(n, catalog)))
        })
        .collect()
}

/// What an input reads, as words: "Build image, value version".
pub fn source_text(wf: &Workflow, catalog: &Catalog, source: &str) -> String {
    match source.split_once('.') {
        Some((from, key)) => {
            let name = wf
                .node(from)
                .map_or_else(|| "a removed node".to_string(), |n| title_of(n, catalog));
            format!("{name}, value {key}")
        }
        None => source.to_string(),
    }
}

/// The values node `id` is known to print before it ever ran: the outputs its manifest declares,
/// in their order. The backend adds the keys it printed in a run.
pub fn declared_outputs(wf: &Workflow, catalog: &Catalog, id: &str) -> Vec<OutputSpec> {
    wf.node(id)
        .and_then(|n| catalog.get(&n.module))
        .map(|m| {
            m.manifest
                .outputs
                .iter()
                .map(|d| OutputSpec {
                    key: d.name.clone(),
                    summary: d.summary.clone(),
                    last_value: None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Adds input `name` to node `id`, reading value `key` of node `from`. Refused, with the reason,
/// when the name or the value name is bad or `from` does not run before `id`. A Copy files node
/// that takes `from_path` from an input forgets the path typed in its setting.
///
/// # Errors
///
/// A sentence for the form when the input cannot be added.
pub fn add_input(
    wf: &mut Workflow,
    catalog: &Catalog,
    id: &str,
    name: &str,
    from: &str,
    key: &str,
) -> Result<(), String> {
    let taken = wf.node(id).map(|n| n.inputs.clone()).unwrap_or_default();
    if let Some(problem) = name_problem(name, &taken).or_else(|| key_problem(key)) {
        return Err(problem);
    }
    if !upstream_nodes(wf, catalog, id)
        .iter()
        .any(|(n, _)| n == from)
    {
        return Err("Choose a node that runs before this one.".into());
    }
    let Some(node) = wf.nodes.iter_mut().find(|n| n.id == id) else {
        return Err("This node is no longer in the workflow.".into());
    };
    node.inputs
        .insert(name.to_string(), format!("{from}.{key}"));
    if name == SOURCE_INPUT && node.module == COPY_FILES {
        node.params.remove("from_path");
    }
    Ok(())
}

/// Removes input `name` from node `id`.
pub fn remove_input(wf: &mut Workflow, id: &str, name: &str) {
    if let Some(node) = wf.nodes.iter_mut().find(|n| n.id == id) {
        node.inputs.remove(name);
    }
}

#[cfg(test)]
mod tests;
