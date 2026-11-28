//! Auto layout (WF-IMPL-12): arranges the canvas left to right by run order,
//! one lane per machine. Columns are the run plan's layers (an action sits one
//! column right of every action it waits for); each host or device starts its
//! lane in the first column, with the actions that run on it to its right.
//! Inside one column of a lane, cards keep the top-to-bottom order the user
//! gave them. Actions with no machine yet share a last lane.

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
        let (Some(&a), Some(&b)) = (index.get(e.from.as_str()), index.get(e.to.as_str())) else {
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
    let column = |i: usize| if anchor[i] { 0 } else { first + layer[i] };

    // The user's order: top to bottom, then left to right, then as added.
    let by_place = |a: &usize, b: &usize| {
        let (na, nb) = (&wf.nodes[*a], &wf.nodes[*b]);
        na.y.partial_cmp(&nb.y)
            .unwrap_or(Ordering::Equal)
            .then(na.x.partial_cmp(&nb.x).unwrap_or(Ordering::Equal))
            .then(a.cmp(b))
    };
    let mut lanes: Vec<Option<usize>> = (0..n).filter(|&i| anchor[i]).map(Some).collect();
    lanes.sort_by(|a, b| by_place(&a.unwrap_or(0), &b.unwrap_or(0)));
    if (0..n).any(|i| !anchor[i] && lane_of[i].is_none()) {
        lanes.push(None);
    }

    let left = wf.nodes.iter().map(|node| node.x).fold(f32::MAX, f32::min);
    let top = wf.nodes.iter().map(|node| node.y).fold(f32::MAX, f32::min);
    let (left, top) = (left.round(), top.round());
    let mut pos: Vec<(f32, f32)> = vec![(0.0, 0.0); n];
    let mut y = top;
    for lane in lanes {
        let mut cells: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for i in 0..n {
            let here = if anchor[i] {
                lane == Some(i)
            } else {
                lane_of[i] == lane
            };
            if here {
                cells.entry(column(i)).or_default().push(i);
            }
        }
        let mut rows = 1;
        for (col, cell) in &mut cells {
            cell.sort_by(by_place);
            rows = rows.max(cell.len());
            for (row, &i) in cell.iter().enumerate() {
                pos[i] = (
                    left + *col as f32 * (card_w + LAYOUT_GAP_X),
                    y + row as f32 * (card_h + LAYOUT_GAP_Y),
                );
            }
        }
        y += rows as f32 * (card_h + LAYOUT_GAP_Y) - LAYOUT_GAP_Y + LAYOUT_LANE_GAP;
    }

    wf.nodes
        .iter()
        .zip(pos)
        .map(|(node, (x, y))| Placed {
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
