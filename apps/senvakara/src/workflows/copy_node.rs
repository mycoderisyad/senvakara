//! The Copy files node in the UI (WF-PROD-35): which SSH hosts its "Copy from host" setting
//! offers, what the run confirmation says about it, and whether its source path is taken from an
//! input. Pure, so the rules are unit-tested without a window; the backend copies and verifies.

use senvakara_app::workflow::{BindKind, Binding};
use senvakara_app::{Catalog, Workflow};

use super::view::{target_of, title_of};

/// Said when the workflow has no second SSH host to copy from.
pub const ADD_A_HOST: &str = "Add a second SSH host to copy from.";
/// Said when a second SSH host node is there but stands for no host yet.
pub const CHOOSE_A_HOST: &str = "Choose a host in the other SSH host node first.";

/// What the "Copy from host" picker offers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostPick {
    /// (node id, "Title · Host name") of each other SSH host node that has a host, in graph order.
    pub choices: Vec<(String, String)>,
    /// A sentence for when there is nothing to pick; empty otherwise.
    pub note: String,
}

fn is_host_anchor(catalog: &Catalog, module: &str) -> bool {
    catalog
        .get(module)
        .is_some_and(|m| m.manifest.binds == Some(BindKind::Host))
}

/// The SSH host nodes `node_id` may copy from: every host node of the workflow that has a host,
/// except the one the node runs on and any other node standing for that same host. `name_of`
/// gives a host's display name from its id.
pub fn host_choices(
    wf: &Workflow,
    catalog: &Catalog,
    node_id: &str,
    name_of: impl Fn(&str) -> Option<String>,
) -> HostPick {
    let own = target_of(wf, node_id);
    let own_host = match own.and_then(|n| n.binding.as_ref()) {
        Some(Binding::Host { host_id }) => Some(host_id.as_str()),
        _ => None,
    };
    let anchors: Vec<_> = wf
        .nodes
        .iter()
        .filter(|n| is_host_anchor(catalog, &n.module))
        .filter(|n| own.is_none_or(|o| o.id != n.id))
        .collect();
    let choices: Vec<(String, String)> = anchors
        .iter()
        .filter_map(|n| match n.binding.as_ref()? {
            Binding::Host { host_id } if Some(host_id.as_str()) != own_host => {
                let name = name_of(host_id).unwrap_or_else(|| "a host no longer in Hosts".into());
                Some((n.id.clone(), format!("{} · {name}", title_of(n, catalog))))
            }
            _ => None,
        })
        .collect();
    let note = if !choices.is_empty() {
        ""
    } else if anchors.is_empty() {
        ADD_A_HOST
    } else {
        CHOOSE_A_HOST
    };
    HostPick {
        choices,
        note: note.into(),
    }
}

/// The run confirmation's line about a Copy files step: where it copies from and to, and how.
pub fn copy_fact(title: &str, from: &str, to: &str) -> (String, String) {
    (
        "Copy".into(),
        format!(
            "{title} copies from {from} to {to}, relayed through this PC and verified by SHA-256 on both hosts"
        ),
    )
}

#[cfg(test)]
mod tests;
