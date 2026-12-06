//! Frames on the workflow canvas (WF-PROD-16, ADR-040): titled, coloured rectangles drawn behind
//! the connections and cards. Which nodes a frame holds is never stored: a node belongs to the
//! smallest frame that contains its centre (`group_of`), asked when a gesture starts. Pure, so
//! every rule is unit-tested without a window; every change here reaches the graph through
//! `workflows_edit`, so it is one step of the undo stack.

use senvakara_app::workflow::{Group, Node, GROUP_COLORS, MAX_GROUPS};
use senvakara_app::Workflow;

use super::edit;
use super::geometry::{NODE_H, NODE_W};
use super::snap::GRID;

/// Room between the selected cards and a frame made around them, in world units. The title bar
/// comes on top of it, so the frame never covers a card's title.
pub const PAD: f32 = 24.0;
/// Height of a frame's title bar, the only part of a frame the pointer takes hold of.
pub const TITLE_H: f32 = 28.0;
/// The smallest a frame can be resized to, in world units.
pub const MIN_W: f32 = 160.0;
pub const MIN_H: f32 = 80.0;
/// The longest title validation accepts (the graph's `MAX_TITLE_LEN`, which the crate does not
/// re-export).
pub const MAX_TITLE_LEN: usize = 120;
/// Size of a frame made with "New frame here".
const NEW_W: f32 = 480.0;
const NEW_H: f32 = 320.0;

/// The palette colours by word, in the order of `Theme.frame-hues`. The word is what a screen
/// reader says and what the menu shows, so a colour never stands alone.
pub const COLOR_NAMES: [&str; GROUP_COLORS as usize] = [
    "Teal", "Blue", "Violet", "Pink", "Orange", "Yellow", "Green", "Grey",
];

/// Why no frame can be added, once the workflow holds [`MAX_GROUPS`].
pub const FULL: &str = "A workflow holds at most 100 frames: ungroup one first.";

/// The word for palette colour `color`.
pub fn color_name(color: u8) -> &'static str {
    COLOR_NAMES
        .get(usize::from(color))
        .copied()
        .unwrap_or("Grey")
}

/// The title a frame shows: its own, or a word when it has none, so a frame is always named.
pub fn shown_title(group: &Group) -> String {
    if group.title.trim().is_empty() {
        "Untitled frame".into()
    } else {
        group.title.clone()
    }
}

/// "1 node" | "3 nodes" | "No nodes".
pub fn count_text(count: usize) -> String {
    match count {
        0 => "No nodes".into(),
        1 => "1 node".into(),
        n => format!("{n} nodes"),
    }
}

pub fn group<'a>(wf: &'a Workflow, id: &str) -> Option<&'a Group> {
    wf.groups.iter().find(|g| g.id == id)
}

/// Whether world point (`x`, `y`) lies in `g`, by the same rule as the graph's `group_of`: left
/// and top edges count, right and bottom ones do not.
fn holds(g: &Group, x: f32, y: f32) -> bool {
    x >= g.x && x < g.x + g.w && y >= g.y && y < g.y + g.h
}

/// The frame under world point (`x`, `y`): the smallest that contains it, the first of equal
/// size.
pub fn frame_at(wf: &Workflow, x: f32, y: f32) -> Option<&Group> {
    let mut best: Option<&Group> = None;
    for g in wf.groups.iter().filter(|g| holds(g, x, y)) {
        if best.is_none_or(|b| g.w * g.h < b.w * b.h) {
            best = Some(g);
        }
    }
    best
}

/// The frame a node belongs to: the frame under its card's centre (the graph's `group_of` with
/// the canvas card size; a test holds the two together).
pub fn frame_of<'a>(wf: &'a Workflow, node: &Node) -> Option<&'a Group> {
    frame_at(wf, node.x + NODE_W / 2.0, node.y + NODE_H / 2.0)
}

/// The nodes frame `id` holds, in graph order.
pub fn members(wf: &Workflow, id: &str) -> Vec<String> {
    wf.nodes
        .iter()
        .filter(|n| frame_of(wf, n).is_some_and(|g| g.id == id))
        .map(|n| n.id.clone())
        .collect()
}

/// A fresh group id: `g1`, `g2`, ... skipping ids in use.
fn new_id(wf: &Workflow) -> String {
    (1..)
        .map(|i| format!("g{i}"))
        .find(|id| group(wf, id).is_none())
        .expect("an unused id")
}

