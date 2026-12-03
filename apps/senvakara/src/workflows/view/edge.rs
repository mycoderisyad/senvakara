//! Connection curves between node cards.

use senvakara_app::workflow::EdgeKind;
use senvakara_app::Workflow;

use crate::workflows::geometry::{in_port, node_rect, out_port, visible_curve, View};
use crate::WfEdge;

/// One connection curve. "Runs on" links are drawn from the machine to the action, so a
/// machine's actions fan out to its right; order links go from the earlier action.
pub fn edge_row(wf: &Workflow, index: usize, view: &View, canvas: (f32, f32)) -> WfEdge {
    let e = &wf.edges[index];
    let (from, to) = match e.kind {
        EdgeKind::Target => (&e.to, &e.from),
        _ => (&e.from, &e.to),
    };
    let (Some(a), Some(b)) = (wf.node(from), wf.node(to)) else {
        return WfEdge::default();
    };
    let c = visible_curve(
        out_port(&node_rect(view, a.x, a.y)),
        in_port(&node_rect(view, b.x, b.y)),
        view.zoom,
        canvas,
    );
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
        let e = edge_row(&wf, 0, &view, (0.0, 0.0));
        assert_eq!(e.kind, "target");
        // Starts at the host's right edge (x 220), ends at the script's left edge (x 300).
        assert!(e.x <= 220.0 && e.x + e.w >= 300.0);
        assert!(e.commands.starts_with("M "));
    }
}
