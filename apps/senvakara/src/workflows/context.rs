//! Opening and running the canvas and Outline menu (WF-PROD-14): what a right click, the Menu
//! key or Shift+F10 was on, the selection change that comes with it (a card that was not
//! selected is selected first; one inside a selection of several keeps it), where the menu shows
//! and what each item does. Which items it has is in `menu.rs`.

use std::rc::Rc;

use super::geometry::node_rect;
use super::groups::{self, TITLE_H};
use super::hit::nearest_edge;
use super::menu::{
    action, items, with_node_actions, Action, Facts, Target, NOT_A_STEP, NOT_READY, NO_FRAME_STEP,
    NO_SELECTED_STEP, RUN_GOING,
};
use super::scope::{Part, Scope};
use super::view::{edge_ends, title_of};
use crate::{App, WfMenuItem};

/// Where a menu opened from the keyboard shows, relative to what it is for, in screen pixels.
const BESIDE: f32 = 16.0;

impl App {
    /// Builds the menu for `target` ("node", "frame", "canvas" or "selection", see
    /// `Workflows.menu-open`) and says where to show it; false when there is nothing to show.
    pub(super) fn workflows_menu_open(
        self: &Rc<Self>,
        target: &str,
        id: &str,
        x: f32,
        y: f32,
    ) -> bool {
        if self.wf.open.borrow().is_none() {
            return false;
        }
        let view = self.wf.view.get();
        let (w, h) = self.wf.size.get();
        let mut on_canvas = false;
        match target {
            "node" => {
                if !self.wf.selected.borrow().contains(id) {
                    self.workflows_change_selection(|selection| selection.only(id));
                }
            }
            "frame" => {
                if self.wf.selected.borrow().group() != Some(id) {
                    self.workflows_change_selection(|selection| selection.select_group(id));
                }
            }
            "canvas" => {
                let edge = self.wf.open.borrow().as_ref().and_then(|o| {
                    nearest_edge(&o.graph, &view, x, y)
                        .map(|i| (o.graph.edges[i].from.clone(), o.graph.edges[i].to.clone()))
                });
                match edge {
                    Some((from, to)) => self
                        .workflows_change_selection(|selection| selection.select_edge(&from, &to)),
                    None => on_canvas = true,
                }
            }
            _ => {}
        }
        // A paste and a new frame land where the canvas menu was opened; from the keyboard, in
        // the middle of the canvas (a paste then lands beside what was copied).
        let pointer = target == "canvas";
        let at = if pointer { (x, y) } else { (w / 2.0, h / 2.0) };
        self.wf.menu_at.set(view.to_world(at.0, at.1));
        self.with_canvas(|c| {
            c.set_pointer_in(pointer);
            c.set_pointer_x(at.0);
            c.set_pointer_y(at.1);
        });
        let Some((target, label, beside)) = self.workflows_menu_target(on_canvas) else {
            return false;
        };
        let facts = self.workflows_menu_facts();
        let mut list = items(target, &facts);
        // node actions (ADR-038): the node's own actions after its run items.
        if target == Target::Node {
            let node = self.workflows_selected();
            list = with_node_actions(list, self.workflows_menu_actions(&node));
        }
        let rows: Vec<WfMenuItem> = list
            .into_iter()
            .map(|item| WfMenuItem {
                id: item.id.into(),
                label: item.label.into(),
                enabled: item.enabled,
                reason: item.reason.into(),
                checked: item.checked,
                divider: item.divider,
                danger: item.danger,
            })
            .collect();
        let any = !rows.is_empty();
        self.wf.menu.set_vec(rows);
        let (mx, my) = if x >= 0.0 && y >= 0.0 { (x, y) } else { beside };
        self.with_view(|v| {
            v.set_menu_x(mx);
            v.set_menu_y(my);
            v.set_menu_label(label.into());
        });
        any
    }

