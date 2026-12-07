//! Frames on the canvas, in the Outline and in the inspector (WF-PROD-16, WF-PROD-20): their
//! rows, and the handlers that make, rename, recolour, resize, run and remove them. The rules are
//! in `groups.rs`; every change goes through `workflows_edit`, so it is one step of the undo
//! stack.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use slint::Model;

use senvakara_app::workflow::Group;
use senvakara_app::Workflow;

use super::geometry::View;
use super::groups::{self, count_text, shown_title, Line};
use super::live::{frame_status, run_shape, run_word_holds, FrameStatus, Member};
use super::scope::{Part, Scope};
use crate::{App, WfFrame, WfOutlineItem, Workflows};

/// How many nodes each frame holds, by frame id; asked once per fill, since a pan fills the rows
/// on every move.
fn member_counts(wf: &Workflow) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for g in wf.nodes.iter().filter_map(|n| groups::frame_of(wf, n)) {
        *counts.entry(g.id.as_str()).or_insert(0) += 1;
    }
    counts
}

/// The screen row of frame `g`, which holds `count` nodes and says `status` of the run.
fn frame_row(
    g: &Group,
    count: usize,
    status: &FrameStatus,
    view: &View,
    selected: bool,
    lifted: bool,
) -> WfFrame {
    let (x, y) = view.to_screen(g.x, g.y);
    WfFrame {
        id: g.id.clone().into(),
        title: shown_title(g).into(),
        color: i32::from(g.color),
        color_name: groups::color_name(g.color).into(),
        x,
        y,
        w: g.w * view.zoom,
        h: g.h * view.zoom,
        selected,
        lifted,
        count_text: count_text(count).into(),
        status_text: status.text.as_str().into(),
        status_tone: status.tone.into(),
    }
}

/// The Outline rows of `wf` (see [`groups::outline`]).
fn outline_rows(
    wf: &Workflow,
    counts: &HashMap<&str, usize>,
    selected: Option<&str>,
) -> Vec<WfOutlineItem> {
    groups::outline(wf)
        .into_iter()
        .map(|line| match line {
            Line::Heading(i) => {
                let g = &wf.groups[i];
                WfOutlineItem {
                    heading: true,
                    id: g.id.clone().into(),
                    title: shown_title(g).into(),
                    color: i32::from(g.color),
                    color_name: groups::color_name(g.color).into(),
                    count_text: count_text(counts.get(g.id.as_str()).copied().unwrap_or(0)).into(),
                    selected: selected == Some(g.id.as_str()),
                    index: -1,
                    framed: false,
                }
            }
            Line::Node { index, framed } => WfOutlineItem {
                index: index as i32,
                framed,
                ..WfOutlineItem::default()
            },
        })
        .collect()
}

impl App {
    /// Binds the frame, Outline and menu models.
    pub(super) fn workflows_frames_init(&self, w: &Workflows<'_>) {
        w.set_frames(self.wf.frames.clone().into());
        w.set_outline(self.wf.outline.clone().into());
        w.set_menu_items(self.wf.menu.clone().into());
    }

    /// Fills the frame rows, the Outline and the selected frame; `inspector` also sets the
    /// frame's title field, which an edit typed there leaves alone so the cursor stays.
    pub(super) fn workflows_fill_frames(&self, inspector: bool) {
        let view = self.wf.view.get();
        let group = self.wf.selected.borrow().group().map(str::to_string);
        let (rows, outline, selected, title) = {
            let open = self.wf.open.borrow();
            let drag = self.wf.drag.borrow();
            match open.as_ref() {
                Some(o) => {
                    let wf = &o.graph;
                    let counts = member_counts(wf);
                    let statuses = self.workflows_frame_statuses(o.id.as_str(), wf);
                    let row = |g: &Group| {
                        let selected = group.as_deref() == Some(g.id.as_str());
                        let count = counts.get(g.id.as_str()).copied().unwrap_or(0);
                        let status = statuses.get(g.id.as_str()).cloned().unwrap_or_default();
                        frame_row(
                            g,
                            count,
                            &status,
                            &view,
                            selected,
                            drag.is_frame_lifted(&g.id),
                        )
                    };
                    let rows: Vec<WfFrame> = groups::draw_order(wf)
                        .into_iter()
                        .map(|i| row(&wf.groups[i]))
                        .collect();
                    let frame = group.as_deref().and_then(|id| groups::group(wf, id));
                    // The field shows the stored title: empty, not "Untitled frame".
                    let title = frame.map(|g| g.title.clone()).unwrap_or_default();
                    (
                        rows,
                        outline_rows(wf, &counts, group.as_deref()),
                        frame.map(row),
                        title,
                    )
                }
                None => (Vec::new(), Vec::new(), None, String::new()),
            }
        };
        super::sync_rows(&self.wf.frames, rows);
        super::sync_rows(&self.wf.outline, outline);
        self.with_view(|v| {
            if inspector || selected.is_none() {
                v.set_sel_frame_title(title.into());
            }
            v.set_sel_frame(selected.unwrap_or_default());
        });
    }

