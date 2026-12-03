//! One undo and redo stack for every change to the open graph (WF-PROD-15, ADR-039). Every edit
//! goes through `workflows_edit` (`store.rs`), which records it here; Auto layout is an edit like
//! any other. Undo and redo put a recorded graph back, leave the view where the user has it and
//! drop selected items that no longer exist. The stack starts over when another workflow opens.

use std::collections::HashSet;
use std::rc::Rc;

use senvakara_app::workflow::History;
use senvakara_app::Workflow;

use crate::App;

/// Applies `change` to `graph` and records the result in `history`: the one way the open graph
/// changes. A change that leaves the graph as it was records nothing. Records with the same
/// `key` right after each other join one step (typing in one field, consecutive nudges).
pub(super) fn record_edit(
    graph: &mut Workflow,
    history: &mut History,
    key: Option<&str>,
    change: impl FnOnce(&mut Workflow),
) {
    change(graph);
    history.record(graph, key);
}

/// Steps back, or forward with `redo`, and puts that graph in `graph`; false when there was
/// nothing to step to. The view stored in `graph` is kept.
pub(super) fn step(graph: &mut Workflow, history: &mut History, redo: bool) -> bool {
    let next = if redo { history.redo() } else { history.undo() };
    let Some(next) = next else { return false };
    let viewport = graph.viewport;
    *graph = next.clone();
    graph.viewport = viewport;
    true
}

/// Why Undo and Redo cannot be pressed, "" for one that can.
pub(super) fn reasons(history: Option<&History>) -> (&'static str, &'static str) {
    let undo = history.is_some_and(History::can_undo);
    let redo = history.is_some_and(History::can_redo);
    (
        if undo { "" } else { "Nothing to undo yet." },
        if redo {
            ""
        } else {
            "Nothing to redo: nothing was undone since the last change."
        },
    )
}