    /// What the menu is for, from the selection (the canvas itself when `on_canvas` or when
    /// nothing is selected): the target, the words a screen reader says for the menu and where
    /// a menu opened from the keyboard shows.
    fn workflows_menu_target(&self, on_canvas: bool) -> Option<(Target, String, (f32, f32))> {
        let catalog = senvakara_app::catalog();
        let view = self.wf.view.get();
        let (w, h) = self.wf.size.get();
        let middle = (w / 2.0, h / 2.0);
        let open = self.wf.open.borrow();
        let wf = &open.as_ref()?.graph;
        let selection = self.wf.selected.borrow();
        if on_canvas {
            return Some((Target::Canvas, "Canvas menu".into(), middle));
        }
        if let Some(g) = selection.group().and_then(|id| groups::group(wf, id)) {
            let (x, y) = view.to_screen(g.x, g.y);
            let label = format!("Menu of frame {}", groups::shown_title(g));
            return Some((
                Target::Frame(g.color),
                label,
                (x + BESIDE, y + TITLE_H * view.zoom),
            ));
        }
        if let Some((from, to)) = selection.edge() {
            let index = wf.edges.iter().position(|e| e.from == from && e.to == to)?;
            let name = |id: &str| {
                wf.node(id)
                    .map(|n| title_of(n, catalog))
                    .unwrap_or_default()
            };
            let label = format!("Menu of the connection from {} to {}", name(from), name(to));
            let beside = edge_ends(wf, index, &view, |_| (0.0, 0.0))
                .map_or(middle, |(a, b)| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0));
            return Some((Target::Edge(wf.edges[index].kind), label, beside));
        }
        let first = selection.nodes().first().and_then(|id| wf.node(id));
        let Some(first) = first else {
            return Some((Target::Canvas, "Canvas menu".into(), middle));
        };
        let r = node_rect(&view, first.x, first.y);
        let beside = (r.x + BESIDE, r.y + r.h);
        Some(match selection.nodes().len() {
            1 => (
                Target::Node,
                format!("Menu of {}", title_of(first, catalog)),
                beside,
            ),
            n => (Target::Many, format!("Menu of {n} nodes"), beside),
        })
    }

    fn workflows_menu_facts(&self) -> Facts {
        let open = self.wf.open.borrow();
        let Some(o) = open.as_ref() else {
            return Facts::default();
        };
        let frame = self.wf.selected.borrow().group().map(str::to_string);
        let members = frame
            .as_deref()
            .map_or(0, |id| groups::members(&o.graph, id).len());
        let (nodes, frames) = (o.graph.nodes.len(), o.graph.groups.len());
        // The plan is made from the open graph: the borrow ends first.
        drop(open);
        let tidy_block = self.workflows_tidy_block();
        let node = self.workflows_selected();
        let several = self.wf.selected.borrow().nodes().len() > 1;
        let run_block = match &frame {
            Some(id) => self.workflows_frame_run_block(id),
            None if several => self.workflows_selection_run_block(),
            None => self.workflows_node_run_block(&node),
        };
        Facts {
            clipboard: !self.wf.clipboard.borrow().is_empty(),
            nodes,
            frames,
            members,
            tidy_block,
            run_block,
            log: !node.is_empty() && self.workflows_log_of(&node).is_some(),
        }
    }

    /// Why nothing of the workflow can run now: a run is going or being checked, or the
    /// workflow cannot run yet. `None` when a run may start.
    fn workflows_busy_block(&self) -> Option<&'static str> {
        if self.workflows_live_active() || self.wf.preflight.borrow().is_some() {
            Some(RUN_GOING)
        } else if !self
            .workflows_check_reason(self.wf.problems.borrow().len())
            .is_empty()
        {
            Some(NOT_READY)
        } else {
            None
        }
    }

    /// Why `node` cannot run on its own now, or `None` when it can.
    fn workflows_node_run_block(&self, node: &str) -> Option<&'static str> {
        let step = self
            .workflows_plan()
            .is_some_and(|p| p.steps.iter().any(|s| s.id == node));
        self.workflows_busy_block()
            .or((!step).then_some(NOT_A_STEP))
    }

    /// Why the nodes of frame `id` cannot run on their own now, or `None` when they can: the
    /// frame's nodes and those of frames wholly inside it, as a frame run takes them.
    pub(super) fn workflows_frame_run_block(&self, id: &str) -> Option<&'static str> {
        if let Some(block) = self.workflows_busy_block() {
            return Some(block);
        }
        let nodes = match self.wf.open.borrow().as_ref() {
            Some(o) => groups::lift(&o.graph, id).nodes,
            None => return Some(NO_FRAME_STEP),
        };
        // The plan is made from the open graph: the borrow above has ended.
        let step = self
            .workflows_plan()
            .is_some_and(|p| p.steps.iter().any(|s| nodes.contains(&s.id)));
        (!step).then_some(NO_FRAME_STEP)
    }

    /// Why the selected nodes cannot run or be checked on their own now, or `None` when they can:
    /// at least one of them is an action.
    fn workflows_selection_run_block(&self) -> Option<&'static str> {
        if let Some(block) = self.workflows_busy_block() {
            return Some(block);
        }
        let nodes = self.wf.selected.borrow().nodes().to_vec();
        let step = self
            .workflows_plan()
            .is_some_and(|p| p.steps.iter().any(|s| nodes.contains(&s.id)));
        (!step).then_some(NO_SELECTED_STEP)
    }

    /// "Run selected nodes", "Check selected nodes" and Ctrl+Enter on several nodes: the
    /// selected nodes that are actions run alone, in run order, or with `dry` only their checks.
    /// The ids are taken now; the run then goes the way every run goes (block reason, script
    /// review, sudo, preflight, confirmation).
    pub(super) fn workflows_selection_run(self: &Rc<Self>, dry: bool) {
        let nodes = self.wf.selected.borrow().nodes().to_vec();
        if !nodes.is_empty() {
            self.workflows_launch(Scope::Steps {
                part: Part::Selection,
                nodes,
                dry,
            });
        }
    }

    /// Runs the menu item `id` on the selection the menu was opened with.
    pub(super) fn workflows_menu_run(self: &Rc<Self>, id: &str) {
        let Some(action) = action(id) else { return };
        match action {
            Action::Command(_) => self.workflows_command(id),
            Action::Details => self.with_view(|v| v.set_inspector_shown(true)),
            Action::NewFrameHere => self.workflows_frame_new(),
            Action::SelectMembers => self.workflows_frame_select_members(),
            Action::TidyFrame => self.workflows_tidy_frame(),
            Action::DeleteFrameAndMembers => self.workflows_frame_delete_all(),
            Action::Color(color) => self.workflows_selected_frame_color(color),
            Action::RunFromHere => {
                let node = self.workflows_selected();
                if !node.is_empty() {
                    self.workflows_launch(Scope::FromHere(node));
                }
            }
            Action::RunFrame => self.workflows_frame_run(false),
            Action::CheckFrame => self.workflows_frame_run(true),
            Action::RunSelection => self.workflows_selection_run(false),
            Action::CheckSelection => self.workflows_selection_run(true),
            Action::CheckNode => {
                let node = self.workflows_selected();
                if !node.is_empty() {
                    self.workflows_launch(Scope::Steps {
                        part: Part::Node,
                        nodes: vec![node],
                        dry: true,
                    });
                }
            }
            Action::ShowLog => {
                let node = self.workflows_selected();
                self.workflows_show_log(&node);
            }
            Action::Node(node_action) => {
                let node = self.workflows_selected();
                if !node.is_empty() {
                    let id = super::node_state::action_id(node_action);
                    self.workflows_node_action(&node, id);
                }
            }
            Action::UsesService(on) => {
                let edge = self
                    .wf
                    .selected
                    .borrow()
                    .edge()
                    .map(|(from, to)| (from.to_string(), to.to_string()));
                if let Some((from, to)) = edge {
                    self.workflows_link_service(&from, &to, on);
                }
            }
        }
    }
}
