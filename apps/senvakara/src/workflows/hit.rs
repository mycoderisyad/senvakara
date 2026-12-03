//! What lies under the pointer or inside a marquee on the canvas (WF-PROD-11). Pure, in screen
//! pixels, so every rule is unit-tested without a window: Rust asks once on release, never per
//! pointer move.

use senvakara_app::Workflow;

use super::geometry::{curve_points, node_rect, Rect, View};
use super::view::edge_ends;

/// How close to a connection's curve a click must land to select it, in screen pixels.
pub const EDGE_TOLERANCE: f32 = 6.0;
/// Straight pieces a curve is cut into for the distance test.
const SEGMENTS: usize = 32;

/// The ids of the nodes whose card overlaps `area` at all (a partial overlap counts), in graph
/// order. `area` may have been dragged in any direction: a negative width or height is taken
/// from the other side.
pub fn nodes_in_rect(wf: &Workflow, view: &View, area: Rect) -> Vec<String> {
    let area = normalized(area);
    wf.nodes
        .iter()
        .filter(|n| {
            let r = node_rect(view, n.x, n.y);
            r.x < area.x + area.w
                && r.x + r.w > area.x
                && r.y < area.y + area.h
                && r.y + r.h > area.y
        })
        .map(|n| n.id.clone())
        .collect()
}

/// The connection a click at (`x`, `y`) selects: the one whose curve passes nearest, within
/// [`EDGE_TOLERANCE`]; on an exact tie the first in graph order. A click on a card selects no
/// connection, because cards are drawn over them.
pub fn nearest_edge(wf: &Workflow, view: &View, x: f32, y: f32) -> Option<usize> {
    if wf
        .nodes
        .iter()
        .any(|n| node_rect(view, n.x, n.y).contains(x, y))
    {
        return None;
    }
    let mut best: Option<(usize, f32)> = None;
    for index in 0..wf.edges.len() {
        let Some((start, end)) = edge_ends(wf, index, view, |_| (0.0, 0.0)) else {
            continue;
        };
        let points = curve_points(start, end, view.zoom, SEGMENTS);
        let distance = points
            .windows(2)
            .map(|s| to_segment((x, y), s[0], s[1]))
            .fold(f32::MAX, f32::min);
        if distance <= EDGE_TOLERANCE && best.is_none_or(|(_, d)| distance < d) {
            best = Some((index, distance));
        }
    }
    best.map(|(index, _)| index)
}

fn normalized(r: Rect) -> Rect {
    Rect {
        x: r.x.min(r.x + r.w),
        y: r.y.min(r.y + r.h),
        w: r.w.abs(),
        h: r.h.abs(),
    }
}

