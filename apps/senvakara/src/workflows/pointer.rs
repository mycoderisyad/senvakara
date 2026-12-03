//! What the pointer does with the cards: pressing (with Ctrl or Shift), dragging and dropping
//! them, dragging a frame by its title bar with what it holds (WF-PROD-16), and dragging a new
//! connection from a card's handle. The empty canvas is in `area.rs`.
//!
//! A card drag runs in Slint (WF-PROD-10): the press lifts the selected cards, each move only
//! changes `WfCanvas.drag-dx/dy`, which the lifted cards add to their position, and Rust redraws
//! their connections at most every [`LIVE_EVERY`]. The release writes the new positions as one
//! edit, snapped to the grid unless Alt is held (WF-PROD-11), and puts the offset back to zero in
//! the same handler, so no frame shows a jump.

use std::rc::Rc;
use std::time::{Duration, Instant};

use senvakara_app::Workflow;
use slint::{Model, SharedString};

use super::edit;
use super::geometry::{node_rect, out_port, visible_curve, View};
use super::groups;
use super::selection::Press;
use super::snap::drop_offset;
use crate::{App, WfEdge};

/// The connections of dragged cards are redrawn at most this often (about 30 times a second);
/// the drop always draws them exactly.
const LIVE_EVERY: Duration = Duration::from_millis(33);

/// A card drag in progress: which cards are lifted and how far Slint draws them from their rows.
#[derive(Debug, Default)]
pub(super) struct Drag {
    lifted: Vec<String>,
    /// Frames being dragged by a title bar, with the frames inside them; `lifted` then holds
    /// their nodes, decided at the press (WF-PROD-16).
    frames: Vec<String>,
    /// The card or frame that was pressed: it lands on the grid, the others keep their distance
    /// to it.
    anchor: String,
    /// A release without a move selects the pressed card alone (see [`Press::collapse`]).
    collapse: bool,
    /// The offset in screen pixels, as last reported by Slint.
    offset: (f32, f32),
    /// When the lifted cards' connections were last redrawn.
    live_at: Option<Instant>,
}

impl Drag {
    /// Starts a drag of these cards, not moved yet.
    fn lift(ids: Vec<String>) -> Drag {
        Drag {
            lifted: ids,
            ..Drag::default()
        }
    }

    pub(super) fn is_lifted(&self, id: &str) -> bool {
        self.lifted.iter().any(|l| l == id)
    }

    pub(super) fn is_frame_lifted(&self, id: &str) -> bool {
        self.frames.iter().any(|f| f == id)
    }

    /// How far node `id` is drawn from where the graph has it, in world units at `zoom`.
    pub(super) fn shift(&self, id: &str, zoom: f32) -> (f32, f32) {
        if self.is_lifted(id) {
            (self.offset.0 / zoom, self.offset.1 / zoom)
        } else {
            (0.0, 0.0)
        }
    }

    /// Takes the offset Slint reports at `now`; true when the connections are due a redraw:
    /// the first move of a drag, then once [`LIVE_EVERY`] has passed since the last one.
    fn live(&mut self, offset: (f32, f32), now: Instant) -> bool {
        if self.lifted.is_empty() {
            return false;
        }
        self.offset = offset;
        if self
            .live_at
            .is_some_and(|at| now.saturating_duration_since(at) < LIVE_EVERY)
        {
            return false;
        }
        self.live_at = Some(now);
        true
    }
}

impl App {
    /// A card was pressed, with Ctrl (`toggle`) or Shift (`add`) held or not: the selection
    /// changes as [`Selection::press`] says and the selected cards are lifted for a drag.
    ///
    /// [`Selection::press`]: super::selection::Selection::press
    pub(super) fn workflows_lift(self: &Rc<Self>, id: &str, toggle: bool, add: bool) {
        let mut press = Press::default();
        self.workflows_change_selection(|selection| press = selection.press(id, toggle, add));
        let ids = if press.lift {
            self.wf.selected.borrow().nodes().to_vec()
        } else {
            Vec::new()
        };
        *self.wf.drag.borrow_mut() = Drag {
            anchor: id.to_string(),
            collapse: press.collapse,
            ..Drag::lift(ids.clone())
        };
        self.workflows_drag_reset();
        self.workflows_redraw(&ids);
    }

