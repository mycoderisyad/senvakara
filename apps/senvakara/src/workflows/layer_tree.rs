//! The Layers tab of the workflow editor's left panel: the open workflow as a tree, like the
//! layers list of a design tool. Frames hold the frames that lie wholly inside them and the nodes
//! whose centre they contain (ADR-040, the rules of `groups.rs`); nodes in no frame sit at the top
//! level. Rows are ordered by where they are on the canvas, top to bottom and then left to right.
//! A click on a row selects that node or frame on the canvas and brings it into view.
//!
//! The tree, the keyboard steps and the pan are pure and unit-tested; `panel.rs` holds the
//! handlers. The list is rebuilt after an edit or a selection change, never while a drag is going
//! (the drag lives in Slint until the drop, WF-PROD-10), and not at all while the tab is not on
//! screen (WF-PROD-37).

mod panel;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use senvakara_app::workflow::Group;
use senvakara_app::{Catalog, Workflow};
use slint::VecModel;

use crate::WfLayer;

use super::geometry::{Rect, View};
use super::groups;
use super::icons::{self, Glyph};
use super::selection::Selection;
use super::view::title_of;

/// What a row stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Frame,
    Node,
}

/// One row of the list, top to bottom.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Row {
    /// How many frames it is nested in.
    pub depth: usize,
    pub kind: Kind,
    /// The node's or the frame's id in the graph.
    pub id: String,
    pub title: String,
    /// A node's picture, as on its card; None for a frame and for a module the catalog does not
    /// know.
    pub icon: Option<Glyph>,
    /// A frame's palette colour; 0 for a node.
    pub color: u8,
    /// A frame that holds a frame or a node: it has a disclosure chevron.
    pub has_children: bool,
    /// A frame whose rows are hidden.
    pub collapsed: bool,
    pub selected: bool,
    /// The row of the frame it sits in.
    pub parent: Option<usize>,
}

impl Row {
    fn key(&self) -> (Kind, &str) {
        (self.kind, &self.id)
    }
}

/// A child of a frame or of the top level: a frame or a node, by its index in the graph.
#[derive(Clone, Copy)]
enum Item {
    Frame(usize),
    Node(usize),
}

/// The frame each frame nests in, by index: the smallest other frame that wholly contains it
/// (`groups::frames_within`). Of two frames with the same rectangle the one made first holds the
/// other, so no frame ever holds itself.
fn frame_parents(wf: &Workflow) -> Vec<Option<usize>> {
    let area = |g: &Group| g.w * g.h;
    let mut parents = vec![None; wf.groups.len()];
    for (outer, group) in wf.groups.iter().enumerate() {
        for id in groups::frames_within(wf, &group.id) {
            let Some(inner) = wf.groups.iter().position(|g| g.id == id) else {
                continue;
            };
            let same = area(group) == area(&wf.groups[inner]);
            if inner == outer || (same && inner < outer) {
                continue;
            }
            let closer = parents[inner].is_none_or(|p: usize| area(group) < area(&wf.groups[p]));
            if closer {
                parents[inner] = Some(outer);
            }
        }
    }
    parents
}

/// The rows of `wf`: each frame with what it holds beneath it, unless it is in `collapsed`.
pub(super) fn rows(
    wf: &Workflow,
    catalog: &Catalog,
    collapsed: &HashSet<String>,
    selection: &Selection,
) -> Vec<Row> {
    let index_of: HashMap<&str, usize> = wf
        .groups
        .iter()
        .enumerate()
        .map(|(i, g)| (g.id.as_str(), i))
        .collect();
    // Children by frame index; the last list is the top level.
    let top = wf.groups.len();
    let mut children: Vec<Vec<Item>> = vec![Vec::new(); top + 1];
    for (i, parent) in frame_parents(wf).into_iter().enumerate() {
        children[parent.unwrap_or(top)].push(Item::Frame(i));
    }
    for (i, node) in wf.nodes.iter().enumerate() {
        let frame = groups::frame_of(wf, node).and_then(|g| index_of.get(g.id.as_str()));
        children[frame.copied().unwrap_or(top)].push(Item::Node(i));
    }
    let place = |item: &Item| match *item {
        Item::Frame(i) => (wf.groups[i].y, wf.groups[i].x),
        Item::Node(i) => (wf.nodes[i].y, wf.nodes[i].x),
    };
    // Stable: things at the same place keep the graph's order, frames first.
    for list in &mut children {
        list.sort_by(|a, b| {
            let ((ay, ax), (by, bx)) = (place(a), place(b));
            ay.total_cmp(&by).then(ax.total_cmp(&bx))
        });
    }

    let mut out = Vec::with_capacity(wf.nodes.len() + wf.groups.len());
    // What is still to be written, last first: (item, depth, the row of its frame).
    let mut todo: Vec<(Item, usize, Option<usize>)> =
        children[top].iter().rev().map(|i| (*i, 0, None)).collect();
    while let Some((item, depth, parent)) = todo.pop() {
        match item {
            Item::Node(i) => {
                let node = &wf.nodes[i];
                out.push(Row {
                    depth,
                    kind: Kind::Node,
                    id: node.id.clone(),
                    title: title_of(node, catalog),
                    icon: catalog
                        .get(&node.module)
                        .map(|m| icons::resolve(&m.manifest)),
                    color: 0,
                    has_children: false,
                    collapsed: false,
                    selected: selection.contains(&node.id),
                    parent,
                });
            }
            Item::Frame(i) => {
                let group = &wf.groups[i];
                let has_children = !children[i].is_empty();
                let folded = has_children && collapsed.contains(&group.id);
                let at = out.len();
                out.push(Row {
                    depth,
                    kind: Kind::Frame,
                    id: group.id.clone(),
                    title: groups::shown_title(group),
                    icon: None,
                    color: group.color,
                    has_children,
                    collapsed: folded,
                    selected: selection.group() == Some(group.id.as_str()),
                    parent,
                });
                if !folded {
                    todo.extend(children[i].iter().rev().map(|c| (*c, depth + 1, Some(at))));
                }
            }
        }
    }
    out
}

