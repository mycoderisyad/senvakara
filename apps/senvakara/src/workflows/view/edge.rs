//! Connection curves between node cards.

use senvakara_app::workflow::{EdgeKind, Node};
use senvakara_app::Workflow;

use crate::workflows::geometry::{in_port, node_rect, out_port, visible_curve, View};
use crate::WfEdge;

/// One connection curve. "Runs on" links are drawn from the machine to the action, so a
/// machine's actions fan out to its right; order links go from the earlier action. `shift`
/// says how far a node is drawn from where the graph has it, in world units: the lifted cards
/// of a drag (WF-PROD-10), (0, 0) for every other node.
pub fn edge_row(
    wf: &Workflow,
    index: usize,
    view: &View,
    canvas: (f32, f32),
    shift: impl Fn(&str) -> (f32, f32),
) -> WfEdge {
    let e = &wf.edges[index];
    let Some((start, end)) = edge_ends(wf, index, view, shift) else {
        return WfEdge::default();
    };
    let c = visible_curve(start, end, view.zoom, canvas);
    WfEdge {
        x: c.x,
        y: c.y,
        w: c.w,
        h: c.h,
        dash: c.dash,
        commands: c.commands.into(),
        kind: match e.kind {
            EdgeKind::Target => "target",
            EdgeKind::After => "after",
            EdgeKind::DependsOn => "depends_on",
        }
        .into(),
        // Health is not part of the drawing; `App::workflows_edge_row` sets it.
        down: false,
    }
}

/// Where connection `index` starts and ends on screen, as [`edge_row`] draws it; None when an
/// end is missing.
pub fn edge_ends(
    wf: &Workflow,
    index: usize,
    view: &View,
    shift: impl Fn(&str) -> (f32, f32),
) -> Option<((f32, f32), (f32, f32))> {
    let e = wf.edges.get(index)?;
    let (from, to) = match e.kind {
        EdgeKind::Target => (&e.to, &e.from),
        _ => (&e.from, &e.to),
    };
    let rect = |n: &Node| {
        let (dx, dy) = shift(&n.id);
        node_rect(view, n.x + dx, n.y + dy)
    };
    Some((
        out_port(&rect(wf.node(from)?)),
        in_port(&rect(wf.node(to)?)),
    ))
}

#[cfg(test)]
mod tests {
    use super::super::tests::setup;
    use super::*;
    use crate::workflows::edit::connect;

    #[test]
    fn runs_on_links_are_drawn_from_the_machine() {
        let (mut wf, catalog, _) = setup();
        connect(&mut wf, &catalog, "n2", "n1").unwrap();
        let view = View {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: 1.0,
        };
        let e = edge_row(&wf, 0, &view, (0.0, 0.0), |_| (0.0, 0.0));
        assert_eq!(e.kind, "target");
        // Starts at the host's right edge (x 220), ends at the script's left edge (x 300).
        assert!(e.x <= 220.0 && e.x + e.w >= 300.0);
        assert!(e.commands.starts_with("M "));
    }

    #[test]
    fn a_lifted_card_takes_its_end_of_the_curve_along() {
        let (mut wf, catalog, _) = setup();
        connect(&mut wf, &catalog, "n2", "n1").unwrap();
        let view = View {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: 2.0,
        };
        let still = edge_row(&wf, 0, &view, (0.0, 0.0), |_| (0.0, 0.0));
        // The script (n2) is drawn 100 world units lower: 200 px at zoom 2.
        let shift = |id: &str| if id == "n2" { (0.0, 100.0) } else { (0.0, 0.0) };
        let moved = edge_row(&wf, 0, &view, (0.0, 0.0), shift);
        assert_eq!((moved.x, moved.w), (still.x, still.w));
        assert_eq!(moved.y, still.y);
        assert_eq!(moved.h, still.h + 200.0);
        // The same shift written into the graph gives the same curve.
        wf.nodes[1].y += 100.0;
        assert_eq!(edge_row(&wf, 0, &view, (0.0, 0.0), |_| (0.0, 0.0)), moved);
    }
}
