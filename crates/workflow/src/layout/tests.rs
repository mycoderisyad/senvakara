use super::*;
use crate::graph::{group_of, Edge, Group, Node};

const W: f32 = 220.0;
const H: f32 = 84.0;
const PAD: f32 = 24.0;
const TITLE_H: f32 = 28.0;

fn node(id: &str, module: &str, x: f32, y: f32) -> Node {
    Node {
        id: id.into(),
        module: module.into(),
        title: String::new(),
        x,
        y,
        params: Default::default(),
        binding: None,
        scripts: Default::default(),
        ..Default::default()
    }
}

fn host(id: &str, x: f32, y: f32) -> Node {
    node(id, "host.ssh", x, y)
}

fn action(id: &str, x: f32, y: f32) -> Node {
    node(id, "automation.custom_script", x, y)
}

fn edge(from: &str, to: &str, kind: EdgeKind) -> Edge {
    Edge {
        from: from.into(),
        to: to.into(),
        kind,
        when: Default::default(),
    }
}

fn at(placed: &[Placed], id: &str) -> (f32, f32) {
    let p = placed.iter().find(|p| p.id == id).unwrap();
    (p.x, p.y)
}

fn overlapping(placed: &[Placed]) -> Option<(String, String)> {
    for (i, a) in placed.iter().enumerate() {
        for b in &placed[i + 1..] {
            if (a.x - b.x).abs() < W && (a.y - b.y).abs() < H {
                return Some((a.id.clone(), b.id.clone()));
            }
        }
    }
    None
}

fn graph(nodes: Vec<Node>, edges: Vec<Edge>) -> Workflow {
    Workflow {
        nodes,
        edges,
        ..Workflow::default()
    }
}

fn catalog() -> Catalog {
    Catalog::bundled().unwrap()
}

fn frame(id: &str, x: f32, y: f32, w: f32, h: f32) -> Group {
    Group {
        id: id.into(),
        title: id.into(),
        color: 0,
        x,
        y,
        w,
        h,
    }
}

fn framed(wf: &Workflow) -> FramedLayout {
    auto_layout_framed(wf, &catalog(), W, H, PAD, TITLE_H)
}

/// `wf` with `layout` applied, as the canvas applies it.
fn applied(wf: &Workflow, layout: &FramedLayout) -> Workflow {
    let mut out = wf.clone();
    for p in &layout.nodes {
        let n = out.nodes.iter_mut().find(|n| n.id == p.id).unwrap();
        (n.x, n.y) = (p.x, p.y);
    }
    for f in &layout.frames {
        let g = out.groups.iter_mut().find(|g| g.id == f.id).unwrap();
        (g.x, g.y, g.w, g.h) = (f.x, f.y, f.w, f.h);
    }
    out
}

/// Each node with the frame it belongs to.
fn owners(wf: &Workflow) -> Vec<(String, Option<String>)> {
    wf.nodes
        .iter()
        .map(|n| (n.id.clone(), group_of(wf, n, W, H).map(|g| g.id.clone())))
        .collect()
}

fn rect(wf: &Workflow, id: &str) -> (f32, f32, f32, f32) {
    let g = wf.groups.iter().find(|g| g.id == id).unwrap();
    (g.x, g.y, g.w, g.h)
}

/// Whether `outer` holds `inner` with room on every side.
fn strictly_inside(inner: (f32, f32, f32, f32), outer: (f32, f32, f32, f32)) -> bool {
    inner.0 > outer.0
        && inner.1 > outer.1
        && inner.0 + inner.2 < outer.0 + outer.2
        && inner.1 + inner.3 < outer.1 + outer.3
}

/// A node and a frame under its centre that is neither its own frame nor one
/// holding its own frame.
fn foreign(wf: &Workflow) -> Option<(String, String)> {
    for n in &wf.nodes {
        let own = group_of(wf, n, W, H).map(|g| (g.x, g.y, g.w, g.h));
        let (cx, cy) = (n.x + W / 2.0, n.y + H / 2.0);
        for g in &wf.groups {
            let r = (g.x, g.y, g.w, g.h);
            let under = cx >= g.x && cx < g.x + g.w && cy >= g.y && cy < g.y + g.h;
            if under && own.is_none_or(|o| o != r && !strictly_inside(o, r)) {
                return Some((n.id.clone(), g.id.clone()));
            }
        }
    }
    None
}

#[test]
fn an_empty_graph_has_nothing_to_place() {
    assert!(auto_layout(&Workflow::default(), &catalog(), W, H).is_empty());
}

