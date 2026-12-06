//! Canvas handlers: turning the open graph into rows, the selection and the zoom buttons. Pointer
//! gestures are in `pointer.rs` and `area.rs`, commands in `actions.rs`; a drag only rewrites the
//! lifted cards' curves (ADR-028, WF-PROD-10); everything else rebuilds the rows, which is cheap.

use std::rc::Rc;

use senvakara_app::workflow_problems;
use slint::Model;

use super::commands::{zoom_command, ZoomTo};
use super::edit;
use super::geometry::{
    content_bounds, fit_view, grid, node_rect, step_zoom, View, FIT_MARGIN, FIT_MAX_ZOOM, NODE_H,
    NODE_W,
};
use super::live::{status_line, Sources};
use super::selection::Selection;
use super::view::{
    last_run_state, node_row, palette_rows, problems_by_node, sentence, title_of, zoom_text,
};
use crate::{App, WfEdge, WfProblem};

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
        let count = selection.nodes().len() as i32;
        let drag = self.wf.drag.borrow();
        let (problems, nodes, edges) = match open.as_ref() {
            Some(o) => {
                let problems = workflow_problems(&o.graph);
                let by_node = problems_by_node(&problems);
                let upstream = self.workflows_upstream(&o.graph);
                let ci = self.workflows_ci_words();
                let machines = self.wf.machines.borrow();
                // The cards' own lines, under the live run's words (`runbar.rs`).
                let mut bases = std::collections::HashMap::new();
                let mut shape = None;
                // A deleted node leaves the latest run's cards.
                if let Some(live) = self.wf.live.borrow_mut().get_mut(&o.id) {
                    live.forget_missing(&o.graph.nodes.iter().map(|n| n.id.as_str()).collect());
                }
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
                        // An SSH host with known facts names its system (ADR-035).
                        if let Some(line) =
                            row.anchor.then(|| self.workflows_anchor_line(n)).flatten()
                        {
                            row.detail = line.into();
                        }
                        // A repository says which commit it is at, or why it could not be asked.
                        if let Some(line) = self.workflows_repo_line(n) {
                            row.detail = line.into();
                        }
                        // One status line (WF-PROD-22, ADR-038): "Review script" or "Needs
                        // setup", then the node's state on its host (a repository's CI word, or
                        // the health of a node with no state), then how its step ended last time;
                        // the run and a dry run's verdicts come over all of them below.
                        let health = self.workflows_health_of(&n.id);
                        let review = (row.tone == "attention")
                            .then(|| (row.tone.to_string(), row.state_text.to_string()));
                        let state = (!row.anchor)
                            .then(|| self.workflows_state_line(&o.graph, &n.id))
                            .flatten()
                            .or_else(|| {
                                health.as_ref().filter(|_| !row.anchor).map(|h| {
                                    let (tone, word) = self.workflows_words(&n.id, h.state);
                                    (tone.to_string(), word)
                                })
                            });
                        let last = self
                            .wf
                            .last_run
                            .borrow()
                            .get(&n.id)
                            .filter(|_| !row.anchor)
                            .map(|(status, changed)| {
                                let (tone, word) = last_run_state(status, *changed);
                                (tone.to_string(), word.to_string())
                            });
                        let own_known = state.is_some() || last.is_some();
                        let own = (row.tone.to_string(), row.state_text.to_string());
                        let sources = Sources {
                            review,
                            state,
                            last_run: last,
                            ..Sources::default()
                        };
                        let (tone, text) = status_line(sources, own);
                        row.tone = tone.into();
                        row.state_text = text.into();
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
                        let own = (row.tone.to_string(), row.state_text.to_string());
                        let live = self.workflows_live_word(&o.graph, &o.id, &n.id, &mut shape);
                        let (tone, text) = status_line(live, own.clone());
                        bases.insert(n.id.clone(), own);
                        // What its service is doing, one line (WF-PROD-33).
                        row.summary = self.workflows_card_summary(&n.id).into();
                        row.tone = tone.into();
                        row.state_text = text.into();
                        row
                    })
                    .collect();
                let edges: Vec<_> = (0..o.graph.edges.len())
                    .map(|i| self.workflows_edge_row(&o.graph, i, &view))
                    .collect();
                *self.wf.base.borrow_mut() = bases;
                (problems, nodes, edges)
            }
            None => (Vec::new(), Vec::new(), Vec::new()),
        };
        // node actions (ADR-038): each card's pill, in node order.
        let pills: Vec<crate::WfPill> = match open.as_ref() {
            Some(o) => {
                let blocked = self.workflows_pills_blocked_with(problems.len());
                o.graph
                    .nodes
                    .iter()
                    .map(|n| self.workflows_pill(n, blocked))
                    .collect()
            }
            None => Vec::new(),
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

        *self.wf.problems.borrow_mut() = problems;
        super::sync_rows(&self.wf.nodes, nodes);
        super::sync_rows(&self.wf.pills, pills);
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
            v.set_selected(selected.into());
            v.set_sel_count(count);
        });
        self.workflows_fill_run_buttons();
        self.workflows_fill_bar();
        self.workflows_fill_sel_edge(&view);
        self.workflows_fill_grid();
        self.workflows_fill_inspector(inspector);
        self.workflows_fill_frames(inspector);
        self.workflows_fill_watch();
        self.workflows_fill_undo();
        self.workflows_layers_changed();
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
        self.workflows_fill_sel_edge(&view);
        self.workflows_fill_grid();
        self.workflows_fill_frames(false);
    }

    /// Draws the selected connection highlighted over the others, or nothing.
    fn workflows_fill_sel_edge(&self, view: &View) {
        let row = {
            let open = self.wf.open.borrow();
            let selection = self.wf.selected.borrow();
            match (open.as_ref(), selection.edge()) {
                (Some(o), Some((from, to))) => o
                    .graph
                    .edges
                    .iter()
                    .position(|e| e.from == from && e.to == to)
                    .map(|i| self.workflows_edge_row(&o.graph, i, view)),
                _ => None,
            }
        };
        self.with_view(|v| v.set_sel_edge(row.unwrap_or_default()));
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
        let catalog = senvakara_app::catalog();
        let mut rows = palette_rows(catalog, &self.wf.query.borrow(), &self.wf.folded.borrow());
        // node actions (ADR-035): a module no SSH host of the workflow supports says so.
        let hosts = self.workflows_anchor_facts();
        let hosts: Vec<_> = hosts.iter().map(Option::as_ref).collect();
        for row in rows.iter_mut().filter(|r| !r.header) {
            let Some(m) = catalog.get(&row.id) else {
                continue;
            };
            if m.is_anchor() || m.manifest.executor != senvakara_app::workflow::Executor::SshScript
            {
                continue;
            }
            let word = super::node_state::not_for(&hosts, |f| {
                f.os().is_some_and(|(id, v)| m.manifest.supports_os(id, v))
            });
            if let Some(word) = word {
                row.summary = format!("{word} · {}", row.summary).into();
            }
        }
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
    pub(super) fn workflows_change_selection(self: &Rc<Self>, change: impl FnOnce(&mut Selection)) {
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
        // node actions (ADR-038): a selected node's states are read again when old.
        if changed {
            self.workflows_states_on_select();
            self.workflows_outputs_on_select();
        }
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

    /// Runs `id` when it is a zoom command and says so; the caller hands every other id to
    /// `workflows_command`.
    pub(super) fn workflows_zoom_command(self: &Rc<Self>, id: &str) -> bool {
        let Some(zoom) = zoom_command(id) else {
            return false;
        };
        if self.wf.open.borrow().is_some() {
            self.workflows_zoom_to(zoom);
        }
        true
    }

    /// Zoom to fit or to the selection: the view that shows that content centred, saved like any
    /// other zoom. Nothing to show says why in the error line.
    fn workflows_zoom_to(self: &Rc<Self>, to: ZoomTo) {
        let bounds = {
            let open = self.wf.open.borrow();
            let Some(o) = open.as_ref() else { return };
            match to {
                ZoomTo::Fit => content_bounds(
                    o.graph.nodes.iter().map(|n| (n.x, n.y)),
                    o.graph.groups.iter().map(|g| (g.x, g.y, g.w, g.h)),
                ),
                ZoomTo::Selection => {
                    let selection = self.wf.selected.borrow();
                    let picked = o.graph.nodes.iter().filter(|n| selection.contains(&n.id));
                    let frame = selection
                        .group()
                        .and_then(|id| o.graph.groups.iter().find(|g| g.id == id));
                    content_bounds(
                        picked.map(|n| (n.x, n.y)),
                        frame.map(|g| (g.x, g.y, g.w, g.h)),
                    )
                }
            }
        };
        let Some(bounds) = bounds else {
            self.workflows_error(match to {
                ZoomTo::Fit => "Add a node first, then zoom to fit.",
                ZoomTo::Selection => "Select a node or a frame to zoom to it.",
            });
            return;
        };
        let Some(view) = fit_view(&bounds, self.wf.size.get(), FIT_MARGIN, FIT_MAX_ZOOM) else {
            return;
        };
        self.workflows_error("");
        self.wf.view.set(view);
        self.workflows_relayout();
        self.workflows_schedule_save();
    }
}
