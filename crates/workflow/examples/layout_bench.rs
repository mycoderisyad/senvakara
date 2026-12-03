//! Times auto layout on a 100-node graph (WF-IMPL-12: under 50 ms in a
//! release build). Run with
//! `cargo run --release -p senvakara-workflow --example layout_bench`.

use std::time::{Duration, Instant};

use senvakara_workflow::{auto_layout, Catalog, Edge, EdgeKind, Node, Workflow};

fn node(id: String, module: &str, x: f32, y: f32) -> Node {
    Node {
        id,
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

fn edge(from: String, to: String, kind: EdgeKind) -> Edge {
    Edge {
        from,
        to,
        kind,
        when: Default::default(),
    }
}

fn main() {
    let catalog = Catalog::bundled().expect("the bundled catalog loads");
    let mut wf = Workflow::default();
    for h in 0..5 {
        wf.nodes
            .push(node(format!("h{h}"), "host.ssh", 0.0, h as f32 * 120.0));
    }
    for i in 0..95usize {
        let id = format!("a{i}");
        wf.nodes.push(node(
            id.clone(),
            "automation.custom_script",
            ((i * 53) % 400) as f32,
            ((i * 29) % 300) as f32,
        ));
        if i % 7 != 0 {
            wf.edges
                .push(edge(id.clone(), format!("h{}", i % 5), EdgeKind::Target));
        }
        // About three order connections per action, all pointing forward.
        for k in 1..=3 {
            if i >= k * 2 {
                wf.edges.push(edge(
                    format!("a{}", (i * 7 + k) % (i - k)),
                    id.clone(),
                    if k == 2 {
                        EdgeKind::DependsOn
                    } else {
                        EdgeKind::After
                    },
                ));
            }
        }
    }
    let runs = 200;
    let mut worst = Duration::ZERO;
    let mut total = Duration::ZERO;
    let mut placed = 0;
    for _ in 0..runs {
        let start = Instant::now();
        placed = auto_layout(&wf, &catalog, 220.0, 84.0).len();
        let took = start.elapsed();
        worst = worst.max(took);
        total += took;
    }
    println!(
        "{} nodes, {} connections: {placed} placed; mean {:?}, worst {:?} over {runs} runs",
        wf.nodes.len(),
        wf.edges.len(),
        total / runs,
        worst
    );
}