#[test]
fn columns_follow_the_run_order_and_each_machine_gets_its_own_lane() {
    // Scattered on purpose: the second host sits above the first.
    let wf = graph(
        vec![
            host("h1", 500.0, 400.0),
            host("h2", 900.0, 100.0),
            action("a", 40.0, 700.0),
            action("b", 10.0, 20.0),
            action("c", 300.0, 300.0),
        ],
        vec![
            edge("a", "h1", EdgeKind::Target),
            edge("b", "h1", EdgeKind::Target),
            edge("c", "h2", EdgeKind::Target),
            edge("a", "b", EdgeKind::After),
            // Across machines: c uses the service of b, so it sits right of b.
            edge("b", "c", EdgeKind::DependsOn),
        ],
    );
    let placed = auto_layout(&wf, &catalog(), W, H);
    assert_eq!(placed.len(), 5);
    let col = W + LAYOUT_GAP_X;
    // The graph keeps its top-left corner (10, 20).
    assert_eq!(at(&placed, "h2"), (10.0, 20.0));
    // h2 was higher, so its lane comes first; one row tall.
    assert_eq!(at(&placed, "c").1, 20.0);
    let lane2 = 20.0 + H + LAYOUT_LANE_GAP;
    assert_eq!(at(&placed, "h1"), (10.0, lane2));
    assert_eq!(at(&placed, "a"), (10.0 + col, lane2));
    assert_eq!(at(&placed, "b"), (10.0 + 2.0 * col, lane2));
    assert_eq!(at(&placed, "c").0, 10.0 + 3.0 * col);
    assert_eq!(overlapping(&placed), None);
}

#[test]
fn cards_in_one_column_keep_the_users_top_to_bottom_order() {
    let mut wf = graph(
        vec![
            host("h", 0.0, 0.0),
            action("first_added", 0.0, 500.0),
            action("second_added", 0.0, 200.0),
        ],
        vec![
            edge("first_added", "h", EdgeKind::Target),
            edge("second_added", "h", EdgeKind::Target),
        ],
    );
    let placed = auto_layout(&wf, &catalog(), W, H);
    let (upper, lower) = (at(&placed, "second_added"), at(&placed, "first_added"));
    assert_eq!(upper.0, lower.0);
    assert_eq!(lower.1 - upper.1, H + LAYOUT_GAP_Y);
    assert_eq!(upper.1, 0.0);
    // Laying out again changes nothing.
    for p in &placed {
        let n = wf.nodes.iter_mut().find(|n| n.id == p.id).unwrap();
        (n.x, n.y) = (p.x, p.y);
    }
    assert_eq!(auto_layout(&wf, &catalog(), W, H), placed);
}

#[test]
fn actions_without_a_machine_share_the_last_lane() {
    let wf = graph(
        vec![
            action("loose", 0.0, 0.0),
            host("h", 0.0, 900.0),
            action("placed", 0.0, 900.0),
        ],
        vec![edge("placed", "h", EdgeKind::Target)],
    );
    let placed = auto_layout(&wf, &catalog(), W, H);
    assert_eq!(at(&placed, "h").1, 0.0);
    assert!(at(&placed, "loose").1 > at(&placed, "placed").1);
    // Only actions: no empty machine column on the left.
    let alone = graph(
        vec![action("x", 50.0, 60.0), action("y", 0.0, 0.0)],
        vec![edge("y", "x", EdgeKind::After)],
    );
    let placed = auto_layout(&alone, &catalog(), W, H);
    assert_eq!(at(&placed, "y"), (0.0, 0.0));
    assert_eq!(at(&placed, "x"), (W + LAYOUT_GAP_X, 0.0));
}

#[test]
fn a_loop_read_from_disk_still_lays_out_without_overlaps() {
    let wf = graph(
        vec![
            action("a", 0.0, 0.0),
            action("b", 0.0, 0.0),
            action("c", 0.0, 0.0),
        ],
        vec![
            edge("a", "b", EdgeKind::After),
            edge("b", "c", EdgeKind::After),
            edge("c", "b", EdgeKind::After),
        ],
    );
    let placed = auto_layout(&wf, &catalog(), W, H);
    assert_eq!(at(&placed, "a").0, 0.0);
    assert_eq!(at(&placed, "b").0, W + LAYOUT_GAP_X);
    assert_eq!(overlapping(&placed), None);
}

