//! Auto layout (WF-IMPL-12): arranges the canvas left to right by run order,
//! one lane per machine. Columns are the run plan's layers (an action sits one
//! column right of every action it waits for); each host or device starts its
//! lane in the first column, with the actions that run on it to its right.
//! Inside one column of a lane, cards keep the top-to-bottom order the user
//! gave them. Actions with no machine yet share a last lane.
//!
//! With frames on the canvas (ADR-040), [`auto_layout_framed`] keeps every
//! node in the frame that held it: each frame's nodes are laid out as a band
//! inside it and the frame is refitted around them (`frames`). [`tidy_frame`]
//! does that for one frame and leaves everything outside it where it is.

mod frames;

pub use frames::{auto_layout_framed, keeps_members, tidy_frame, FrameRect, FramedLayout};

use crate::graph::{EdgeKind, Workflow};
use crate::Catalog;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

/// Space between two columns, in world units.
pub const LAYOUT_GAP_X: f32 = 80.0;
/// Space between two cards of one lane.
pub const LAYOUT_GAP_Y: f32 = 28.0;
/// Extra space between two lanes, so each machine reads as its own band.
pub const LAYOUT_LANE_GAP: f32 = 56.0;

/// A node's new top-left corner.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub id: String,
    pub x: f32,
    pub y: f32,
}

/// New positions for every node of `wf` (in node order), for cards of
/// `card_w` by `card_h` world units. The top-left corner of the graph stays
/// where it was. A loop read from disk does not stop it: the nodes caught in
/// it go in the last column.
pub fn auto_layout(wf: &Workflow, catalog: &Catalog, card_w: f32, card_h: f32) -> Vec<Placed> {
    let n = wf.nodes.len();
    if n == 0 {
        return Vec::new();
    }
    let grid = Grid::new(wf, catalog, card_w, card_h);
    let left = wf.nodes.iter().map(|node| node.x).fold(f32::MAX, f32::min);
    let top = wf.nodes.iter().map(|node| node.y).fold(f32::MAX, f32::min);
    let mut pos: Vec<(f32, f32)> = vec![(0.0, 0.0); n];
    let all: Vec<usize> = (0..n).collect();
    grid.place_band(&all, left.round(), top.round(), &mut pos);
    placed(wf, &pos)
}

/// The columns and lanes of one graph: which nodes are machines, the machine
/// each action runs on and the column of every node, for the whole graph.
struct Grid<'a> {
    wf: &'a Workflow,
    anchor: Vec<bool>,
    lane_of: Vec<Option<usize>>,
    column: Vec<usize>,
    card_w: f32,
    card_h: f32,
}

impl<'a> Grid<'a> {
    fn new(wf: &'a Workflow, catalog: &Catalog, card_w: f32, card_h: f32) -> Self {
        let n = wf.nodes.len();
        let index: BTreeMap<&str, usize> = wf
            .nodes
            .iter()
            .enumerate()
            .map(|(i, node)| (node.id.as_str(), i))
            .collect();
        let anchor: Vec<bool> = wf
            .nodes
            .iter()
            .map(|node| catalog.get(&node.module).is_some_and(|m| m.is_anchor()))
            .collect();

        // The machine each action runs on: its first "runs on" connection.
        let mut lane_of: Vec<Option<usize>> = vec![None; n];
        let mut preds: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
        for e in &wf.edges {
            let (Some(&a), Some(&b)) = (index.get(e.from.as_str()), index.get(e.to.as_str()))
            else {
                continue;
            };
            if a == b || anchor[a] {
                continue;
            }
            match e.kind {
                EdgeKind::Target if anchor[b] && lane_of[a].is_none() => lane_of[a] = Some(b),
                kind if kind.orders() && !anchor[b] => {
                    preds[b].insert(a);
                }
                _ => {}
            }
        }

        let layer = layers(&anchor, &preds);
        let first = usize::from(anchor.iter().any(|&a| a));
        let column = (0..n)
            .map(|i| if anchor[i] { 0 } else { first + layer[i] })
            .collect();
        Grid {
            wf,
            anchor,
            lane_of,
            column,
            card_w,
            card_h,
        }
    }