    /// What the latest run of workflow `id` says of each frame of `wf`, by frame id: its own
    /// nodes and those of the frames wholly inside it, as "Run this frame" takes them, counted
    /// while their cards still show the run's word. Frames with no step in the run are left out;
    /// with no run at all this costs nothing.
    fn workflows_frame_statuses(&self, id: &str, wf: &Workflow) -> HashMap<String, FrameStatus> {
        let lives = self.wf.live.borrow();
        let Some(live) = lives.get(id) else {
            return HashMap::new();
        };
        if wf.groups.is_empty() {
            return HashMap::new();
        }
        let dry = live.mode.dry();
        let outdated = dry && live.outdated(&run_shape(wf));
        let mut own: HashMap<&str, Vec<Member>> = HashMap::new();
        for node in &wf.nodes {
            let Some(frame) = groups::frame_of(wf, node) else {
                continue;
            };
            let Some(member) = live.member(&node.id, outdated) else {
                continue;
            };
            let state_ms = self.workflows_node_state(&node.id).map(|(_, at)| at);
            if run_word_holds(live.active(), dry, live.ended_at(), state_ms) {
                own.entry(frame.id.as_str()).or_default().push(member);
            }
        }
        if own.is_empty() {
            return HashMap::new();
        }
        wf.groups
            .iter()
            .filter_map(|g| {
                let members: Vec<Member> = groups::frames_within(wf, &g.id)
                    .iter()
                    .filter_map(|inner| own.get(inner.as_str()))
                    .flatten()
                    .copied()
                    .collect();
                Some((g.id.clone(), frame_status(&members, dry)?))
            })
            .collect()
    }

    /// A run event arrived: rewrites the status of the frames whose words changed, and only
    /// those; a batch that changed none touches no row.
    pub(super) fn workflows_live_frames(&self) {
        let selected = self.wf.selected.borrow().group().map(str::to_string);
        let mut chosen = None;
        {
            let open = self.wf.open.borrow();
            let Some(o) = open.as_ref() else { return };
            let statuses = self.workflows_frame_statuses(&o.id, &o.graph);
            for index in 0..self.wf.frames.row_count() {
                let Some(mut row) = self.wf.frames.row_data(index) else {
                    continue;
                };
                let status = statuses.get(row.id.as_str()).cloned().unwrap_or_default();
                if row.status_text != status.text.as_str() || row.status_tone != status.tone {
                    row.status_text = status.text.as_str().into();
                    row.status_tone = status.tone.into();
                    self.wf.frames.set_row_data(index, row.clone());
                    if selected.as_deref() == Some(row.id.as_str()) {
                        chosen = Some(row);
                    }
                }
            }
        }
        if let Some(row) = chosen {
            self.with_view(|v| v.set_sel_frame(row));
        }
    }

    /// An Outline heading was picked: its frame is selected alone.
    pub(super) fn workflows_pick_frame(self: &Rc<Self>, id: &str) {
        self.workflows_change_selection(|selection| selection.select_group(id));
    }

    /// Ctrl+G, "Add to new frame", "Frame selection": a frame around the selected nodes, which
    /// is then selected.
    pub(super) fn workflows_frame_selection(self: &Rc<Self>) {
        let ids = self.wf.selected.borrow().nodes().to_vec();
        if ids.is_empty() {
            return;
        }
        let mut made = None;
        self.workflows_edit(|wf| made = groups::create_around(wf, &ids));
        self.workflows_frame_made(made);
    }

    /// "New frame here": an empty frame where the canvas menu was opened.
    pub(super) fn workflows_frame_new(self: &Rc<Self>) {
        let (x, y) = self.wf.menu_at.get();
        let mut made = None;
        self.workflows_edit(|wf| made = groups::create_at(wf, x, y));
        self.workflows_frame_made(made);
    }

    fn workflows_frame_made(self: &Rc<Self>, made: Option<String>) {
        match made {
            Some(id) => self.workflows_change_selection(|selection| selection.select_group(&id)),
            None => self.workflows_error(groups::FULL),
        }
    }