#[test]
fn a_hundred_node_graph_has_no_overlaps() {
    let mut wf = Workflow::default();
    for h in 0..5 {
        wf.nodes
            .push(host(&format!("h{h}"), (h * 37) as f32, (h * 11) as f32));
    }
    for i in 0..95 {
        let id = format!("a{i}");
        // Deterministic scatter, so cards start on top of each other.
        wf.nodes.push(action(
            &id,
            ((i * 53) % 400) as f32,
            ((i * 29) % 300) as f32,
        ));
        if i % 7 != 0 {
            wf.edges
                .push(edge(&id, &format!("h{}", i % 5), EdgeKind::Target));
        }
        if i >= 3 {
            wf.edges
                .push(edge(&format!("a{}", (i * 7 + 3) % i), &id, EdgeKind::After));
        }
    }
    let placed = auto_layout(&wf, &catalog(), W, H);
    assert_eq!(placed.len(), 100);
    assert_eq!(overlapping(&placed), None);
    // Every order connection points right.
    for e in wf.edges.iter().filter(|e| e.kind.orders()) {
        assert!(at(&placed, &e.from).0 < at(&placed, &e.to).0, "{e:?}");
    }
}

#[test]
fn auto_layout_keeps_every_node_in_the_frame_that_held_it() {
    let mut wf = graph(
        vec![
            host("db", 40.0, 60.0),
            action("pg_install", 300.0, 60.0),
            action("pg_conf", 300.0, 200.0),
            host("web", 40.0, 560.0),
            action("nginx", 300.0, 560.0),
            host("mon", 800.0, 100.0),
            action("probe", 1100.0, 100.0),
            action("notify", 900.0, 900.0),
        ],
        vec![
            edge("pg_install", "db", EdgeKind::Target),
            edge("pg_conf", "db", EdgeKind::Target),
            edge("nginx", "web", EdgeKind::Target),
            edge("probe", "mon", EdgeKind::Target),
            edge("pg_install", "pg_conf", EdgeKind::After),
            edge("nginx", "notify", EdgeKind::After),
            // The web server uses the configured database, across frames.
            edge("pg_conf", "nginx", EdgeKind::DependsOn),
        ],
    );
    wf.groups = vec![
        frame("g1", 0.0, 0.0, 600.0, 400.0),
        frame("g2", 0.0, 500.0, 600.0, 300.0),
    ];
    let before = owners(&wf);
    assert_eq!(before[0].1.as_deref(), Some("g1"));
    assert_eq!(before[4].1.as_deref(), Some("g2"));
    assert_eq!(before[5].1, None);

    let layout = framed(&wf);
    let after = applied(&wf, &layout);
    assert_eq!(owners(&after), before);
    assert_eq!(foreign(&after), None);
    let (a, b) = (rect(&after, "g1"), rect(&after, "g2"));
    let apart = a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1 || a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0;
    assert!(apart, "{a:?} {b:?}");
    assert_eq!(overlapping(&layout.nodes), None);
    // Frames hug their cards: the title bar and the room above the first row.
    assert_eq!(a, (16.0, 0.0, 868.0, 160.0));
    assert_eq!(at(&layout.nodes, "db"), (40.0, TITLE_H + PAD));
    // Order connections still point right across frames.
    for e in wf.edges.iter().filter(|e| e.kind.orders()) {
        assert!(
            at(&layout.nodes, &e.from).0 < at(&layout.nodes, &e.to).0,
            "{e:?}"
        );
    }
    // Laying out again changes nothing.
    assert_eq!(framed(&after), layout);
}

#[test]
fn a_frame_inside_a_frame_stays_inside_with_its_own_nodes_and_an_empty_frame_keeps_its_size() {
    let mut wf = graph(
        vec![
            host("h1", 40.0, 60.0),
            action("a", 350.0, 260.0),
            action("b", 420.0, 380.0),
        ],
        vec![
            edge("a", "h1", EdgeKind::Target),
            edge("b", "h1", EdgeKind::Target),
            edge("a", "b", EdgeKind::After),
        ],
    );
    wf.groups = vec![
        frame("outer", 0.0, 0.0, 800.0, 600.0),
        frame("inner", 300.0, 200.0, 400.0, 300.0),
        frame("empty", 1000.0, 0.0, 300.0, 200.0),
        frame("empty_inner", 1020.0, 40.0, 100.0, 100.0),
    ];
    let before = owners(&wf);
    assert_eq!(before[0].1.as_deref(), Some("outer"));
    assert_eq!(before[1].1.as_deref(), Some("inner"));

    let layout = framed(&wf);
    let after = applied(&wf, &layout);
    assert_eq!(owners(&after), before);
    assert_eq!(foreign(&after), None);
    assert_eq!(overlapping(&layout.nodes), None);
    let (outer, inner) = (rect(&after, "outer"), rect(&after, "inner"));
    assert!(strictly_inside(inner, outer), "{inner:?} {outer:?}");
    assert_eq!(outer, (16.0, 0.0, 892.0, 376.0));
    assert_eq!(inner, (316.0, 192.0, 568.0, 160.0));
    // The empty frame moves under the others with its size and its child.
    let empty = rect(&after, "empty");
    assert_eq!(empty, (40.0, 376.0 + LAYOUT_LANE_GAP, 300.0, 200.0));
    let child = rect(&after, "empty_inner");
    assert_eq!((child.0 - empty.0, child.1 - empty.1), (20.0, 40.0));
    assert_eq!((child.2, child.3), (100.0, 100.0));
    assert_eq!(framed(&after), layout);
}

