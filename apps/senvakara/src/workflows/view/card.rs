//! Node cards: title, category, machine and state in words, and what a card says about its
//! step in the last run.

use std::collections::HashMap;

use senvakara_app::workflow::{awaits_review, EdgeKind, Node};
use senvakara_app::{Catalog, Workflow};

use super::Machines;
use crate::workflows::geometry::{node_rect, View};
use crate::workflows::icons;
use crate::workflows::review::{card_state, pending, review_rows};
use crate::WfNode;

pub fn icon_of(module: &str) -> &'static str {
    match module {
        "host.ssh" => "host",
        "host.this_pc" => "pc",
        "android.device" => "device",
        "automation.custom_script" => "script",
        _ => "action",
    }
}

/// The title a node shows: its own, or its module's name.
pub fn title_of(node: &Node, catalog: &Catalog) -> String {
    if !node.title.is_empty() {
        return node.title.clone();
    }
    catalog
        .get(&node.module)
        .map(|m| m.manifest.name.clone())
        .unwrap_or_else(|| node.module.clone())
}

/// The anchor an action is connected to, if any.
pub fn target_of<'a>(wf: &'a Workflow, id: &str) -> Option<&'a Node> {
    wf.edges
        .iter()
        .find(|e| e.kind == EdgeKind::Target && e.from == id)
        .and_then(|e| wf.node(&e.to))
}

/// One card: title, category, machine and state in words. It is not lifted; a drag marks that.
pub fn node_row(
    wf: &Workflow,
    node: &Node,
    catalog: &Catalog,
    machines: &Machines,
    problems: &HashMap<String, Vec<String>>,
    view: &View,
    selected: bool,
) -> WfNode {
    let module = catalog.get(&node.module);
    let anchor = module.is_some_and(|m| m.is_anchor());
    let machine = if anchor {
        node.binding.as_ref().and_then(|b| machines.of(b))
    } else {
        target_of(wf, &node.id)
            .and_then(|t| t.binding.as_ref())
            .and_then(|b| machines.of(b))
    };
    // A GitHub node runs on no machine: its line is the repository, until it is asked.
    let no_machine = module.is_some_and(crate::workflows::repo::needs_no_machine);
    let detail = match (&machine, anchor) {
        _ if no_machine => crate::workflows::repo::card_line(node, None),
        (Some(m), _) => m.name.clone(),
        (None, true) if node.binding.is_some() => "No longer in the inventory".into(),
        (None, true) => "Not chosen".into(),
        // Connected to a host or device node that has no machine chosen yet.
        (None, false) => match target_of(wf, &node.id) {
            Some(t) => format!("On {}", title_of(t, catalog)),
            None => "Not connected to a machine".into(),
        },
    };
    let has_problem = problems.get(&node.id).is_some_and(|p| !p.is_empty());
    let review = review_rows(node);
    let unreviewed = awaits_review(node);
    let (tone, state) = if unreviewed {
        // An imported script is not run before the user read it (ADR-040): said on the card.
        let scripts = !pending(node).is_empty();
        ("attention", card_state(has_problem, scripts).to_string())
    } else if has_problem {
        ("attention", "Needs setup".to_string())
    } else if anchor {
        match &machine {
            Some(m) if m.reachable => ("live", m.state.clone()),
            Some(m) => ("idle", m.state.clone()),
            None => ("attention", "Needs setup".into()),
        }
    } else if no_machine {
        ("idle", "Not checked yet".to_string())
    } else {
        ("idle", "Not run yet".into())
    };
    let r = node_rect(view, node.x, node.y);
    // node icons (WF-PROD-32): a module the catalog does not know keeps the old icon by kind.
    let glyph = module.map(|m| icons::image(icons::resolve(&m.manifest)));
    WfNode {
        id: node.id.clone().into(),
        title: title_of(node, catalog).into(),
        kind: module
            .map(|m| m.manifest.category.label())
            .unwrap_or("Unknown")
            .into(),
        detail: detail.into(),
        icon: icon_of(&node.module).into(),
        hue: if anchor {
            machine.as_ref().map_or(0, |m| m.hue)
        } else {
            0
        },
        anchor,
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
        selected,
        lifted: false,
        tone: tone.into(),
        state_text: state.into(),
        custom: module.is_some_and(|m| !m.manifest.user_scripts)
            && !node.scripts.is_empty()
            && !unreviewed,
        review,
        // node icons (WF-PROD-32)
        has_glyph: glyph.is_some(),
        glyph: glyph.unwrap_or_default(),
        // contextual monitoring (WF-PROD-33): set by the canvas, which knows the node states
        summary: Default::default(),
    }
}