/// "Group N" with the lowest N no frame is titled with yet.
fn next_title(wf: &Workflow) -> String {
    (1..)
        .map(|i| format!("Group {i}"))
        .find(|t| !wf.groups.iter().any(|g| &g.title == t))
        .expect("an unused title")
}

/// The palette colour after the newest frame's, so frames made one after another differ.
fn next_color(wf: &Workflow) -> u8 {
    wf.groups.last().map_or(0, |g| (g.color + 1) % GROUP_COLORS)
}

/// The frame made around nodes `ids`: their bounding box, [`PAD`] on every side and the title
/// bar on top, as (x, y, w, h). None when none of them exists.
pub fn around(wf: &Workflow, ids: &[String]) -> Option<(f32, f32, f32, f32)> {
    let mut nodes = wf.nodes.iter().filter(|n| ids.contains(&n.id)).peekable();
    nodes.peek()?;
    let (mut left, mut top, mut right, mut bottom) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for n in nodes {
        left = left.min(n.x);
        top = top.min(n.y);
        right = right.max(n.x + NODE_W);
        bottom = bottom.max(n.y + NODE_H);
    }
    Some((
        left - PAD,
        top - PAD - TITLE_H,
        right - left + 2.0 * PAD,
        bottom - top + 2.0 * PAD + TITLE_H,
    ))
}

/// Adds a frame with the next title and colour at (x, y, w, h); its id, or None when the
/// workflow already holds [`MAX_GROUPS`].
fn add(wf: &mut Workflow, (x, y, w, h): (f32, f32, f32, f32)) -> Option<String> {
    if wf.groups.len() >= MAX_GROUPS {
        return None;
    }
    let id = new_id(wf);
    wf.groups.push(Group {
        id: id.clone(),
        title: next_title(wf),
        color: next_color(wf),
        x: x.round(),
        y: y.round(),
        w: w.round(),
        h: h.round(),
    });
    Some(id)
}

/// Frames nodes `ids` (Ctrl+G); the new frame's id.
pub fn create_around(wf: &mut Workflow, ids: &[String]) -> Option<String> {
    let rect = around(wf, ids)?;
    add(wf, rect)
}

/// "New frame here": an empty frame whose corner is at world (`x`, `y`), on the grid.
pub fn create_at(wf: &mut Workflow, x: f32, y: f32) -> Option<String> {
    let snap = |v: f32| (v / GRID).round() * GRID;
    add(wf, (snap(x), snap(y), NEW_W, NEW_H))
}

/// What a drag of a frame's title bar moves, decided at the press: the frame, every frame lying
/// wholly inside it, and the nodes those frames hold.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lift {
    pub frames: Vec<String>,
    pub nodes: Vec<String>,
}

/// Frame `id` and the frames wholly inside it, in graph order.
pub fn frames_within(wf: &Workflow, id: &str) -> Vec<String> {
    let Some(outer) = group(wf, id) else {
        return Vec::new();
    };
    let inside = |g: &Group| {
        g.x >= outer.x
            && g.y >= outer.y
            && g.x + g.w <= outer.x + outer.w
            && g.y + g.h <= outer.y + outer.h
    };
    wf.groups
        .iter()
        .filter(|g| g.id == id || inside(g))
        .map(|g| g.id.clone())
        .collect()
}

pub fn lift(wf: &Workflow, id: &str) -> Lift {
    let frames = frames_within(wf, id);
    if frames.is_empty() {
        return Lift::default();
    }
    let nodes = wf
        .nodes
        .iter()
        .filter(|n| frame_of(wf, n).is_some_and(|g| frames.contains(&g.id)))
        .map(|n| n.id.clone())
        .collect();
    Lift { frames, nodes }
}

/// Moves what `lift` holds by (`dx`, `dy`) world units.
pub fn shift(wf: &mut Workflow, lift: &Lift, dx: f32, dy: f32) {
    for g in wf.groups.iter_mut().filter(|g| lift.frames.contains(&g.id)) {
        g.x = (g.x + dx).round();
        g.y = (g.y + dy).round();
    }
    for id in &lift.nodes {
        if let Some((x, y)) = wf.node(id).map(|n| (n.x, n.y)) {
            edit::move_node(wf, id, x + dx, y + dy);
        }
    }
}