impl App {
    /// Undo, or Redo with `redo`: the graph goes one step back or forward.
    pub(super) fn workflows_undo(self: &Rc<Self>, redo: bool) {
        // A drag in progress ends where it started; the step applies to the graph as recorded.
        self.workflows_drag_cancel();
        let stepped = {
            let mut open = self.wf.open.borrow_mut();
            let mut history = self.wf.history.borrow_mut();
            match (open.as_mut(), history.as_mut()) {
                (Some(open), Some(history)) => step(&mut open.graph, history, redo),
                _ => false,
            }
        };
        if !stepped {
            return;
        }
        let frames: HashSet<String> = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| o.graph.groups.iter().map(|g| g.id.clone()).collect())
            .unwrap_or_default();
        let (nodes, edges): (HashSet<String>, HashSet<(String, String)>) = {
            let open = self.wf.open.borrow();
            let graph = open.as_ref().map(|o| &o.graph);
            (
                graph
                    .map(|g| g.nodes.iter().map(|n| n.id.clone()).collect())
                    .unwrap_or_default(),
                graph
                    .map(|g| {
                        g.edges
                            .iter()
                            .map(|e| (e.from.clone(), e.to.clone()))
                            .collect()
                    })
                    .unwrap_or_default(),
            )
        };
        {
            let mut selection = self.wf.selected.borrow_mut();
            selection.retain(|id| nodes.contains(id));
            selection.retain_edge(|from, to| edges.contains(&(from.to_string(), to.to_string())));
            selection.retain_group(|id| frames.contains(id));
        }
        self.workflows_repo_forget_stale();
        self.workflows_error("");
        self.workflows_refresh(true);
        self.workflows_schedule_save();
    }

    /// The open workflow was (re)loaded: another workflow starts a new stack; the same one
    /// records what was read, which changes nothing when it is what was saved.
    pub(super) fn workflows_history_load(&self, other: bool) {
        {
            let open = self.wf.open.borrow();
            let mut history = self.wf.history.borrow_mut();
            match (open.as_ref(), history.as_mut()) {
                (None, _) => *history = None,
                (Some(o), Some(h)) if !other => h.record(&o.graph, None),
                (Some(o), _) => *history = Some(History::new(o.graph.clone())),
            }
        }
        self.workflows_fill_undo();
    }

    /// Enables Undo and Redo, or says why they cannot be pressed.
    pub(super) fn workflows_fill_undo(&self) {
        let (undo, redo) = reasons(self.wf.history.borrow().as_ref());
        self.with_view(|v| {
            v.set_undo_reason(undo.into());
            v.set_redo_reason(redo.into());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::edit::{add_node, connect, delete_node, move_node, set_title};

    /// Runs `change` through the edit choke point.
    fn edit(
        wf: &mut Workflow,
        h: &mut History,
        key: Option<&str>,
        change: impl FnOnce(&mut Workflow),
    ) {
        record_edit(wf, h, key, change);
    }

    #[test]
    fn a_hundred_edits_undo_and_redo_back_to_identical_graphs() {
        let catalog = senvakara_app::Catalog::bundled().unwrap();
        let mut wf = Workflow::default();
        let mut h = History::new(wf.clone());
        let mut states = vec![wf.clone()];
        for i in 0..100 {
            match i % 4 {
                0 => edit(&mut wf, &mut h, None, |g| {
                    add_node(g, "automation.custom_script", i as f32 * 10.0, 0.0);
                    add_node(g, "automation.custom_script", i as f32 * 10.0, 200.0);
                }),
                1 => edit(&mut wf, &mut h, None, |g| {
                    let id = g.nodes[0].id.clone();
                    move_node(g, &id, i as f32, i as f32);
                }),
                2 => edit(&mut wf, &mut h, None, |g| {
                    let id = g.nodes.last().unwrap().id.clone();
                    set_title(g, &id, &format!("Step {i}"));
                }),
                _ => edit(&mut wf, &mut h, None, |g| {
                    let (a, b) = (g.nodes[0].id.clone(), g.nodes.last().unwrap().id.clone());
                    if connect(g, &catalog, &a, &b).is_err() {
                        delete_node(g, &b);
                    }
                }),
            }
            states.push(wf.clone());
        }
        for (back, state) in states.iter().enumerate().rev().skip(1) {
            assert!(step(&mut wf, &mut h, false));
            assert_eq!(&wf, state, "after undoing to step {back}");
        }
        assert!(!step(&mut wf, &mut h, false));
        for (forward, state) in states.iter().enumerate().skip(1) {
            assert!(step(&mut wf, &mut h, true));
            assert_eq!(&wf, state, "after redoing to step {forward}");
        }
        assert!(!step(&mut wf, &mut h, true));
    }

    #[test]
    fn typing_in_one_field_undoes_as_one_step_and_another_field_starts_a_new_one() {
        let mut wf = Workflow::default();
        add_node(&mut wf, "automation.custom_script", 0.0, 0.0);
        let mut h = History::new(wf.clone());
        for text in ["I", "In", "Ins", "Install"] {
            edit(&mut wf, &mut h, Some("title:n1"), |g| {
                set_title(g, "n1", text)
            });
        }
        edit(&mut wf, &mut h, Some("field:n1:path"), |g| {
            g.nodes[0].params.insert("path".into(), "/srv".into());
        });
        assert!(step(&mut wf, &mut h, false));
        assert_eq!(wf.nodes[0].title, "Install");
        assert!(step(&mut wf, &mut h, false));
        assert_eq!(wf.nodes[0].title, "");
        assert!(!step(&mut wf, &mut h, false));
    }

    #[test]
    fn consecutive_nudges_undo_together_until_something_else_happens() {
        let mut wf = Workflow::default();
        add_node(&mut wf, "automation.custom_script", 0.0, 0.0);
        let mut h = History::new(wf.clone());
        for _ in 0..3 {
            edit(&mut wf, &mut h, Some("nudge:n1"), |g| {
                let x = g.nodes[0].x;
                move_node(g, "n1", x + 16.0, 0.0);
            });
        }
        edit(&mut wf, &mut h, None, |g| set_title(g, "n1", "Moved"));
        edit(&mut wf, &mut h, Some("nudge:n1"), |g| {
            move_node(g, "n1", 64.0, 0.0)
        });
        assert!(step(&mut wf, &mut h, false));
        assert_eq!(wf.nodes[0].x, 48.0);
        assert!(step(&mut wf, &mut h, false));
        assert!(step(&mut wf, &mut h, false));
        assert_eq!(wf.nodes[0].x, 0.0);
    }

    #[test]
    fn an_edit_that_changes_nothing_is_no_step() {
        let mut wf = Workflow::default();
        add_node(&mut wf, "automation.custom_script", 0.0, 0.0);
        let mut h = History::new(wf.clone());
        edit(&mut wf, &mut h, None, |g| move_node(g, "n1", 0.0, 0.0));
        assert!(!h.can_undo());
        assert_eq!(reasons(Some(&h)).0, "Nothing to undo yet.");
    }

    #[test]
    fn undo_keeps_the_view_the_user_has() {
        let mut wf = Workflow::default();
        let mut h = History::new(wf.clone());
        edit(&mut wf, &mut h, None, |g| {
            add_node(g, "automation.custom_script", 0.0, 0.0);
        });
        wf.viewport.x = 250.0;
        assert!(step(&mut wf, &mut h, false));
        assert!(wf.nodes.is_empty());
        assert_eq!(wf.viewport.x, 250.0);
    }

    #[test]
    fn undo_and_redo_say_why_they_cannot_be_pressed() {
        assert_eq!(
            reasons(None),
            (
                "Nothing to undo yet.",
                "Nothing to redo: nothing was undone since the last change."
            )
        );
        let mut wf = Workflow::default();
        let mut h = History::new(wf.clone());
        edit(&mut wf, &mut h, None, |g| {
            add_node(g, "automation.custom_script", 0.0, 0.0);
        });
        assert_eq!(reasons(Some(&h)).0, "");
        step(&mut wf, &mut h, false);
        assert_eq!(reasons(Some(&h)), ("Nothing to undo yet.", ""));
    }
}