#[test]
fn without_frames_the_layout_is_the_plain_one() {
    let wf = graph(
        vec![
            host("h1", 500.0, 400.0),
            action("a", 40.0, 700.0),
            action("b", 10.0, 20.0),
        ],
        vec![
            edge("a", "h1", EdgeKind::Target),
            edge("b", "h1", EdgeKind::Target),
            edge("a", "b", EdgeKind::After),
        ],
    );
    let plain = FramedLayout {
        nodes: auto_layout(&wf, &catalog(), W, H),
        frames: Vec::new(),
    };
    assert_eq!(framed(&wf), plain);
    // Frames with no node to lay out stay where they are.
    let bare = Workflow {
        groups: vec![frame("g1", 5.0, 5.0, 300.0, 200.0)],
        ..Workflow::default()
    };
    assert_eq!(framed(&bare), FramedLayout::default());
}

fn tidied(wf: &Workflow, id: &str) -> FramedLayout {
    tidy_frame(wf, &catalog(), id, W, H, PAD, TITLE_H)
}

fn position(wf: &Workflow, id: &str) -> (f32, f32) {
    let n = wf.nodes.iter().find(|n| n.id == id).unwrap();
    (n.x, n.y)
}

#[test]
fn tidying_a_frame_rearranges_its_nodes_compactly_and_leaves_the_rest_alone() {
    // c and d wait for p, which lies outside: in the whole graph they sit in
    // columns 1 and 2, but the frame only needs two.
    let mut wf = graph(
        vec![
            action("p", 20.0, 20.0),
            action("c", 520.0, 160.0),
            action("d", 800.0, 230.0),
            action("q", 1300.0, 600.0),
            action("r", 50.0, 550.0),
        ],
        vec![
            edge("p", "c", EdgeKind::After),
            edge("c", "d", EdgeKind::After),
        ],
    );
    wf.groups = vec![
        frame("g1", 500.0, 100.0, 700.0, 300.0),
        frame("g2", 0.0, 500.0, 400.0, 300.0),
    ];
    let before = owners(&wf);
    assert_eq!(before[1].1.as_deref(), Some("g1"));
    assert_eq!(before[2].1.as_deref(), Some("g1"));

    let layout = tidied(&wf, "g1");
    // Only the frame's own nodes and frame are in the result.
    let ids: Vec<&str> = layout.nodes.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["c", "d"]);
    assert_eq!(layout.frames.len(), 1);
    assert_eq!(layout.frames[0].id, "g1");
    // The first column in use sits at the frame's left edge.
    let col = W + LAYOUT_GAP_X;
    assert_eq!(at(&layout.nodes, "c"), (500.0 + PAD, 100.0 + TITLE_H + PAD));
    assert_eq!(
        at(&layout.nodes, "d"),
        (500.0 + PAD + col, 100.0 + TITLE_H + PAD)
    );
    assert_ne!(at(&layout.nodes, "d"), position(&wf, "d"));

    let after = applied(&wf, &layout);
    // The frame keeps its top-left corner and hugs what it holds.
    assert_eq!(
        rect(&after, "g1"),
        (
            500.0,
            100.0,
            2.0 * W + LAYOUT_GAP_X + 2.0 * PAD,
            TITLE_H + 2.0 * PAD + H
        )
    );
    assert_eq!(owners(&after), before);
    assert_eq!(foreign(&after), None);
    // Nodes and frames outside keep their exact positions.
    for id in ["p", "q", "r"] {
        assert_eq!(position(&after, id), position(&wf, id), "{id}");
    }
    assert_eq!(rect(&after, "g2"), rect(&wf, "g2"));
    // Tidying again changes nothing.
    assert_eq!(tidied(&after, "g1"), layout);
}

