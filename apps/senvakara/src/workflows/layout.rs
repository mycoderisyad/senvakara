//! Auto layout on the canvas (WF-IMPL-12): one action arranges the cards by run order, one lane
//! per machine, and one Undo puts every card back. The arranging itself is pure, in
//! `senvakara_app::workflow::auto_layout`; this file applies it and keeps the positions it
//! replaced until any other change is made to the graph.

use std::rc::Rc;

use senvakara_app::workflow::auto_layout;

use crate::App;

use super::edit;
use super::geometry::{NODE_H, NODE_W};

/// Where the cards were before the last Auto layout, for the workflow it was made in.
pub struct Undo {
    workflow: String,
    positions: Vec<(String, f32, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Layout,
    Undo,
}

/// The canvas shortcut a Ctrl key press asks for. The text is the letter or, on some
/// platforms, its control character.
pub fn shortcut_of(text: &str) -> Option<Shortcut> {
    match text.chars().next()?.to_ascii_lowercase() {
        'l' | '\u{c}' => Some(Shortcut::Layout),
        'z' | '\u{1a}' => Some(Shortcut::Undo),
        _ => None,
    }
}

impl App {
    /// Arranges every card of the open workflow. Nothing is kept for Undo when no card moved.
    pub(super) fn workflows_auto_layout(self: &Rc<Self>) {
        let (workflow, before, placed) = {
            let open = self.wf.open.borrow();
            let Some(o) = open.as_ref() else { return };
            let before: Vec<(String, f32, f32)> = o
                .graph
                .nodes
                .iter()
                .map(|n| (n.id.clone(), n.x, n.y))
                .collect();
            let placed = auto_layout(&o.graph, senvakara_app::catalog(), NODE_W, NODE_H);
            (o.id.clone(), before, placed)
        };
        let moved = placed
            .iter()
            .zip(&before)
            .any(|(p, (_, x, y))| p.x != *x || p.y != *y);
        if !moved {
            return;
        }
        self.workflows_edit(|wf| {
            for p in &placed {
                edit::move_node(wf, &p.id, p.x, p.y);
            }
        });
        *self.wf.layout_undo.borrow_mut() = Some(Undo {
            workflow,
            positions: before,
        });
        self.workflows_relayout();
        self.workflows_fill_layout_undo();
    }

    /// Puts the cards back where they were before the last Auto layout.
    pub(super) fn workflows_undo_layout(self: &Rc<Self>) {
        let Some(undo) = self.wf.layout_undo.borrow_mut().take() else {
            return;
        };
        if !self.workflows_layout_undo_is_for_open(&undo) {
            self.workflows_fill_layout_undo();
            return;
        }
        self.workflows_edit(|wf| {
            for (id, x, y) in &undo.positions {
                edit::move_node(wf, id, *x, *y);
            }
        });
        self.workflows_relayout();
        self.workflows_fill_layout_undo();
    }

    /// Ctrl+L arranges, Ctrl+Z undoes it; other Ctrl keys are left to the window.
    pub(super) fn workflows_canvas_shortcut(self: &Rc<Self>, text: &str) -> bool {
        match shortcut_of(text) {
            Some(Shortcut::Layout) => self.workflows_auto_layout(),
            Some(Shortcut::Undo) => self.workflows_undo_layout(),
            None => return false,
        }
        true
    }

    /// Another change to the graph was made: the layout can no longer be undone.
    pub(super) fn workflows_forget_layout(&self) {
        if self.wf.layout_undo.borrow_mut().take().is_some() {
            self.workflows_fill_layout_undo();
        }
    }

    fn workflows_layout_undo_is_for_open(&self, undo: &Undo) -> bool {
        self.wf
            .open
            .borrow()
            .as_ref()
            .is_some_and(|o| o.id == undo.workflow)
    }

    /// Shows Undo layout only while it applies to the workflow on screen.
    pub(super) fn workflows_fill_layout_undo(&self) {
        let shown = self
            .wf
            .layout_undo
            .borrow()
            .as_ref()
            .is_some_and(|undo| self.workflows_layout_undo_is_for_open(undo));
        self.with_view(|v| v.set_layout_undo(shown));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_l_arranges_and_ctrl_z_undoes_whatever_the_key_text() {
        assert_eq!(shortcut_of("l"), Some(Shortcut::Layout));
        assert_eq!(shortcut_of("L"), Some(Shortcut::Layout));
        assert_eq!(shortcut_of("\u{c}"), Some(Shortcut::Layout));
        assert_eq!(shortcut_of("z"), Some(Shortcut::Undo));
        assert_eq!(shortcut_of("\u{1a}"), Some(Shortcut::Undo));
        assert_eq!(shortcut_of("k"), None);
        assert_eq!(shortcut_of(""), None);
    }
}
