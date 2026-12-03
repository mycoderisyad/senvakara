//! Scripts and commands that came in through an import (ADR-040, WF-PROD-17). A script of an
//! imported file is marked unreviewed: its card says "Review script", a run is refused, and the
//! node's Script section offers "Mark as reviewed" for each such file. Nothing here ever runs or
//! previews a script; marking is an ordinary edit, so it can be undone and is saved with the
//! workflow.
//!
//! Amended 2026-12-04: a setting whose value runs as a command (`executes = true`, such as the
//! build command of Deploy from GitHub) is marked the same way when it came from a file. Its
//! field in Settings says "Review this command" with the value shown and its own "Mark as
//! reviewed"; typing a new value clears the mark, because the user then wrote it.

use std::rc::Rc;

use senvakara_app::workflow::{awaits_review, param_mark, pending_marks, Mark, Node};
use senvakara_app::Workflow;
use slint::{ModelRc, SharedString, VecModel};

use crate::App;

/// Why a run is refused while any imported script or command is unreviewed.
pub(super) const RUN_REASON: &str =
    "Review the imported scripts and commands first: open the nodes marked Review.";

/// The script files of `node` that are marked unreviewed and still replace the bundled script.
/// A file the user restored to the bundled one has nothing left to review.
pub(super) fn pending(node: &Node) -> Vec<&str> {
    pending_marks(node)
        .filter_map(|m| match m {
            Mark::Script(file) => Some(file),
            Mark::Param(_) => None,
        })
        .collect()
}

/// Whether setting `name` of `node` came from a file, runs as a command and is not reviewed.
pub(super) fn param_pending(node: &Node, name: &str) -> bool {
    pending_marks(node).any(|m| m == Mark::Param(name))
}

/// How many nodes of `graph` still have an unreviewed script or command.
pub(super) fn unreviewed_nodes(graph: &Workflow) -> usize {
    graph.nodes.iter().filter(|n| awaits_review(n)).count()
}

/// The word under a card that has unreviewed scripts (or only commands, `scripts` false). A
/// node that also needs setup says both.
pub(super) fn card_state(needs_setup: bool, scripts: bool) -> &'static str {
    match (needs_setup, scripts) {
        (true, true) => "Needs setup · Review script",
        (true, false) => "Needs setup · Review command",
        (false, true) => "Review script",
        (false, false) => "Review command",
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

/// Clears the unreviewed mark `mark` (a script file, or `param:<name>`) on node `id`; false
/// when it was not marked.
pub(super) fn mark_reviewed(graph: &mut Workflow, id: &str, mark: &str) -> bool {
    graph
        .nodes
        .iter_mut()
        .find(|n| n.id == id)
        .is_some_and(|n| n.unreviewed.remove(mark))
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

    /// "Mark as reviewed" for a command setting of the selected node.
    pub(super) fn workflows_param_reviewed(self: &Rc<Self>, name: &str) {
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
            .is_some_and(|n| param_pending(n, name));
        if !marked {
            return;
        }
        self.workflows_edit(|wf| {
            mark_reviewed(wf, &id, &param_mark(name));
        });
        self.workflows_refresh(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::edit::{add_node, set_param};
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

    fn deploy() -> Workflow {
        let mut wf = Workflow::default();
        let id = add_node(&mut wf, "deployment.github_deploy", 0.0, 0.0);
        let node = wf.nodes.iter_mut().find(|n| n.id == id).unwrap();
        node.params
            .insert("command".into(), serde_json::json!("make install"));
        node.unreviewed.insert(param_mark("command"));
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
    fn an_imported_command_holds_the_run_back_until_marked_or_typed_anew() {
        let mut wf = deploy();
        let id = wf.nodes[0].id.clone();
        assert_eq!(unreviewed_nodes(&wf), 1);
        assert!(param_pending(&wf.nodes[0], "command"));
        // A command is not a script row: it is reviewed in Settings.
        assert_eq!(review_rows(&wf.nodes[0]), ModelRc::default());
        assert!(mark_reviewed(&mut wf, &id, &param_mark("command")));
        assert_eq!(unreviewed_nodes(&wf), 0);
        // Typing a value by hand clears the mark: the user wrote it.
        let mut typed = deploy();
        set_param(&mut typed, &id, "command", serde_json::json!("make deploy"));
        assert!(!param_pending(&typed.nodes[0], "command"));
        assert!(typed.nodes[0].unreviewed.is_empty());
    }

    #[test]
    fn the_card_says_review_script_or_command_with_or_without_a_problem() {
        assert_eq!(card_state(false, true), "Review script");
        assert_eq!(card_state(false, false), "Review command");
        assert!(card_state(true, true).starts_with("Needs setup"));
        assert!(card_state(true, true).ends_with("Review script"));
        assert!(card_state(true, false).ends_with("Review command"));
    }
}