    /// The lifted cards are drawn (`dx`, `dy`) screen pixels away: redraw their connections,
    /// unless that was done less than [`LIVE_EVERY`] ago.
    pub(super) fn workflows_drag_live(&self, dx: f32, dy: f32) {
        if !self.wf.drag.borrow_mut().live((dx, dy), Instant::now()) {
            return;
        }
        let open = self.wf.open.borrow();
        let Some(o) = open.as_ref() else { return };
        let view = self.wf.view.get();
        let drag = self.wf.drag.borrow();
        self.workflows_redraw_edges(&o.graph, &view, |id| drag.is_lifted(id));
    }

    /// The drag ended: the lifted cards stay where they are drawn, as one change, the pressed
    /// card on the 16-unit grid unless `free` (Alt held) and the others moved by as much. A
    /// click that moved nothing changes no position; inside a selection of several it selects
    /// the pressed card alone.
    pub(super) fn workflows_drop(self: &Rc<Self>, free: bool) {
        let offset = self.with_canvas(|c| (c.get_drag_dx(), c.get_drag_dy()));
        let drag = self.wf.drag.take();
        self.workflows_drag_reset();
        if drag.lifted.is_empty() && drag.frames.is_empty() {
            return;
        }
        if let Some((dx, dy)) = offset.filter(|&(dx, dy)| dx != 0.0 || dy != 0.0) {
            let zoom = self.wf.view.get().zoom;
            let anchor = self.wf.open.borrow().as_ref().and_then(|o| {
                let node = |id: &str| o.graph.node(id).map(|n| (n.x, n.y));
                node(&drag.anchor)
                    .or_else(|| groups::group(&o.graph, &drag.anchor).map(|g| (g.x, g.y)))
                    .or_else(|| drag.lifted.first().and_then(|id| node(id)))
            });
            let (dx, dy) = drop_offset(anchor.unwrap_or_default(), (dx / zoom, dy / zoom), free);
            let lift = groups::Lift {
                frames: drag.frames.clone(),
                nodes: drag.lifted.clone(),
            };
            self.workflows_edit(|wf| groups::shift(wf, &lift, dx, dy));
        } else if drag.collapse {
            self.workflows_change_selection(|selection| selection.only(&drag.anchor));
        }
        self.workflows_redraw(&drag.lifted);
        self.workflows_fill_frames(false);
    }

    /// The press was taken away mid-drag: the cards and frames go back where they were.
    pub(super) fn workflows_drag_cancel(&self) {
        let drag = self.wf.drag.take();
        self.workflows_drag_reset();
        self.workflows_redraw(&drag.lifted);
        if !drag.frames.is_empty() {
            self.workflows_fill_frames(false);
        }
    }

