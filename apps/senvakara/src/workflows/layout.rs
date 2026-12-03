//! Auto layout on the canvas (WF-IMPL-12): one action arranges the cards by run order, one lane
//! per machine. The arranging itself is pure, in `senvakara_app::workflow::auto_layout`; this
//! file applies it as one ordinary edit, which Undo puts back like any other (WF-PROD-15).

use std::rc::Rc;

use senvakara_app::workflow::auto_layout;

use crate::App;

use super::edit;
use super::geometry::{NODE_H, NODE_W};

impl App {
    /// Arranges every card of the open workflow (Ctrl+L).
    pub(super) fn workflows_auto_layout(self: &Rc<Self>) {
        let placed = {
            let open = self.wf.open.borrow();
            let Some(o) = open.as_ref() else { return };
            auto_layout(&o.graph, senvakara_app::catalog(), NODE_W, NODE_H)
        };
        self.workflows_edit(|wf| {
            for p in &placed {
                edit::move_node(wf, &p.id, p.x, p.y);
            }
        });
        self.workflows_relayout();
    }
}
