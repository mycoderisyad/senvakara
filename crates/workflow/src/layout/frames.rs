//! Auto layout that keeps frames (ADR-040). Which nodes a frame holds is not
//! stored: a node belongs to the smallest frame under its centre
//! ([`group_of`]). So the layout reads every node's frame before anything
//! moves, lays out each frame's own nodes as a band inside it, and refits the
//! frame around them, so after the layout each node belongs to the same frame
//! and no frame holds a node of another.
//!
//! A frame lying wholly inside another is its child and stays inside it.
//! Frames and the nodes of no frame are stacked top to bottom in the order the
//! user gave them; columns stay those of the whole graph, so order
//! connections still point right across frames. A frame that holds no node,
//! even through its children, keeps its size and moves with its children.

use super::{auto_layout, placed, Grid, Placed, LAYOUT_LANE_GAP};
use crate::graph::{group_of, Group, Workflow};
use crate::Catalog;
use std::cmp::Ordering;

/// A frame's new rectangle, in world units.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameRect {
    pub id: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// New node corners (in node order) and frame rectangles (in frame order).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FramedLayout {
    pub nodes: Vec<Placed>,
    pub frames: Vec<FrameRect>,
}

/// [`auto_layout`] that keeps every node in the frame that held it. `pad` is
/// the room between a frame's edge and what it holds, `title_h` the height of
/// its title bar above that room; both must be above zero, so a frame always
/// comes out larger than a frame inside it. Without frames the result is
/// [`auto_layout`]'s, with no frame rectangles; laying out the result again
/// changes nothing.
pub fn auto_layout_framed(
    wf: &Workflow,
    catalog: &Catalog,
    card_w: f32,
    card_h: f32,
    pad: f32,
    title_h: f32,
) -> FramedLayout {
    if wf.groups.is_empty() {
        return FramedLayout {
            nodes: auto_layout(wf, catalog, card_w, card_h),
            frames: Vec::new(),
        };
    }
    let n = wf.nodes.len();
    if n == 0 {
        return FramedLayout::default();
    }
    let groups = wf.groups.as_slice();
    let owner: Vec<Option<usize>> = wf
        .nodes
        .iter()
        .map(|node| {
            group_of(wf, node, card_w, card_h)
                .and_then(|g| groups.iter().position(|o| std::ptr::eq(o, g)))
        })
        .collect();
    let parent = parents(groups);
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); groups.len()];
    for (g, p) in parent.iter().enumerate() {
        if let Some(p) = *p {
            children[p].push(g);
        }
    }
    let mut filled = vec![false; groups.len()];
    for &first in &owner {
        let mut at = first;
        while let Some(g) = at.filter(|&g| !filled[g]) {
            filled[g] = true;
            at = parent[g];
        }
    }

    let left = wf.nodes.iter().map(|node| node.x).fold(f32::MAX, f32::min);
    let top = wf
        .nodes
        .iter()
        .map(|node| node.y)
        .chain(groups.iter().map(|g| g.y))
        .fold(f32::MAX, f32::min);
    let mut items: Vec<Item> = (0..groups.len())
        .filter(|&g| parent[g].is_none())
        .map(Item::Frame)
        .collect();
    let loose: Vec<usize> = (0..n).filter(|&i| owner[i].is_none()).collect();
    if !loose.is_empty() {
        items.push(Item::Band(loose));
    }

    let mut framer = Framer {
        grid: Grid::new(wf, catalog, card_w, card_h),
        groups,
        owner,
        children,
        filled,
        left: left.round(),
        pad,
        title_h,
        pos: vec![(0.0, 0.0); n],
        rects: groups.iter().map(|g| (g.x, g.y, g.w, g.h)).collect(),
    };
    framer.stack(items, top.round());
    FramedLayout {
        nodes: placed(wf, &framer.pos),
        frames: groups
            .iter()
            .zip(&framer.rects)
            .map(|(g, &(x, y, w, h))| FrameRect {
                id: g.id.clone(),
                x,
                y,
                w,
                h,
            })
            .collect(),
    }
}

