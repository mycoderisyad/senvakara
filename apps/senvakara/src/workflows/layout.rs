//! Auto layout on the canvas (WF-IMPL-12): one action arranges the cards by run order, one lane
//! per machine. The arranging itself is pure, in `senvakara_app::workflow::auto_layout_framed`:
//! every card stays in the frame that held it and the frames are refitted around their cards
//! (ADR-040). This file applies cards and frames as one ordinary edit, which Undo puts back like
//! any other (WF-PROD-15). "Tidy up this frame" does the same for one frame and what is inside
//! it (`tidy_frame`).

use std::rc::Rc;

use senvakara_app::workflow::{auto_layout_framed, tidy_frame, FramedLayout};

use crate::App;

use super::edit;
use super::geometry::{NODE_H, NODE_W};
use super::groups::{PAD, TITLE_H};

impl App {
    /// Arranges every card of the open workflow (Ctrl+L).
    pub(super) fn workflows_auto_layout(self: &Rc<Self>) {
        let layout = {
            let open = self.wf.open.borrow();
            let Some(o) = open.as_ref() else { return };
            auto_layout_framed(
                &o.graph,
                senvakara_app::catalog(),
                NODE_W,
                NODE_H,
                PAD,
                TITLE_H,
            )
        };
        self.workflows_apply_layout(&layout);
    }

    /// "Tidy up this frame": arranges the nodes of the selected frame and of the frames inside
    /// it; the frame keeps its corner and everything outside it stays where it is.
    pub(super) fn workflows_tidy_frame(self: &Rc<Self>) {
        let layout = {
            let open = self.wf.open.borrow();
            let selection = self.wf.selected.borrow();
            let (Some(o), Some(id)) = (open.as_ref(), selection.group()) else {
                return;
            };
            tidy_frame(
                &o.graph,
                senvakara_app::catalog(),
                id,
                NODE_W,
                NODE_H,
                PAD,
                TITLE_H,
            )
        };
        if layout.nodes.is_empty() {
            return;
        }
        self.workflows_apply_layout(&layout);
    }

    /// Moves the cards and refits the frames of `layout` as one edit.
    fn workflows_apply_layout(self: &Rc<Self>, layout: &FramedLayout) {
        self.workflows_edit(|wf| {
            for p in &layout.nodes {
                edit::move_node(wf, &p.id, p.x, p.y);
            }
            for f in &layout.frames {
                if let Some(g) = wf.groups.iter_mut().find(|g| g.id == f.id) {
                    (g.x, g.y, g.w, g.h) = (f.x, f.y, f.w, f.h);
                }
            }
        });
        self.workflows_relayout();
    }
}
