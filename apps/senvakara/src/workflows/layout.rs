//! Auto layout on the canvas (WF-IMPL-12): one action arranges the cards by run order, one lane
//! per machine. The arranging itself is pure, in `senvakara_app::workflow::auto_layout_framed`:
//! every card stays in the frame that held it and the frames are refitted around their cards
//! (ADR-040). This file applies cards and frames as one ordinary edit, which Undo puts back like
//! any other (WF-PROD-15). "Tidy up this frame" does the same for one frame and what is inside
//! it (`tidy_frame`).

use std::rc::Rc;

use senvakara_app::workflow::{auto_layout_framed, keeps_members, tidy_frame, FramedLayout};

use crate::App;

use super::edit;
use super::geometry::{NODE_H, NODE_W};
use super::groups::{PAD, TITLE_H};

/// Shown when tidying a frame would make it grow over a node or a frame that is not inside it.
const TIDY_NO_ROOM: &str =
    "Tidied, this frame would cover a node or frame beside it. Move that away first.";

fn tidied(graph: &senvakara_app::workflow::Workflow, frame_id: &str) -> FramedLayout {
    tidy_frame(
        graph,
        senvakara_app::catalog(),
        frame_id,
        NODE_W,
        NODE_H,
        PAD,
        TITLE_H,
    )
}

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
    /// it; the frame keeps its corner and everything outside it stays where it is. Nothing
    /// happens when the frame holds no node or would grow over something outside it; the menu
    /// says which ([`workflows_tidy_block`](Self::workflows_tidy_block)).
    pub(super) fn workflows_tidy_frame(self: &Rc<Self>) {
        let Some(layout) = self.workflows_tidy_layout() else {
            return;
        };
        self.workflows_apply_layout(&layout);
    }

    /// Why the selected frame cannot be tidied although it holds nodes; `None` when it can, or
    /// when no frame is selected.
    pub(super) fn workflows_tidy_block(&self) -> Option<&'static str> {
        let open = self.wf.open.borrow();
        let selection = self.wf.selected.borrow();
        let (Some(o), Some(id)) = (open.as_ref(), selection.group()) else {
            return None;
        };
        let layout = tidied(&o.graph, id);
        (!layout.nodes.is_empty() && !keeps_members(&o.graph, &layout, NODE_W, NODE_H))
            .then_some(TIDY_NO_ROOM)
    }

    /// The tidy layout of the selected frame, when there is one to apply.
    fn workflows_tidy_layout(&self) -> Option<FramedLayout> {
        let open = self.wf.open.borrow();
        let selection = self.wf.selected.borrow();
        let (o, id) = (open.as_ref()?, selection.group()?);
        let layout = tidied(&o.graph, id);
        (!layout.nodes.is_empty() && keeps_members(&o.graph, &layout, NODE_W, NODE_H))
            .then_some(layout)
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
