//! Copy, cut, paste and duplicate on the canvas (WF-PROD-13). A [`Fragment`] holds copies of the
//! selected nodes and the connections among them, placed relative to their top-left corner. It
//! lives in this app only, never on the system clipboard, and it never holds a secret: a secret
//! setting is only a Credential Manager reference, and two nodes must not share one. Pure, so
//! every rule is unit-tested without a window.

use std::collections::HashMap;

use senvakara_app::workflow::{Binding, Edge, EdgeKind, Node, ParamKind, MAX_EDGES, MAX_NODES};
use senvakara_app::{Catalog, Workflow};

use super::edit::new_node_id;

/// Copied nodes with the connections among them.
#[derive(Debug, Clone, PartialEq)]
pub struct Fragment {
    /// The nodes with their original ids, positioned relative to the fragment's top-left.
    nodes: Vec<Node>,
    /// Connections with both ends in the fragment, by original ids.
    edges: Vec<Edge>,
    /// "Runs on" links from a copied action to a machine that was not copied: (action,
    /// machine). A paste attaches the copy to that machine again while it exists.
    targets: Vec<(String, String)>,
    /// (node, setting) of each copied node's `host_node` setting that has a value. A paste points
    /// it at the copy of that SSH host node, or clears it when that node was not copied, so it
    /// never names a node of another workflow (WF-PROD-35).
    host_settings: Vec<(String, String)>,
    /// Where the top-left corner was, in world units.
    origin: (f32, f32),
}

impl Fragment {
    /// Copies the nodes `ids` names out of `wf`; None when none of them exists. Secret settings
    /// are left out, and a copied host or phone forgets which machine it stands for. Scripts
    /// marked unreviewed stay marked.
    pub fn copy(wf: &Workflow, catalog: &Catalog, ids: &[String]) -> Option<Fragment> {
        let picked: Vec<&Node> = wf.nodes.iter().filter(|n| ids.contains(&n.id)).collect();
        if picked.is_empty() {
            return None;
        }
        let left = picked.iter().map(|n| n.x).fold(f32::MAX, f32::min);
        let top = picked.iter().map(|n| n.y).fold(f32::MAX, f32::min);
        let inside = |id: &str| picked.iter().any(|n| n.id == id);
        let nodes = picked
            .iter()
            .map(|n| {
                let mut copy = (*n).clone();
                copy.x -= left;
                copy.y -= top;
                copy.params
                    .retain(|name, value| !is_secret(catalog, n, name, value));
                if matches!(
                    copy.binding,
                    Some(Binding::Host { .. } | Binding::Device { .. })
                ) {
                    copy.binding = None;
                }
                copy
            })
            .collect();
        let edges = wf
            .edges
            .iter()
            .filter(|e| inside(&e.from) && inside(&e.to))
            .cloned()
            .collect();
        let targets = wf
            .edges
            .iter()
            .filter(|e| e.kind == EdgeKind::Target && inside(&e.from) && !inside(&e.to))
            .map(|e| (e.from.clone(), e.to.clone()))
            .collect();
        let host_settings = picked
            .iter()
            .filter_map(|n| catalog.get(&n.module).map(|m| (n, m)))
            .flat_map(|(n, m)| {
                m.manifest
                    .params
                    .iter()
                    .filter(|p| p.kind == ParamKind::HostNode)
                    .filter(move |p| n.params.contains_key(&p.name))
                    .map(move |p| (n.id.clone(), p.name.clone()))
            })
            .collect();
        Some(Fragment {
            nodes,
            edges,
            targets,
            host_settings,
            origin: (left, top),
        })
    }

    /// Where the copied nodes' top-left corner was, in world units.
    pub fn origin(&self) -> (f32, f32) {
        self.origin
    }

    /// Adds a copy of the fragment to `wf` with its top-left corner at world `at`, under fresh
    /// node ids, and returns those ids in the fragment's order. Values a node takes from another
    /// copied node follow the copy. Refused, with the reason, when the workflow would hold too
    /// many nodes or connections.
    pub fn paste(&self, wf: &mut Workflow, at: (f32, f32)) -> Result<Vec<String>, String> {
        if wf.nodes.len() + self.nodes.len() > MAX_NODES {
            return Err(format!(
                "A workflow holds at most {MAX_NODES} nodes, so these {} do not fit. Delete some first.",
                self.nodes.len()
            ));
        }
        if wf.edges.len() + self.edges.len() + self.targets.len() > MAX_EDGES {
            return Err(format!(
                "A workflow holds at most {MAX_EDGES} connections, so these do not fit. Delete some first."
            ));
        }
        // Machines that are there before the paste: a pasted node may get the id of one that
        // was deleted since the copy, and must not be taken for it.
        let machines: Vec<&str> = self
            .targets
            .iter()
            .map(|(_, machine)| machine.as_str())
            .filter(|machine| wf.node(machine).is_some())
            .collect();
        let mut renamed: HashMap<&str, String> = HashMap::new();
        for node in &self.nodes {
            let id = new_node_id(wf);
            let mut copy = node.clone();
            copy.id = id.clone();
            copy.x = (at.0 + node.x).round();
            copy.y = (at.1 + node.y).round();
            wf.nodes.push(copy);
            renamed.insert(&node.id, id);
        }
        for id in renamed.values() {
            let Some(node) = wf.nodes.iter_mut().find(|n| n.id == *id) else {
                continue;
            };
            for source in node.inputs.values_mut() {
                if let Some((from, key)) = source.split_once('.') {
                    if let Some(new) = renamed.get(from) {
                        *source = format!("{new}.{key}");
                    }
                }
            }
        }
        for (old, setting) in &self.host_settings {
            let Some(copy) = renamed
                .get(old.as_str())
                .and_then(|id| wf.nodes.iter_mut().find(|n| n.id == *id))
            else {
                continue;
            };
            let moved = copy
                .params
                .get(setting)
                .and_then(|v| v.as_str())
                .and_then(|host| renamed.get(host).cloned());
            match moved {
                Some(new) => {
                    copy.params.insert(setting.clone(), serde_json::json!(new));
                }
                None => {
                    copy.params.remove(setting);
                }
            }
        }
        for edge in &self.edges {
            if let (Some(from), Some(to)) = (
                renamed.get(edge.from.as_str()),
                renamed.get(edge.to.as_str()),
            ) {
                wf.edges.push(Edge {
                    from: from.clone(),
                    to: to.clone(),
                    ..edge.clone()
                });
            }
        }
        for (action, machine) in &self.targets {
            let Some(from) = renamed.get(action.as_str()) else {
                continue;
            };
            if machines.contains(&machine.as_str()) {
                wf.edges.push(Edge {
                    from: from.clone(),
                    to: machine.clone(),
                    kind: EdgeKind::Target,
                    when: Default::default(),
                });
            }
        }
        Ok(self
            .nodes
            .iter()
            .filter_map(|n| renamed.get(n.id.as_str()).cloned())
            .collect())
    }
}

/// Whether setting `name` of `node` is a secret. A module the catalog does not know any more is
/// judged by the value: a Credential Manager reference starts with `secret-`.
fn is_secret(catalog: &Catalog, node: &Node, name: &str, value: &serde_json::Value) -> bool {
    match catalog.get(&node.module) {
        Some(module) => module
            .param(name)
            .is_some_and(|p| p.kind == ParamKind::Secret),
        None => value.as_str().is_some_and(|s| s.starts_with("secret-")),
    }
}

#[cfg(test)]
mod tests;