/// Distance from `p` to the segment from `a` to `b`.
fn to_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0.0, 1.0)
    };
    let (cx, cy) = (a.0 + dx * t, a.1 + dy * t);
    ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use senvakara_app::workflow::{Edge, EdgeKind, Node};

    fn node(id: &str, x: f32, y: f32) -> Node {
        Node {
            id: id.into(),
            module: "automation.custom_script".into(),
            x,
            y,
            ..Node::default()
        }
    }

    fn after(from: &str, to: &str) -> Edge {
        Edge {
            from: from.into(),
            to: to.into(),
            kind: EdgeKind::After,
            when: Default::default(),
        }
    }

    fn view(pan_x: f32, pan_y: f32, zoom: f32) -> View {
        View { pan_x, pan_y, zoom }
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    /// Cards 220 x 84 at zoom 1: a at 0, b at 400, c at 800 (world x), all at y 0.
    fn row_of_three() -> Workflow {
        Workflow {
            nodes: vec![
                node("a", 0.0, 0.0),
                node("b", 400.0, 0.0),
                node("c", 800.0, 0.0),
            ],
            ..Workflow::default()
        }
    }

    #[test]
    fn a_marquee_picks_every_card_it_touches_even_partly() {
        let wf = row_of_three();
        let v = view(0.0, 0.0, 1.0);
        // From inside a to just past b's left edge.
        assert_eq!(
            nodes_in_rect(&wf, &v, rect(100.0, 10.0, 301.0, 10.0)),
            ["a", "b"]
        );
        // Only touching b's left edge is not an overlap.
        assert_eq!(
            nodes_in_rect(&wf, &v, rect(300.0, 10.0, 100.0, 10.0)),
            Vec::<String>::new()
        );
        // Below every card.
        assert!(nodes_in_rect(&wf, &v, rect(0.0, 100.0, 2000.0, 50.0)).is_empty());
    }

    #[test]
    fn a_marquee_dragged_up_and_left_works_the_same() {
        let wf = row_of_three();
        let v = view(0.0, 0.0, 1.0);
        assert_eq!(
            nodes_in_rect(&wf, &v, rect(900.0, 50.0, -500.0, -40.0)),
            ["b", "c"]
        );
    }

    #[test]
    fn a_marquee_follows_pan_and_zoom() {
        let wf = row_of_three();
        // Zoom 0.5 and panned 100 px right: b is drawn at 300..410, c at 500..610.
        let v = view(100.0, 20.0, 0.5);
        assert_eq!(nodes_in_rect(&wf, &v, rect(420.0, 30.0, 100.0, 5.0)), ["c"]);
        assert_eq!(
            nodes_in_rect(&wf, &v, rect(405.0, 30.0, 100.0, 5.0)),
            ["b", "c"]
        );
        // Above the cards, which start at y 20.
        assert!(nodes_in_rect(&wf, &v, rect(0.0, 0.0, 1000.0, 19.0)).is_empty());
    }

    #[test]
    fn a_click_on_the_curve_selects_it_and_six_pixels_away_still_does() {
        let mut wf = row_of_three();
        wf.edges.push(after("a", "b"));
        let v = view(0.0, 0.0, 1.0);
        // The curve runs from a's right port (220, 42) to b's left port (400, 42); between two
        // cards at the same height it is a straight line.
        assert_eq!(nearest_edge(&wf, &v, 310.0, 42.0), Some(0));
        assert_eq!(nearest_edge(&wf, &v, 310.0, 48.0), Some(0));
        assert_eq!(nearest_edge(&wf, &v, 310.0, 36.0), Some(0));
        assert_eq!(nearest_edge(&wf, &v, 310.0, 48.5), None);
        assert_eq!(nearest_edge(&wf, &v, 310.0, 100.0), None);
    }

    #[test]
    fn the_tolerance_is_in_screen_pixels_whatever_the_zoom() {
        let mut wf = row_of_three();
        wf.edges.push(after("a", "b"));
        // Zoom 2: the line is at y 84 from x 440 to 800.
        let v = view(0.0, 0.0, 2.0);
        assert_eq!(nearest_edge(&wf, &v, 600.0, 90.0), Some(0));
        assert_eq!(nearest_edge(&wf, &v, 600.0, 91.0), None);
    }

    #[test]
    fn cards_win_over_the_connections_under_them() {
        let mut wf = row_of_three();
        wf.edges.push(after("a", "b"));
        let v = view(0.0, 0.0, 1.0);
        // On a's right edge, where the curve starts.
        assert_eq!(nearest_edge(&wf, &v, 219.0, 42.0), None);
    }

    #[test]
    fn the_nearest_connection_wins_and_a_tie_goes_to_the_first() {
        let mut wf = Workflow {
            nodes: vec![
                node("a", 0.0, 0.0),
                node("b", 400.0, 0.0),
                node("c", 0.0, 10.0 + 84.0),
                node("d", 400.0, 10.0 + 84.0),
            ],
            ..Workflow::default()
        };
        // Two straight lines 94 px apart: y 42 and y 136. Far enough not to tie; then the same
        // line twice ties.
        wf.edges.push(after("a", "b"));
        wf.edges.push(after("c", "d"));
        let v = view(0.0, 0.0, 1.0);
        assert_eq!(nearest_edge(&wf, &v, 300.0, 44.0), Some(0));
        assert_eq!(nearest_edge(&wf, &v, 300.0, 132.0), Some(1));
        wf.edges.push(after("a", "b"));
        assert_eq!(nearest_edge(&wf, &v, 300.0, 44.0), Some(0));
    }

    #[test]
    fn a_runs_on_link_is_hit_where_it_is_drawn_from_the_machine() {
        let mut wf = row_of_three();
        // "b runs on a": drawn from a (the machine) to b.
        wf.edges.push(Edge {
            from: "b".into(),
            to: "a".into(),
            kind: EdgeKind::Target,
            when: Default::default(),
        });
        let v = view(0.0, 0.0, 1.0);
        assert_eq!(nearest_edge(&wf, &v, 310.0, 42.0), Some(0));
    }
}