    /// A frame's title bar was pressed: the frame is selected alone and lifted with the frames
    /// inside it and the nodes they hold, as they stand now (ADR-040), for a drag.
    pub(super) fn workflows_frame_lift(self: &Rc<Self>, id: &str) {
        let lift = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| groups::lift(&o.graph, id))
            .unwrap_or_default();
        if lift.frames.is_empty() {
            return;
        }
        self.workflows_change_selection(|selection| selection.select_group(id));
        *self.wf.drag.borrow_mut() = Drag {
            lifted: lift.nodes.clone(),
            frames: lift.frames,
            anchor: id.to_string(),
            ..Drag::default()
        };
        self.workflows_drag_reset();
        self.workflows_redraw(&lift.nodes);
        self.workflows_fill_frames(false);
    }

    fn workflows_drag_reset(&self) {
        self.with_canvas(|c| {
            c.set_drag_dx(0.0);
            c.set_drag_dy(0.0);
        });
    }

    /// Puts these cards on their rows (position and lifted flag) and redraws their
    /// connections; rows that would not change are left alone.
    fn workflows_redraw(&self, ids: &[String]) {
        let open = self.wf.open.borrow();
        let Some(o) = open.as_ref() else { return };
        let view = self.wf.view.get();
        let touches = |id: &str| ids.iter().any(|i| i == id);
        let lifted: Vec<bool> = {
            let drag = self.wf.drag.borrow();
            o.graph
                .nodes
                .iter()
                .map(|n| drag.is_lifted(&n.id))
                .collect()
        };
        for (i, n) in o.graph.nodes.iter().enumerate() {
            let Some(old) = self.wf.nodes.row_data(i).filter(|_| touches(&n.id)) else {
                continue;
            };
            let r = node_rect(&view, n.x, n.y);
            let mut row = old.clone();
            (row.x, row.y, row.lifted) = (r.x, r.y, lifted[i]);
            if row != old {
                self.wf.nodes.set_row_data(i, row);
            }
        }
        self.workflows_redraw_edges(&o.graph, &view, touches);
    }

    /// Redraws the connections that touch a node `touches` accepts, leaving unchanged rows
    /// alone; all of them when one of these moved to another layer.
    fn workflows_redraw_edges(&self, wf: &Workflow, view: &View, touches: impl Fn(&str) -> bool) {
        let mut placed = true;
        for (e, edge) in wf.edges.iter().enumerate() {
            if touches(&edge.from) || touches(&edge.to) {
                placed &= self.wf.edges.set(e, self.workflows_edge_row(wf, e, view));
            }
        }
        if !placed {
            let rows = (0..wf.edges.len())
                .map(|e| self.workflows_edge_row(wf, e, view))
                .collect();
            self.wf.edges.set_all(rows);
        }
    }

    /// A connection is being dragged from `from` to the pointer.
    pub(super) fn workflows_link_drag(self: &Rc<Self>, from: &str, x: f32, y: f32) {
        let view = self.wf.view.get();
        let start = self.wf.open.borrow().as_ref().and_then(|o| {
            o.graph
                .node(from)
                .map(|n| out_port(&node_rect(&view, n.x, n.y)))
        });
        let Some(start) = start else { return };
        let c = visible_curve(start, (x, y), view.zoom, self.wf.size.get());
        self.with_view(|v| {
            v.set_preview(WfEdge {
                x: c.x,
                y: c.y,
                w: c.w,
                h: c.h,
                dash: c.dash,
                commands: c.commands.into(),
                kind: SharedString::from("after"),
                down: false,
            })
        });
    }

    /// The connection was dropped at (`x`, `y`): connect to the card there, if any.
    pub(super) fn workflows_link_drop(self: &Rc<Self>, from: &str, x: f32, y: f32) {
        self.with_view(|v| v.set_preview(WfEdge::default()));
        let view = self.wf.view.get();
        let target = self.wf.open.borrow().as_ref().and_then(|o| {
            o.graph
                .nodes
                .iter()
                .rev()
                .find(|n| node_rect(&view, n.x, n.y).contains(x, y))
                .map(|n| n.id.clone())
        });
        let Some(to) = target.filter(|t| t != from) else {
            return;
        };
        let mut result = Ok(());
        self.workflows_edit(|wf| {
            result = edit::connect(wf, senvakara_app::catalog(), from, &to).map(|_| ());
        });
        match result {
            Ok(()) => {
                self.workflows_error("");
                self.workflows_refresh(true);
            }
            Err(text) => self.workflows_error(&text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lifted(ids: &[&str]) -> Drag {
        Drag::lift(ids.iter().map(|id| id.to_string()).collect())
    }

    #[test]
    fn only_lifted_cards_are_shifted_in_world_units() {
        let mut drag = lifted(&["a", "b"]);
        assert!(drag.live((40.0, -20.0), Instant::now()));
        assert_eq!(drag.shift("a", 2.0), (20.0, -10.0));
        assert_eq!(drag.shift("b", 1.0), (40.0, -20.0));
        assert_eq!(drag.shift("c", 2.0), (0.0, 0.0));
        assert!(drag.is_lifted("b") && !drag.is_lifted("c"));
    }

    #[test]
    fn connections_follow_at_once_then_at_most_every_33_ms() {
        let mut drag = lifted(&["a"]);
        let start = Instant::now();
        assert!(drag.live((1.0, 0.0), start));
        assert!(!drag.live((2.0, 0.0), start + Duration::from_millis(10)));
        assert!(!drag.live((3.0, 0.0), start + Duration::from_millis(32)));
        // A skipped move still counts: the drop and the next redraw use the newest offset.
        assert_eq!(drag.offset, (3.0, 0.0));
        assert!(drag.live((4.0, 0.0), start + LIVE_EVERY));
        assert!(!drag.live((5.0, 0.0), start + LIVE_EVERY + Duration::from_millis(1)));
    }

    #[test]
    fn a_move_without_lifted_cards_redraws_nothing_and_shifts_nothing() {
        let mut drag = Drag::default();
        assert!(!drag.live((10.0, 10.0), Instant::now()));
        assert_eq!(drag.offset, (0.0, 0.0));
        assert_eq!(drag.shift("a", 1.0), (0.0, 0.0));
    }

    #[test]
    fn a_new_lift_starts_from_no_offset() {
        let mut drag = lifted(&["a"]);
        drag.live((9.0, 9.0), Instant::now());
        let drag = lifted(&["a"]);
        assert_eq!((drag.offset, drag.live_at), ((0.0, 0.0), None));
    }
}
