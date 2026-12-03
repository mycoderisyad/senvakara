//! Canvas handlers: turning the open graph into rows, the selection, zoom buttons and what the
//! keys do on the canvas. Pointer gestures are in `pointer.rs`; a drag only rewrites the lifted
//! cards' curves (ADR-028, WF-PROD-10); everything else rebuilds the rows, which is cheap.

use std::collections::HashSet;
use std::rc::Rc;

use senvakara_app::{workflow_problems, Workflow};
use slint::Model;

use super::edit;
use super::geometry::{grid, node_rect, step_zoom, NODE_H, NODE_W};
use super::selection::Selection;
use super::view::{
    last_run_state, node_row, palette_rows, problems_by_node, sentence, title_of, zoom_text,
};
use crate::{App, WfEdge, WfProblem};

/// How far an arrow key moves the selected card, in world units.
const KEY_STEP: f32 = 16.0;

impl App {
    /// Rebuilds everything the section shows from the open graph. `inspector` also refills the
    /// inspector's fields; edits typed into the inspector pass `false` so the field being
    /// typed in keeps its cursor.
    pub(super) fn workflows_refresh(self: &Rc<Self>, inspector: bool) {
        let catalog = senvakara_app::catalog();
        let open = self.wf.open.borrow();
        let view = self.wf.view.get();
        let selection = self.wf.selected.borrow().clone();
        let selected = selection.single().unwrap_or_default().to_string();
        let drag = self.wf.drag.borrow();
        let (problems, nodes, edges) = match open.as_ref() {
            Some(o) => {
                let problems = workflow_problems(&o.graph);
                let by_node = problems_by_node(&problems);
                let upstream = self.workflows_upstream(&o.graph);
                let ci = self.workflows_ci_words();
                let machines = self.wf.machines.borrow();
                let nodes: Vec<_> = o
                    .graph
                    .nodes
                    .iter()
                    .map(|n| {
                        let selected = selection.contains(&n.id);
                        let mut row =
                            node_row(&o.graph, n, catalog, &machines, &by_node, &view, selected);
                        // A card being dragged keeps following the pointer (WF-PROD-10).
                        row.lifted = drag.is_lifted(&n.id);
                        // A checked SSH host shows its posture next to its state.
                        if let Some(badge) = self.workflows_badge(n) {
                            row.state_text = format!("{} · {badge}", row.state_text).into();
                        }
                        // A repository says which commit it is at, or why it could not be asked.
                        if let Some(line) = self.workflows_repo_line(n) {
                            row.detail = line.into();
                        }
                        // An action without problems shows its service's health when it was
                        // checked, else how its step ended last time.
                        let health = self.workflows_health_of(&n.id);
                        let mut own_known = health.is_some();
                        if let (false, "idle", Some(h)) = (row.anchor, row.tone.as_str(), &health) {
                            let (tone, word) = self.workflows_words(&n.id, h.state);
                            row.tone = tone.into();
                            row.state_text = word.into();
                        } else if !row.anchor && row.tone == "idle" {
                            if let Some((status, changed)) = self.wf.last_run.borrow().get(&n.id) {
                                own_known = true;
                                let (tone, word) = last_run_state(status, *changed);
                                row.tone = tone.into();
                                row.state_text = word.into();
                            }
                        }
                        // A service it uses is not running (WF-IMPL-09): said after the node's
                        // own state, or instead of it when nothing is known of its own yet, so
                        // the service's name fits on the card.
                        if let Some(issues) = upstream.get(&n.id).filter(|_| !row.anchor) {
                            let text = super::upstream::card_text(&o.graph, catalog, issues, &ci);
                            row.state_text = if !own_known && row.tone == "idle" {
                                text.into()
                            } else {
                                format!("{} · {text}", row.state_text).into()
                            };
                            if matches!(row.tone.as_str(), "live" | "idle") {
                                row.tone = "attention".into();
                            }
                        }
                        row
                    })
                    .collect();
                let edges: Vec<_> = (0..o.graph.edges.len())
                    .map(|i| self.workflows_edge_row(&o.graph, i, &view))
                    .collect();
                (problems, nodes, edges)
            }
            None => (Vec::new(), Vec::new(), Vec::new()),
        };
        let all: Vec<WfProblem> = match open.as_ref() {
            Some(o) => problems
                .iter()
                .map(|p| {
                    let node = p.node.clone().unwrap_or_default();
                    let text = match o.graph.node(&node) {
                        Some(n) => format!("{}: {}", title_of(n, catalog), sentence(&p.message)),
                        None => sentence(&p.message),
                    };
                    WfProblem {
                        node: node.into(),
                        text: text.into(),
                    }
                })
                .collect(),
            None => Vec::new(),
        };
        let current = open
            .as_ref()
            .and_then(|o| self.wf.list.borrow().iter().position(|(id, _)| *id == o.id))
            .map_or(-1, |i| i as i32);
        let name = open.as_ref().map(|o| o.name.clone()).unwrap_or_default();
        let is_open = open.is_some();
        drop(drag);
        drop(open);

        let problem_count = problems.len();
        *self.wf.problems.borrow_mut() = problems;
        let run_reason = self.workflows_run_reason(problem_count);
        let needs_sudo =
            problem_count == 0 && self.workflows_plan().is_some_and(|p| p.needs_root());
        super::sync_rows(&self.wf.nodes, nodes);
        self.wf.edges.set_all(edges);
        self.wf.all_problems.set_vec(all);
        let empty = self
            .wf
            .open
            .borrow()
            .as_ref()
            .is_some_and(|o| o.graph.nodes.is_empty());
        self.with_view(|v| {
            v.set_empty(empty);
            v.set_open(is_open);
            v.set_current(current);
            v.set_name(name.into());
            v.set_zoom(view.zoom);
            v.set_zoom_text(zoom_text(view.zoom).into());
            v.set_preview(WfEdge::default());
            v.set_run_reason(run_reason.into());
            v.set_needs_sudo(needs_sudo);
            v.set_selected(selected.into());
        });
        self.workflows_fill_grid();
        self.workflows_fill_inspector(inspector);
        self.workflows_fill_watch();
        self.workflows_fill_layout_undo();
    }

