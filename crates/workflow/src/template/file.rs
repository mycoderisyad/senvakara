//! The template file format (`templates/*.toml`) and the checks a file must
//! pass. A bad file is a build-time mistake, so the checks name the file and
//! the bundled-templates test runs them all.

use crate::graph::{valid_id, EdgeKind, When, MAX_NODES, MAX_TITLE_LEN};
use crate::module::ParamKind;
use crate::Catalog;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

include!(concat!(env!("OUT_DIR"), "/templates.rs"));

const MAX_NAME_LEN: usize = 60;
const MAX_SUMMARY_LEN: usize = 200;
const MAX_CATEGORY_LEN: usize = 40;

/// One template file as written.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Template {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub category: String,
    #[serde(default)]
    pub nodes: Vec<NodeDef>,
    #[serde(default)]
    pub edges: Vec<EdgeDef>,
}

/// A node of a template. An anchor (a host) is a placeholder for the machine
/// the user chooses; an action says which placeholder it runs on with `on`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NodeDef {
    pub key: String,
    pub module: String,
    #[serde(default)]
    pub title: String,
    /// Non-secret settings only.
    #[serde(default)]
    pub params: BTreeMap<String, serde_json::Value>,
    /// The key of the anchor this action runs on.
    #[serde(default)]
    pub on: Option<String>,
    /// Position relative to the template's own origin; give both on every
    /// node or on none (then the auto layout decides).
    #[serde(default)]
    pub x: Option<f32>,
    #[serde(default)]
    pub y: Option<f32>,
}

/// An order connection between two actions of a template.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EdgeDef {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    #[serde(default)]
    pub when: When,
}

impl Template {
    /// Whether `node` stands for a machine.
    pub fn is_anchor(&self, node: &NodeDef, catalog: &Catalog) -> bool {
        catalog.get(&node.module).is_some_and(|m| m.is_anchor())
    }

    /// Indices of the machine placeholders, in file order.
    pub fn anchors(&self, catalog: &Catalog) -> Vec<usize> {
        (0..self.nodes.len())
            .filter(|&i| self.is_anchor(&self.nodes[i], catalog))
            .collect()
    }
}

/// Every bundled file as `(file name, text)`.
pub(super) fn bundled() -> &'static [(&'static str, &'static str)] {
    BUNDLED_TEMPLATES
}

/// Reads and checks one template file. The error names the file.
pub(super) fn parse(file: &str, text: &str, catalog: &Catalog) -> Result<Template, String> {
    let template: Template =
        toml::from_str(text).map_err(|e| format!("templates/{file}: {}", e.message()))?;
    check(&template, file, catalog).map_err(|reason| format!("templates/{file}: {reason}"))?;
    Ok(template)
}

fn check(t: &Template, file: &str, catalog: &Catalog) -> Result<(), String> {
    if file.strip_suffix(".toml") != Some(t.id.as_str()) || !valid_id(&t.id) {
        return Err(format!("the id `{}` must match the file name", t.id));
    }
    for (what, text, max) in [
        ("name", &t.name, MAX_NAME_LEN),
        ("summary", &t.summary, MAX_SUMMARY_LEN),
        ("category", &t.category, MAX_CATEGORY_LEN),
    ] {
        if text.trim().is_empty() || text.chars().count() > max {
            return Err(format!("the {what} needs 1 to {max} characters"));
        }
    }
    if t.nodes.is_empty() || t.nodes.len() > MAX_NODES {
        return Err(format!("a template holds 1 to {MAX_NODES} nodes"));
    }
    let mut keys = BTreeSet::new();
    for node in &t.nodes {
        if !valid_id(&node.key) {
            return Err(format!("the key `{}` is not a safe id", node.key));
        }
        if !keys.insert(node.key.as_str()) {
            return Err(format!("the key `{}` is used twice", node.key));
        }
    }
    for node in &t.nodes {
        check_node(t, node, catalog)?;
    }
    let any_placed = t.nodes.iter().any(|n| n.x.is_some() || n.y.is_some());
    let all_placed = t.nodes.iter().all(|n| n.x.is_some() && n.y.is_some());
    if any_placed && !all_placed {
        return Err("give x and y to every node, or to none".into());
    }
    if t.nodes
        .iter()
        .any(|n| n.x.is_some_and(|v| !v.is_finite()) || n.y.is_some_and(|v| !v.is_finite()))
    {
        return Err("a position is not a number".into());
    }
    check_edges(t, catalog)
}

fn check_node(t: &Template, node: &NodeDef, catalog: &Catalog) -> Result<(), String> {
    let key = &node.key;
    let module = catalog
        .get(&node.module)
        .ok_or_else(|| format!("node `{key}` uses the unknown module `{}`", node.module))?;
    if node.title.chars().count() > MAX_TITLE_LEN {
        return Err(format!("the title of node `{key}` is too long"));
    }
    for name in node.params.keys() {
        match module.param(name) {
            None => {
                return Err(format!(
                    "node `{key}` sets `{name}`, which {} has no such setting",
                    node.module
                ))
            }
            Some(spec) if spec.kind == ParamKind::Secret => {
                return Err(format!(
                    "node `{key}` gives the secret setting `{name}` a value; templates never hold secrets"
                ))
            }
            Some(_) => {}
        }
    }
    let runs_on = module.manifest.executor.runs_on();
    match (
        &node.on,
        module.is_anchor(),
        module.manifest.executor.needs_target(),
    ) {
        (Some(_), true, _) => Err(format!("anchor `{key}` cannot run on another machine")),
        (None, false, true) => Err(format!("node `{key}` needs `on` to name its machine")),
        (Some(_), false, false) => Err(format!("node `{key}` runs on no machine, remove `on`")),
        (Some(on), false, true) => {
            let target = t
                .nodes
                .iter()
                .find(|n| &n.key == on)
                .and_then(|n| catalog.get(&n.module))
                .filter(|m| m.is_anchor())
                .ok_or_else(|| format!("node `{key}` runs on `{on}`, which is not an anchor"))?;
            if target
                .manifest
                .binds
                .is_some_and(|kind| runs_on.contains(&kind))
            {
                Ok(())
            } else {
                Err(format!("node `{key}` cannot run on `{on}`"))
            }
        }
        _ => Ok(()),
    }
}

fn check_edges(t: &Template, catalog: &Catalog) -> Result<(), String> {
    let by_key: BTreeMap<&str, &NodeDef> = t.nodes.iter().map(|n| (n.key.as_str(), n)).collect();
    let mut seen = BTreeSet::new();
    for edge in &t.edges {
        let (Some(from), Some(to)) = (by_key.get(edge.from.as_str()), by_key.get(edge.to.as_str()))
        else {
            return Err(format!(
                "the connection {} -> {} points at a missing key",
                edge.from, edge.to
            ));
        };
        if !edge.kind.orders() {
            return Err("connections give the order; the machine is the node's `on`".into());
        }
        if edge.from == edge.to {
            return Err(format!("`{}` cannot connect to itself", edge.from));
        }
        if t.is_anchor(from, catalog) || t.is_anchor(to, catalog) {
            return Err("order connections link two actions, not machines".into());
        }
        if !seen.insert((edge.from.as_str(), edge.to.as_str(), edge.kind as u8)) {
            return Err(format!(
                "the connection {} -> {} is listed twice",
                edge.from, edge.to
            ));
        }
    }
    Ok(())
}