/// (tone, word) a card shows for its step in the last run of the workflow.
pub fn last_run_state(status: &str, changed: Option<bool>) -> (&'static str, &'static str) {
    match (status, changed) {
        ("succeeded", Some(false)) => ("live", "Up to date"),
        ("succeeded", _) => ("live", "Done in the last run"),
        ("failed", _) => ("attention", "Failed in the last run"),
        ("cancelled", _) => ("idle", "Cancelled in the last run"),
        ("skipped", _) => ("idle", "Skipped in the last run"),
        ("running", _) => ("busy", "Running"),
        _ => ("idle", "Not run yet"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::setup;
    use super::*;
    use crate::workflows::edit::{add_node, connect};
    use senvakara_app::workflow::Binding;

    #[test]
    fn cards_say_what_is_missing_and_where_actions_run() {
        let (mut wf, catalog, machines) = setup();
        let none = HashMap::new();
        let view = View::default();
        let host = node_row(&wf, &wf.nodes[0], &catalog, &machines, &none, &view, false);
        assert_eq!(
            (host.detail.as_str(), host.state_text.as_str()),
            ("Not chosen", "Needs setup")
        );
        let action = node_row(&wf, &wf.nodes[1], &catalog, &machines, &none, &view, true);
        assert_eq!(action.detail, "Not connected to a machine");
        assert!(action.selected);
        assert_eq!(
            (action.icon.as_str(), action.kind.as_str()),
            ("script", "Automation")
        );

        wf.nodes[0].binding = Some(Binding::Host {
            host_id: "h1".into(),
        });
        connect(&mut wf, &catalog, "n2", "n1").unwrap();
        let host = node_row(&wf, &wf.nodes[0], &catalog, &machines, &none, &view, false);
        assert_eq!(
            (host.tone.as_str(), host.state_text.as_str(), host.hue),
            ("live", "Connected", 3)
        );
        let action = node_row(&wf, &wf.nodes[1], &catalog, &machines, &none, &view, false);
        assert_eq!(
            (action.detail.as_str(), action.state_text.as_str()),
            ("Fedora", "Not run yet")
        );
        // Connected to a host node whose machine is not chosen: it says which node.
        wf.nodes[0].binding = None;
        let action = node_row(&wf, &wf.nodes[1], &catalog, &machines, &none, &view, false);
        assert_eq!(action.detail, "On SSH host");
        wf.nodes[0].binding = Some(Binding::Host {
            host_id: "h1".into(),
        });

        let mut problems = HashMap::new();
        problems.insert(
            "n2".to_string(),
            vec!["Write the apply script.".to_string()],
        );
        let action = node_row(
            &wf,
            &wf.nodes[1],
            &catalog,
            &machines,
            &problems,
            &view,
            false,
        );
        assert_eq!(
            (action.tone.as_str(), action.state_text.as_str()),
            ("attention", "Needs setup")
        );

        // A host deleted from Hosts is named as such, not silently dropped.
        wf.nodes[0].binding = Some(Binding::Host {
            host_id: "gone".into(),
        });
        let host = node_row(&wf, &wf.nodes[0], &catalog, &machines, &none, &view, false);
        assert_eq!(host.detail, "No longer in the inventory");
    }

    #[test]
    fn a_card_with_an_imported_script_says_review_script_until_it_is_marked() {
        let (mut wf, catalog, machines) = setup();
        wf.nodes[1]
            .scripts
            .insert("apply.sh".into(), "echo hi".into());
        wf.nodes[1].unreviewed.insert("apply.sh".into());
        let none = HashMap::new();
        let view = View::default();
        let row = node_row(&wf, &wf.nodes[1], &catalog, &machines, &none, &view, false);
        assert_eq!(
            (row.tone.as_str(), row.state_text.as_str(), row.custom),
            ("attention", "Review script", false)
        );
        assert_eq!(slint::Model::row_count(&row.review), 1);
        // A node that also needs setup says both.
        let mut problems = HashMap::new();
        problems.insert("n2".to_string(), vec!["Choose a host.".to_string()]);
        let row = node_row(
            &wf,
            &wf.nodes[1],
            &catalog,
            &machines,
            &problems,
            &view,
            false,
        );
        assert_eq!(row.state_text, "Needs setup · Review script");
        wf.nodes[1].unreviewed.clear();
        let row = node_row(&wf, &wf.nodes[1], &catalog, &machines, &none, &view, false);
        assert_eq!(
            (row.tone.as_str(), row.state_text.as_str()),
            ("idle", "Not run yet")
        );
        assert_eq!(slint::Model::row_count(&row.review), 0);
    }

    #[test]
    fn a_repository_card_names_the_repository_and_needs_no_machine() {
        let (mut wf, catalog, machines) = setup();
        let id = add_node(&mut wf, "integration.github_repo", 0.0, 100.0);
        let none = HashMap::new();
        let view = View::default();
        let card = |wf: &Workflow| {
            let node = wf.node(&id).unwrap();
            node_row(wf, node, &catalog, &machines, &none, &view, false)
        };
        let row = card(&wf);
        assert_eq!(
            (
                row.detail.as_str(),
                row.state_text.as_str(),
                row.tone.as_str()
            ),
            ("Repository not set", "Not checked yet", "idle")
        );
        assert_eq!(row.kind, "Integration");
        wf.nodes[2]
            .params
            .insert("repo".into(), serde_json::json!("octo-org/shop-api"));
        wf.nodes[2]
            .params
            .insert("branch".into(), serde_json::json!("release/2.0"));
        assert_eq!(card(&wf).detail, "octo-org/shop-api · release/2.0");
    }

    #[test]
    fn cards_name_their_result_in_the_last_run() {
        assert_eq!(
            last_run_state("succeeded", Some(false)),
            ("live", "Up to date")
        );
        assert_eq!(
            last_run_state("succeeded", Some(true)),
            ("live", "Done in the last run")
        );
        assert_eq!(
            last_run_state("succeeded", None),
            ("live", "Done in the last run")
        );
        assert_eq!(last_run_state("failed", Some(true)).0, "attention");
        assert_eq!(last_run_state("skipped", None).1, "Skipped in the last run");
        assert_eq!(last_run_state("pending", None), ("idle", "Not run yet"));
    }
}
