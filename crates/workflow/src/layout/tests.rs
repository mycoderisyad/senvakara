use super::*;
use crate::graph::{Edge, Node};

const W: f32 = 220.0;
const H: f32 = 84.0;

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
