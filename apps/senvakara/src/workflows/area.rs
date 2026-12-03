//! The empty canvas under the cards (WF-PROD-11, ADR-039). A left drag draws a marquee, which
//! Slint shows on its own and Rust hit-tests once on release; a click selects the connection
//! under the pointer or clears the selection; Space+drag, the middle button, the Hand tool and
//! the wheel pan. Panning lays the canvas out again on each move: the software renderer cannot
//! move a whole layer, so Rust places every card (ADR-028).

use std::rc::Rc;

use super::geometry::{step_zoom, Rect};
use super::hit::{nearest_edge, nodes_in_rect};
use super::selection::Sweep;
use crate::App;

impl App {
    /// A pan starts with the pointer at canvas (`x`, `y`).
    pub(super) fn workflows_pan_start(&self, x: f32, y: f32) {
        self.wf.pan_from.set(Some((self.wf.view.get(), x, y)));
    }

    /// The pointer of a pan is at canvas (`x`, `y`): the canvas follows it.
    pub(super) fn workflows_pan_to(self: &Rc<Self>, x: f32, y: f32) {
        let Some((from, x0, y0)) = self.wf.pan_from.get() else {
            return;
        };
        let mut view = from;
        view.pan_x += x - x0;
        view.pan_y += y - y0;
        if view == self.wf.view.get() {
            return;
        }
        self.wf.view.set(view);
        self.workflows_relayout();
    }

    /// The pan ended: the view is saved with the workflow.
    pub(super) fn workflows_pan_end(self: &Rc<Self>) {
        if let Some((from, _, _)) = self.wf.pan_from.take() {
            if from != self.wf.view.get() {
                self.workflows_schedule_save();
            }
        }
    }

    /// Esc during a pan: the canvas goes back where the pan started.
    pub(super) fn workflows_pan_cancel(self: &Rc<Self>) {
        if let Some((from, _, _)) = self.wf.pan_from.take() {
            self.wf.view.set(from);
            self.workflows_relayout();
        }
    }

    pub(super) fn workflows_wheel(self: &Rc<Self>, dx: f32, dy: f32, x: f32, y: f32, zoom: bool) {
        let mut view = self.wf.view.get();
        if zoom {
            if dy == 0.0 {
                return;
            }
            view.zoom_at(step_zoom(view.zoom, if dy > 0.0 { 1 } else { -1 }), x, y);
        } else {
            view.pan_x += dx;
            view.pan_y += dy;
        }
        self.wf.view.set(view);
        self.workflows_relayout();
        self.workflows_schedule_save();
    }

    /// A marquee was let go over the canvas rectangle (`x`, `y`, `w`, `h`): the cards it touches
    /// replace the selection, or are added with Shift, or toggled with Ctrl.
    pub(super) fn workflows_marquee(
        self: &Rc<Self>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        shift: bool,
        ctrl: bool,
    ) {
        let view = self.wf.view.get();
        let ids = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| nodes_in_rect(&o.graph, &view, Rect { x, y, w, h }))
            .unwrap_or_default();
        self.workflows_change_selection(|selection| {
            selection.sweep(ids.iter().map(String::as_str), Sweep::of(ctrl, shift))
        });
    }

    /// A click on the canvas at (`x`, `y`) without a drag: it selects the connection there, or
    /// clears the selection unless `keep` (Ctrl or Shift held).
    pub(super) fn workflows_canvas_click(self: &Rc<Self>, x: f32, y: f32, keep: bool) {
        let view = self.wf.view.get();
        let edge = self.wf.open.borrow().as_ref().and_then(|o| {
            nearest_edge(&o.graph, &view, x, y)
                .map(|i| (o.graph.edges[i].from.clone(), o.graph.edges[i].to.clone()))
        });
        match edge {
            Some((from, to)) => {
                self.workflows_change_selection(|selection| selection.select_edge(&from, &to))
            }
            None if !keep && !self.wf.selected.borrow().is_empty() => {
                self.workflows_change_selection(|selection| selection.clear())
            }
            None => {}
        }
    }
}