#[test]
fn tidying_a_frame_keeps_a_nested_frame_inside_and_its_corner_in_place() {
    let mut wf = graph(
        vec![
            host("h", 140.0, 160.0),
            action("a", 450.0, 350.0),
            action("b", 560.0, 480.0),
            action("z", 1300.0, 150.0),
        ],
        vec![
            edge("a", "h", EdgeKind::Target),
            edge("b", "h", EdgeKind::Target),
            edge("a", "b", EdgeKind::After),
        ],
    );
    wf.groups = vec![
        frame("outer", 100.0, 100.0, 800.0, 600.0),
        frame("inner", 400.0, 300.0, 400.0, 300.0),
        frame("other", 1200.0, 100.0, 400.0, 300.0),
    ];
    let before = owners(&wf);
    assert_eq!(before[0].1.as_deref(), Some("outer"));
    assert_eq!(before[1].1.as_deref(), Some("inner"));
    assert_eq!(before[3].1.as_deref(), Some("other"));

    let layout = tidied(&wf, "outer");
    let ids: Vec<&str> = layout.frames.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, ["outer", "inner"]);
    assert_eq!(layout.nodes.len(), 3);
    let after = applied(&wf, &layout);
    let (outer, inner) = (rect(&after, "outer"), rect(&after, "inner"));
    assert_eq!((outer.0, outer.1), (100.0, 100.0));
    assert!(strictly_inside(inner, outer), "{inner:?} {outer:?}");
    assert_eq!(owners(&after), before);
    assert_eq!(foreign(&after), None);
    assert_eq!(overlapping(&layout.nodes), None);
    assert_eq!(position(&after, "z"), position(&wf, "z"));
    assert_eq!(rect(&after, "other"), rect(&wf, "other"));
    assert_eq!(tidied(&after, "outer"), layout);
}

#[test]
fn a_frame_with_no_node_or_an_unknown_frame_is_left_as_it_is() {
    let mut wf = graph(vec![action("x", 900.0, 900.0)], Vec::new());
    wf.groups = vec![
        frame("empty", 0.0, 0.0, 300.0, 200.0),
        frame("empty_inner", 20.0, 40.0, 100.0, 100.0),
    ];
    assert_eq!(tidied(&wf, "empty"), FramedLayout::default());
    assert_eq!(tidied(&wf, "nope"), FramedLayout::default());
    assert_eq!(
        tidy_frame(&Workflow::default(), &catalog(), "g", W, H, PAD, TITLE_H),
        FramedLayout::default()
    );
}

#[test]
fn a_frame_that_would_grow_over_an_outside_node_does_not_keep_its_members() {
    // Two nodes fill the frame's first column on two rows, so it grows down
    // over y, which sat just below it.
    let mut wf = graph(
        vec![
            action("x", 40.0, 60.0),
            action("w", 40.0, 100.0),
            action("y", 40.0, 200.0),
        ],
        Vec::new(),
    );
    wf.groups = vec![frame("g", 0.0, 0.0, 300.0, 200.0)];
    assert_eq!(owners(&wf)[2].1, None);

    let layout = tidied(&wf, "g");
    let after = applied(&wf, &layout);
    assert_eq!(position(&after, "y"), position(&wf, "y"));
    let g = rect(&after, "g");
    assert_eq!(
        g,
        (
            0.0,
            0.0,
            W + 2.0 * PAD,
            TITLE_H + 2.0 * PAD + 2.0 * H + LAYOUT_GAP_Y
        )
    );
    // Applied, the frame would hold the outside node: the check says so.
    assert_eq!(owners(&after)[2].1.as_deref(), Some("g"));
    assert!(!keeps_members(&wf, &layout, W, H));

    // With that node out of the way the same layout is fine.
    wf.nodes[2].y = 900.0;
    let layout = tidied(&wf, "g");
    assert!(keeps_members(&wf, &layout, W, H));
}

#[test]
fn a_frame_that_would_grow_over_another_frames_node_does_not_keep_its_members() {
    // g grows down into h, whose node then lies under both frames.
    let mut wf = graph(
        vec![
            action("x", 40.0, 60.0),
            action("w", 40.0, 100.0),
            action("y", 40.0, 230.0),
        ],
        Vec::new(),
    );
    wf.groups = vec![
        frame("g", 0.0, 0.0, 300.0, 200.0),
        frame("h", 0.0, 210.0, 2000.0, 2000.0),
    ];
    assert_eq!(owners(&wf)[2].1.as_deref(), Some("h"));
    assert!(!keeps_members(&wf, &tidied(&wf, "g"), W, H));
}