/// The frame `g` after its handle (`hx`, `hy`) moved by (`dx`, `dy`) world units: -1 moves the
/// left or top side, 1 the right or bottom one, 0 neither. A moved side lands on the grid unless
/// `free` (Alt held), and never closer to the other side than [`MIN_W`] or [`MIN_H`]. Returns
/// (x, y, w, h).
pub fn resized(
    g: &Group,
    (hx, hy): (i32, i32),
    (dx, dy): (f32, f32),
    free: bool,
) -> (f32, f32, f32, f32) {
    let snap = |v: f32| if free { v } else { (v / GRID).round() * GRID };
    let (mut left, mut top) = (g.x, g.y);
    let (mut right, mut bottom) = (g.x + g.w, g.y + g.h);
    if dx != 0.0 {
        match hx.signum() {
            -1 => left = snap(left + dx).min(right - MIN_W),
            1 => right = snap(right + dx).max(left + MIN_W),
            _ => {}
        }
    }
    if dy != 0.0 {
        match hy.signum() {
            -1 => top = snap(top + dy).min(bottom - MIN_H),
            1 => bottom = snap(bottom + dy).max(top + MIN_H),
            _ => {}
        }
    }
    (left, top, right - left, bottom - top)
}

pub fn resize(wf: &mut Workflow, id: &str, handle: (i32, i32), by: (f32, f32), free: bool) {
    if let Some(g) = wf.groups.iter_mut().find(|g| g.id == id) {
        let (x, y, w, h) = resized(g, handle, by, free);
        (g.x, g.y, g.w, g.h) = (x.round(), y.round(), w.round(), h.round());
    }
}

pub fn set_title(wf: &mut Workflow, id: &str, title: &str) {
    if let Some(g) = wf.groups.iter_mut().find(|g| g.id == id) {
        g.title = title.trim().chars().take(MAX_TITLE_LEN).collect();
    }
}

/// Gives frame `id` palette colour `color`; a colour outside the palette changes nothing.
pub fn set_color(wf: &mut Workflow, id: &str, color: u8) {
    if color >= GROUP_COLORS {
        return;
    }
    if let Some(g) = wf.groups.iter_mut().find(|g| g.id == id) {
        g.color = color;
    }
}

/// Ungroup: removes the frame and keeps its nodes where they are.
pub fn remove(wf: &mut Workflow, id: &str) {
    wf.groups.retain(|g| g.id != id);
}

/// Removes the frame and the nodes it holds, with their connections.
pub fn remove_with_members(wf: &mut Workflow, id: &str) {
    for node in members(wf, id) {
        edit::delete_node(wf, &node);
    }
    remove(wf, id);
}

/// Frame indices in drawing order: larger frames first, so a frame inside another is drawn,
/// and pressed, over it.
pub fn draw_order(wf: &Workflow) -> Vec<usize> {
    let mut order: Vec<usize> = (0..wf.groups.len()).collect();
    order.sort_by(|&a, &b| {
        let area = |i: usize| wf.groups[i].w * wf.groups[i].h;
        area(b).total_cmp(&area(a))
    });
    order
}

/// One line of the Outline (WF-PROD-20).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// A frame's heading, by its index in `groups`.
    Heading(usize),
    /// A node by its index in `nodes`; `framed` when it sits under a heading.
    Node { index: usize, framed: bool },
}

/// The Outline: first the nodes outside every frame, under no heading, then each frame in the
/// order it was made with the nodes it holds beneath it, each list in graph order.
pub fn outline(wf: &Workflow) -> Vec<Line> {
    let frame: Vec<Option<&str>> = wf
        .nodes
        .iter()
        .map(|n| frame_of(wf, n).map(|g| g.id.as_str()))
        .collect();
    let mut lines: Vec<Line> = (0..wf.nodes.len())
        .filter(|&i| frame[i].is_none())
        .map(|index| Line::Node {
            index,
            framed: false,
        })
        .collect();
    for (g, group) in wf.groups.iter().enumerate() {
        lines.push(Line::Heading(g));
        lines.extend(
            (0..wf.nodes.len())
                .filter(|&i| frame[i] == Some(group.id.as_str()))
                .map(|index| Line::Node {
                    index,
                    framed: true,
                }),
        );
    }
    lines
}

#[cfg(test)]
mod tests;