/// What a screen reader says of row `index`: its title, what it is and the frame it is in.
pub(super) fn label(rows: &[Row], index: usize) -> String {
    let Some(row) = rows.get(index) else {
        return String::new();
    };
    let what = match row.kind {
        Kind::Frame => "frame",
        Kind::Node => "node",
    };
    match row.parent.and_then(|p| rows.get(p)) {
        Some(parent) => format!("{}, {what}, in {}", row.title, parent.title),
        None => format!("{}, {what}", row.title),
    }
}

/// A key the list takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
}

impl Key {
    /// The key by the word the view sends.
    pub(super) fn named(name: &str) -> Option<Key> {
        Some(match name {
            "up" => Key::Up,
            "down" => Key::Down,
            "left" => Key::Left,
            "right" => Key::Right,
            "home" => Key::Home,
            "end" => Key::End,
            _ => return None,
        })
    }
}

/// What a key does to the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// Nothing: the key has nowhere to go.
    Stay,
    /// The keyboard row moves to this row.
    To(usize),
    /// The frame of this row is collapsed (true) or expanded (false).
    Fold(usize, bool),
}

/// What `key` does with the keyboard on row `current`, as in any tree: Up and Down move by one
/// row; Left collapses an open frame, else goes to the frame the row is in; Right expands a
/// collapsed frame, else goes to the first row inside it.
pub(super) fn step(rows: &[Row], current: Option<usize>, key: Key) -> Step {
    let Some(last) = rows.len().checked_sub(1) else {
        return Step::Stay;
    };
    let current = current.filter(|&i| i <= last);
    match (key, current) {
        (Key::Home, _) | (Key::Down, None) => Step::To(0),
        (Key::End, _) | (Key::Up, None) => Step::To(last),
        (Key::Up, Some(i)) => Step::To(i.saturating_sub(1)),
        (Key::Down, Some(i)) => Step::To((i + 1).min(last)),
        (Key::Left | Key::Right, None) => Step::Stay,
        (Key::Left, Some(i)) => {
            let row = &rows[i];
            if row.has_children && !row.collapsed {
                Step::Fold(i, true)
            } else {
                row.parent.map_or(Step::Stay, Step::To)
            }
        }
        (Key::Right, Some(i)) => {
            let row = &rows[i];
            if !row.has_children {
                Step::Stay
            } else if row.collapsed {
                Step::Fold(i, false)
            } else {
                Step::To(i + 1)
            }
        }
    }
}

/// The view that brings world rectangle `item` to the middle of a canvas of `canvas` pixels at
/// the zoom `view` has. None when all of it is on screen already, or as much of it as fits (a
/// frame larger than the canvas that covers it), and while the canvas has no size yet.
pub(super) fn reveal(view: View, canvas: (f32, f32), item: &Rect) -> Option<View> {
    let (cw, ch) = canvas;
    if cw <= 0.0 || ch <= 0.0 {
        return None;
    }
    let (left, top) = view.to_screen(item.x, item.y);
    let (right, bottom) = view.to_screen(item.x + item.w, item.y + item.h);
    // Inside the canvas on this axis, or covering all of it.
    let shown =
        |from: f32, to: f32, size: f32| (from >= 0.0 && to <= size) || (from <= 0.0 && to >= size);
    if shown(left, right, cw) && shown(top, bottom, ch) {
        return None;
    }
    Some(View {
        pan_x: cw / 2.0 - (item.x + item.w / 2.0) * view.zoom,
        pan_y: ch / 2.0 - (item.y + item.h / 2.0) * view.zoom,
        zoom: view.zoom,
    })
}

/// The list's state for the session.
#[derive(Default)]
pub struct State {
    /// The rows Slint draws, and the same rows as built, by index.
    model: Rc<VecModel<WfLayer>>,
    rows: RefCell<Vec<Row>>,
    /// Frames whose rows are hidden, by frame id, for the workflow in `workflow`: frame ids
    /// repeat from one workflow to the next.
    collapsed: RefCell<HashSet<String>>,
    workflow: RefCell<String>,
    /// The row the keyboard is on.
    current: RefCell<Option<(Kind, String)>>,
}

#[cfg(test)]
mod tests;