/// Each frame's parent: the smallest other frame wholly containing it (the
/// rule a frame drag uses), the earlier one of two identical frames. Of two
/// containers of equal size the later wins, so a frame inside identical twins
/// hangs under the inner twin.
fn parents(groups: &[Group]) -> Vec<Option<usize>> {
    let within = |inner: &Group, outer: &Group| {
        inner.x >= outer.x
            && inner.y >= outer.y
            && inner.x + inner.w <= outer.x + outer.w
            && inner.y + inner.h <= outer.y + outer.h
    };
    let same = |a: &Group, b: &Group| (a.x, a.y, a.w, a.h) == (b.x, b.y, b.w, b.h);
    let area = |g: &Group| g.w * g.h;
    (0..groups.len())
        .map(|g| {
            let inner = &groups[g];
            let mut best: Option<usize> = None;
            for (p, outer) in groups.iter().enumerate() {
                if p == g || !within(inner, outer) || (same(inner, outer) && p > g) {
                    continue;
                }
                let smaller = best.is_none_or(|b| {
                    let (a, ab) = (area(outer), area(&groups[b]));
                    a < ab || (a == ab && p > b)
                });
                if smaller {
                    best = Some(p);
                }
            }
            best
        })
        .collect()
}

/// One block the layout stacks top to bottom: a frame with all it holds, or
/// nodes that share a band.
enum Item {
    Frame(usize),
    Band(Vec<usize>),
}

/// The layout under way: what was read before anything moved, and the new
/// node corners and frame rectangles (x, y, w, h).
struct Framer<'a> {
    grid: Grid<'a>,
    groups: &'a [Group],
    owner: Vec<Option<usize>>,
    children: Vec<Vec<usize>>,
    filled: Vec<bool>,
    left: f32,
    pad: f32,
    title_h: f32,
    pos: Vec<(f32, f32)>,
    rects: Vec<(f32, f32, f32, f32)>,
}

impl Framer<'_> {
    /// The top-left corner `item` had before the layout, as (y, x).
    fn corner(&self, item: &Item) -> (f32, f32) {
        match item {
            Item::Frame(g) => (self.groups[*g].y, self.groups[*g].x),
            Item::Band(nodes) => nodes.iter().fold((f32::MAX, f32::MAX), |(y, x), &i| {
                let node = &self.grid.wf.nodes[i];
                (y.min(node.y), x.min(node.x))
            }),
        }
    }

    /// Places `items` one under another from `top`, in the user's top to
    /// bottom order; returns the bottom of the last.
    fn stack(&mut self, mut items: Vec<Item>, top: f32) -> f32 {
        items.sort_by(|a, b| {
            self.corner(a)
                .partial_cmp(&self.corner(b))
                .unwrap_or(Ordering::Equal)
        });
        let mut y = top;
        for item in &items {
            y = self.place(item, y) + LAYOUT_LANE_GAP;
        }
        y - LAYOUT_LANE_GAP
    }

    /// Places `item` with its top at `top`; returns its bottom.
    fn place(&mut self, item: &Item, top: f32) -> f32 {
        let g = match item {
            Item::Band(nodes) => {
                return self.grid.place_band(nodes, self.left, top, &mut self.pos);
            }
            Item::Frame(g) => *g,
        };
        if !self.filled[g] {
            self.carry(g, top);
            return top + self.rects[g].3;
        }
        let mut items: Vec<Item> = self.children[g].iter().copied().map(Item::Frame).collect();
        let own: Vec<usize> = (0..self.owner.len())
            .filter(|&i| self.owner[i] == Some(g))
            .collect();
        if !own.is_empty() {
            items.push(Item::Band(own));
        }
        let bottom = self.stack(items, top + self.title_h + self.pad);

        let (mut x0, mut x1) = (f32::MAX, f32::MIN);
        for i in (0..self.owner.len()).filter(|&i| self.owner[i] == Some(g)) {
            x0 = x0.min(self.pos[i].0);
            x1 = x1.max(self.pos[i].0 + self.grid.card_w);
        }
        for &c in &self.children[g] {
            let (x, _, w, _) = self.rects[c];
            x0 = x0.min(x);
            x1 = x1.max(x + w);
        }
        let h = (bottom + self.pad - top).round();
        self.rects[g] = (
            (x0 - self.pad).round(),
            top.round(),
            (x1 - x0 + 2.0 * self.pad).round(),
            h,
        );
        top + h
    }

    /// Moves frame `g` and every frame under it as one piece, so `g`'s top-left
    /// corner lands at (`left`, `top`); sizes stay.
    fn carry(&mut self, g: usize, top: f32) {
        let groups = self.groups;
        let (dx, dy) = (self.left - groups[g].x, top - groups[g].y);
        let mut todo = vec![g];
        while let Some(f) = todo.pop() {
            let o = &groups[f];
            self.rects[f] = ((o.x + dx).round(), (o.y + dy).round(), o.w, o.h);
            todo.extend(self.children[f].iter().copied());
        }
    }
}