    /// Ctrl+Shift+G, Ungroup, Delete on a frame: removes the selected frame, or the frames that
    /// hold the selected nodes; the nodes stay where they are.
    pub(super) fn workflows_ungroup(self: &Rc<Self>) {
        let ids: Vec<String> = {
            let selection = self.wf.selected.borrow();
            let open = self.wf.open.borrow();
            let Some(o) = open.as_ref() else { return };
            match selection.group() {
                Some(id) => vec![id.to_string()],
                None => {
                    let mut ids: Vec<String> = selection
                        .nodes()
                        .iter()
                        .filter_map(|n| o.graph.node(n))
                        .filter_map(|n| groups::frame_of(&o.graph, n))
                        .map(|g| g.id.clone())
                        .collect();
                    ids.dedup();
                    ids
                }
            }
        };
        if ids.is_empty() {
            return;
        }
        self.workflows_edit(|wf| ids.iter().for_each(|id| groups::remove(wf, id)));
        self.workflows_frames_gone();
    }

    /// "Delete frame and members": the selected frame and the nodes it holds, as one change.
    pub(super) fn workflows_frame_delete_all(self: &Rc<Self>) {
        let Some(id) = self.wf.selected.borrow().group().map(str::to_string) else {
            return;
        };
        self.workflows_edit(|wf| groups::remove_with_members(wf, &id));
        self.workflows_frames_gone();
    }

    /// "Select members": the nodes the selected frame holds become the selection.
    pub(super) fn workflows_frame_select_members(self: &Rc<Self>) {
        let ids = {
            let open = self.wf.open.borrow();
            let selection = self.wf.selected.borrow();
            match (open.as_ref(), selection.group()) {
                (Some(o), Some(id)) => groups::members(&o.graph, id),
                _ => return,
            }
        };
        self.workflows_change_selection(|selection| {
            selection.replace(ids.iter().map(String::as_str))
        });
    }

    /// "Run this frame", and "Check this frame" with `dry`: the selected frame's nodes, and those
    /// of frames wholly inside it, run alone, or only their checks. The ids are taken now; the
    /// run then goes the way every run goes (block reason, script review, sudo, preflight,
    /// confirmation).
    pub(super) fn workflows_frame_run(self: &Rc<Self>, dry: bool) {
        let scope = {
            let open = self.wf.open.borrow();
            let selection = self.wf.selected.borrow();
            let (Some(o), Some(id)) = (open.as_ref(), selection.group()) else {
                return;
            };
            let Some(g) = groups::group(&o.graph, id) else {
                return;
            };
            Scope::Steps {
                part: Part::Frame(shown_title(g)),
                nodes: groups::lift(&o.graph, id).nodes,
                dry,
            }
        };
        self.workflows_launch(scope);
    }

    /// Drops from the selection what a removal took away, then shows the result.
    pub(super) fn workflows_frames_gone(self: &Rc<Self>) {
        let (nodes, frames): (HashSet<String>, HashSet<String>) = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| {
                (
                    o.graph.nodes.iter().map(|n| n.id.clone()).collect(),
                    o.graph.groups.iter().map(|g| g.id.clone()).collect(),
                )
            })
            .unwrap_or_default();
        self.workflows_change_selection(|selection| {
            selection.retain(|id| nodes.contains(id));
            selection.retain_group(|id| frames.contains(id));
        });
    }

    /// A frame was resized from handle (`hx`, `hy`) by (`dx`, `dy`) screen pixels.
    pub(super) fn workflows_frame_resize(
        self: &Rc<Self>,
        id: &str,
        handle: (i32, i32),
        (dx, dy): (f32, f32),
        free: bool,
    ) {
        let zoom = self.wf.view.get().zoom;
        self.workflows_edit(|wf| groups::resize(wf, id, handle, (dx / zoom, dy / zoom), free));
        self.workflows_refresh(false);
    }

    /// A title for frame `id`: `typing` in the inspector's field, where the keystrokes of one
    /// title undo as one step and the field keeps its text, or set at once by a rename on the
    /// canvas, which the inspector then shows.
    pub(super) fn workflows_frame_title(self: &Rc<Self>, id: &str, text: &str, typing: bool) {
        let key = typing.then(|| format!("frame-title:{id}"));
        self.workflows_edit_as(key.as_deref(), |wf| groups::set_title(wf, id, text));
        self.workflows_refresh(!typing);
    }

    pub(super) fn workflows_frame_color(self: &Rc<Self>, id: &str, color: i32) {
        let Ok(color) = u8::try_from(color) else {
            return;
        };
        self.workflows_edit(|wf| groups::set_color(wf, id, color));
        self.workflows_refresh(false);
    }

    /// Frame `id` gets palette colour `color` (the menu's colour items act on the selection).
    pub(super) fn workflows_selected_frame_color(self: &Rc<Self>, color: u8) {
        if let Some(id) = self.wf.selected.borrow().group().map(str::to_string) {
            self.workflows_frame_color(&id, i32::from(color));
        }
    }
}