    /// Pan or zoom changed: new positions for every card and curve, nothing else.
    pub(super) fn workflows_relayout(self: &Rc<Self>) {
        let open = self.wf.open.borrow();
        let Some(o) = open.as_ref() else { return };
        let view = self.wf.view.get();
        for (i, n) in o.graph.nodes.iter().enumerate() {
            if let Some(mut row) = self.wf.nodes.row_data(i) {
                let r = node_rect(&view, n.x, n.y);
                (row.x, row.y, row.w, row.h) = (r.x, r.y, r.w, r.h);
                self.wf.nodes.set_row_data(i, row);
            }
        }
        let edges = (0..o.graph.edges.len())
            .map(|i| self.workflows_edge_row(&o.graph, i, &view))
            .collect();
        self.wf.edges.set_all(edges);
        drop(open);
        self.with_view(|v| {
            v.set_zoom(view.zoom);
            v.set_zoom_text(zoom_text(view.zoom).into());
        });
        self.workflows_fill_grid();
    }

    /// Curves are cut to the canvas, so a new size lays them out again.
    pub(super) fn workflows_resized(self: &Rc<Self>, w: f32, h: f32) {
        if self.wf.size.replace((w, h)) != (w, h) {
            self.workflows_relayout();
            self.workflows_fill_grid();
        }
    }

    fn workflows_fill_grid(&self) {
        let (w, h) = self.wf.size.get();
        let (xs, ys) = grid(&self.wf.view.get(), w, h);
        super::sync_rows(&self.wf.grid_x, xs);
        super::sync_rows(&self.wf.grid_y, ys);
    }

    pub(super) fn workflows_search(self: &Rc<Self>, text: &str) {
        *self.wf.query.borrow_mut() = text.to_string();
        self.workflows_palette();
        self.with_view(|v| v.set_query(text.into()));
    }

