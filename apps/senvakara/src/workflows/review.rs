//! Scripts that came in through an import (ADR-040, WF-PROD-17). A script of an imported file is
//! marked unreviewed: its card says "Review script", a run is refused, and the node's Script
//! section offers "Mark as reviewed" for each such file. Nothing here ever runs or previews a
//! script; marking is an ordinary edit, so it can be undone and is saved with the workflow.

use std::rc::Rc;

use senvakara_app::workflow::Node;
use senvakara_app::Workflow;
use slint::{ModelRc, SharedString, VecModel};

use crate::App;

/// Why a run is refused while any imported script is unreviewed.
pub(super) const RUN_REASON: &str =
    "Review the custom scripts first: open the nodes marked Review script.";

/// The script files of `node` that are marked unreviewed and still replace the bundled script.
/// A file the user restored to the bundled one has nothing left to review.
pub(super) fn pending(node: &Node) -> Vec<&str> {
    node.unreviewed
        .iter()
        .filter(|file| node.scripts.contains_key(*file))
        .map(String::as_str)
        .collect()
}

/// How many nodes of `graph` still have an unreviewed script.
pub(super) fn unreviewed_nodes(graph: &Workflow) -> usize {
    graph
        .nodes
        .iter()
        .filter(|n| !pending(n).is_empty())
        .count()
}

/// The word under a card that has unreviewed scripts. A node that also needs setup says both.
pub(super) fn card_state(needs_setup: bool) -> &'static str {
    if needs_setup {
        "Needs setup · Review script"
    } else {
        "Review script"
    }
}

/// The unreviewed files of `node` as the inspector's rows, none for most nodes. An empty
/// model is `ModelRc::default()`, so cards without any compare equal and are not redrawn.
pub(super) fn review_rows(node: &Node) -> ModelRc<SharedString> {
    let files: Vec<SharedString> = pending(node).into_iter().map(SharedString::from).collect();
    if files.is_empty() {
        return ModelRc::default();
    }
    ModelRc::new(VecModel::from(files))
}

/// Clears the unreviewed mark of `file` on node `id`; false when it was not marked.
pub(super) fn mark_reviewed(graph: &mut Workflow, id: &str, file: &str) -> bool {
    graph
        .nodes
        .iter_mut()
        .find(|n| n.id == id)
        .is_some_and(|n| n.unreviewed.remove(file))
}

impl App {
    /// "Mark as reviewed" for a script file of the selected node.
    pub(super) fn workflows_script_reviewed(self: &Rc<Self>, file: &str) {
        let id = self.workflows_selected();
        if id.is_empty() {
            return;
        }
        let marked = self
            .wf
            .open
            .borrow()
            .as_ref()
            .and_then(|o| o.graph.node(&id))
            .is_some_and(|n| pending(n).contains(&file));
        if !marked {
            return;
        }
        self.workflows_edit(|wf| {
            mark_reviewed(wf, &id, file);
        });
        self.workflows_refresh(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::edit::add_node;
    use slint::Model;

    fn imported() -> Workflow {
        let mut wf = Workflow::default();
        let id = add_node(&mut wf, "automation.custom_script", 0.0, 0.0);
        let node = wf.nodes.iter_mut().find(|n| n.id == id).unwrap();
        node.scripts.insert("apply.sh".into(), "echo hi".into());
        node.scripts.insert("check.sh".into(), "exit 0".into());
        node.unreviewed = ["apply.sh".to_string(), "check.sh".to_string()].into();
        add_node(&mut wf, "host.ssh", 300.0, 0.0);
        wf
    }

    #[test]
    fn only_nodes_with_a_marked_script_are_counted() {
        let wf = imported();
        assert_eq!(unreviewed_nodes(&wf), 1);
        assert_eq!(unreviewed_nodes(&Workflow::default()), 0);
    }

    #[test]
    fn marking_one_file_leaves_the_others_and_a_second_mark_does_nothing() {
        let mut wf = imported();
        let id = wf.nodes[0].id.clone();
        assert!(mark_reviewed(&mut wf, &id, "apply.sh"));
        assert!(!mark_reviewed(&mut wf, &id, "apply.sh"));
        assert!(!mark_reviewed(&mut wf, "nobody", "check.sh"));
        assert_eq!(review_rows(&wf.nodes[0]).row_count(), 1);
        assert!(mark_reviewed(&mut wf, &id, "check.sh"));
        assert_eq!(unreviewed_nodes(&wf), 0);
        // The script text stays; only the mark goes.
        assert_eq!(wf.nodes[0].scripts.len(), 2);
    }

    #[test]
    fn rows_list_the_files_in_name_order_and_are_empty_for_a_clean_node() {
        let wf = imported();
        let rows = review_rows(&wf.nodes[0]);
        let names: Vec<String> = (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .map(|s| s.to_string())
            .collect();
        assert_eq!(names, ["apply.sh", "check.sh"]);
        assert_eq!(review_rows(&wf.nodes[1]), ModelRc::default());
    }

    #[test]
    fn a_script_restored_to_the_bundled_one_has_nothing_left_to_review() {
        let mut wf = imported();
        wf.nodes[0].scripts.remove("apply.sh");
        assert_eq!(pending(&wf.nodes[0]), ["check.sh"]);
        wf.nodes[0].scripts.remove("check.sh");
        assert_eq!(unreviewed_nodes(&wf), 0);
    }

    #[test]
    fn the_card_says_review_script_with_or_without_a_problem() {
        assert_eq!(card_state(false), "Review script");
        assert!(card_state(true).starts_with("Needs setup"));
        assert!(card_state(true).ends_with("Review script"));
    }
}