    /// The user's order: top to bottom, then left to right, then as added.
    fn by_place(&self, a: &usize, b: &usize) -> Ordering {
        let (na, nb) = (&self.wf.nodes[*a], &self.wf.nodes[*b]);
        na.y.partial_cmp(&nb.y)
            .unwrap_or(Ordering::Equal)
            .then(na.x.partial_cmp(&nb.x).unwrap_or(Ordering::Equal))
            .then(a.cmp(b))
    }

    /// Places `members` in lanes from (`left`, `top`) into `pos`; returns the
    /// bottom of its last row. An action whose machine is not among `members`
    /// goes in the band's last lane, with the actions that have no machine.
    fn place_band(&self, members: &[usize], left: f32, top: f32, pos: &mut [(f32, f32)]) -> f32 {
        let mut inside = vec![false; self.wf.nodes.len()];
        for &i in members {
            inside[i] = true;
        }
        let lane_in = |i: usize| self.lane_of[i].filter(|l| inside[*l]);
        let mut anchors: Vec<usize> = members
            .iter()
            .copied()
            .filter(|&i| self.anchor[i])
            .collect();
        anchors.sort_by(|a, b| self.by_place(a, b));
        let mut lanes: Vec<Option<usize>> = anchors.into_iter().map(Some).collect();
        if members
            .iter()
            .any(|&i| !self.anchor[i] && lane_in(i).is_none())
        {
            lanes.push(None);
        }

        let mut y = top;
        for lane in lanes {
            let mut cells: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
            for &i in members {
                let here = if self.anchor[i] {
                    lane == Some(i)
                } else {
                    lane_in(i) == lane
                };
                if here {
                    cells.entry(self.column[i]).or_default().push(i);
                }
            }
            let mut rows = 1;
            for (col, cell) in &mut cells {
                cell.sort_by(|a, b| self.by_place(a, b));
                rows = rows.max(cell.len());
                for (row, &i) in cell.iter().enumerate() {
                    pos[i] = (
                        left + *col as f32 * (self.card_w + LAYOUT_GAP_X),
                        y + row as f32 * (self.card_h + LAYOUT_GAP_Y),
                    );
                }
            }
            y += rows as f32 * (self.card_h + LAYOUT_GAP_Y) - LAYOUT_GAP_Y + LAYOUT_LANE_GAP;
        }
        y - LAYOUT_LANE_GAP
    }
}

/// `pos` as rounded [`Placed`] corners, in node order.
fn placed(wf: &Workflow, pos: &[(f32, f32)]) -> Vec<Placed> {
    wf.nodes
        .iter()
        .zip(pos)
        .map(|(node, &(x, y))| Placed {
            id: node.id.clone(),
            x: x.round(),
            y: y.round(),
        })
        .collect()
}

/// Each action's layer: 0 when it waits for nothing, else one more than the
/// deepest action it waits for. Anchors get 0. Nodes in a loop go one past
/// the deepest layer.
fn layers(anchor: &[bool], preds: &[BTreeSet<usize>]) -> Vec<usize> {
    let n = anchor.len();
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (b, p) in preds.iter().enumerate() {
        for &a in p {
            succs[a].push(b);
        }
    }
    let mut waiting: Vec<usize> = preds.iter().map(BTreeSet::len).collect();
    let mut layer = vec![0; n];
    let mut done = vec![false; n];
    let mut ready: Vec<usize> = (0..n).filter(|&i| waiting[i] == 0).collect();
    while let Some(a) = ready.pop() {
        done[a] = true;
        for &b in &succs[a] {
            layer[b] = layer[b].max(layer[a] + 1);
            waiting[b] -= 1;
            if waiting[b] == 0 {
                ready.push(b);
            }
        }
    }
    if done.iter().any(|d| !d) {
        let deepest = (0..n).filter(|&i| done[i]).map(|i| layer[i]).max();
        let past = deepest.map_or(0, |d| d + 1);
        for i in (0..n).filter(|&i| !done[i]) {
            layer[i] = past;
        }
    }
    layer
}

#[cfg(test)]
mod tests;