    /// Folds the palette category under this heading, or unfolds it.
    pub(super) fn workflows_fold(self: &Rc<Self>, category: &str) {
        {
            let mut folded = self.wf.folded.borrow_mut();
            if !folded.remove(category) {
                folded.insert(category.to_string());
            }
        }
        self.workflows_palette();
    }

    /// Fills the palette for the typed search and the folded categories.
    pub(super) fn workflows_palette(&self) {
        let rows = palette_rows(
            senvakara_app::catalog(),
            &self.wf.query.borrow(),
            &self.wf.folded.borrow(),
        );
        // Folding changes no row count, so the heading that was clicked keeps the focus.
        super::sync_rows(&self.wf.modules, rows);
    }

    /// Adds a module in the middle of the visible canvas, a little offset per node so new cards
    /// do not cover each other, and selects it.
    pub(super) fn workflows_add(self: &Rc<Self>, module: &str) {
        let view = self.wf.view.get();
        let (w, h) = self.wf.size.get();
        let (cx, cy) = view.to_world(w / 2.0, h / 2.0);
        let count = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map_or(0, |o| o.graph.nodes.len());
        let shift = (count % 6) as f32 * 24.0;
        let mut id = String::new();
        self.workflows_edit(|wf| {
            id = edit::add_node(
                wf,
                module,
                cx - NODE_W / 2.0 + shift,
                cy - NODE_H / 2.0 + shift,
            );
        });
        if !id.is_empty() {
            self.workflows_select(&id);
        }
    }

    /// Selects node `id` alone, or nothing for "".
    pub(super) fn workflows_select(self: &Rc<Self>, id: &str) {
        self.workflows_change_selection(|selection| {
            if id.is_empty() {
                selection.clear();
            } else {
                selection.only(id);
            }
        });
    }

    /// Changes the selection and shows it; a newly selected node opens on its first script.
    fn workflows_change_selection(self: &Rc<Self>, change: impl FnOnce(&mut Selection)) {
        let changed = {
            let mut selection = self.wf.selected.borrow_mut();
            let was = selection.clone();
            change(&mut selection);
            *selection != was
        };
        if changed {
            self.wf.script.set(0);
        }
        self.workflows_error("");
        self.workflows_refresh(true);
    }

    pub(super) fn workflows_zoom_step(self: &Rc<Self>, by: i32) {
        let mut view = self.wf.view.get();
        let (w, h) = self.wf.size.get();
        view.zoom_at(step_zoom(view.zoom, by), w / 2.0, h / 2.0);
        self.wf.view.set(view);
        self.workflows_relayout();
        self.workflows_schedule_save();
    }

    pub(super) fn workflows_zoom_reset(self: &Rc<Self>) {
        let mut view = self.wf.view.get();
        let (w, h) = self.wf.size.get();
        view.zoom_at(1.0, w / 2.0, h / 2.0);
        self.wf.view.set(view);
        self.workflows_relayout();
        self.workflows_schedule_save();
    }

    pub(super) fn workflows_key_move(self: &Rc<Self>, dx: i32, dy: i32) {
        let id = self.workflows_selected();
        if id.is_empty() {
            return;
        }
        let pos = self
            .wf
            .open
            .borrow()
            .as_ref()
            .and_then(|o| o.graph.node(&id).map(|n| (n.x, n.y)));
        if let Some((x, y)) = pos {
            self.workflows_edit(|wf: &mut Workflow| {
                edit::move_node(wf, &id, x + dx as f32 * KEY_STEP, y + dy as f32 * KEY_STEP)
            });
            self.workflows_relayout();
        }
    }

    pub(super) fn workflows_delete_selected(self: &Rc<Self>) {
        let id = self.workflows_selected();
        if id.is_empty() {
            return;
        }
        self.workflows_edit(|wf| edit::delete_node(wf, &id));
        let left: HashSet<String> = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| o.graph.nodes.iter().map(|n| n.id.clone()).collect())
            .unwrap_or_default();
        self.workflows_change_selection(|selection| selection.retain(|n| left.contains(n)));
    }
}
