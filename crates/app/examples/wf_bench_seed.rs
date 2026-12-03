//! Prepares a data folder for the Workflows canvas benchmark (WF-IMPL-13, WF-PROD-37) without any
//! test host: saves "Bench 50" (one SSH machine that is not bound to a host, and 49 custom
//! scripts, 123 connections) and "Bench 100" (the same shape with 99 scripts, 251 connections),
//! both arranged as Auto layout arranges them, and one frame around 10 cards of "Bench 50".
//!
//! The graph is shaped like the earlier "UI 50 nodes" of `wf_seed`: every script runs on the
//! machine, and order links run along chains of seven scripts, fan out from the first script to
//! the head of every other chain, and cross from each chain to the next ones. Auto layout puts
//! the machine in the first column, the first script alone in the second and seven scripts in
//! each column after that. The view starts where a new workflow's does (40 px from the
//! top-left corner, zoom 100 %). Nothing connects to a host, so the scripts are never run.
//!
//! Run: cargo run -p senvakara-app --example wf_bench_seed -- <data folder>
//! then start the app with `SENVAKARA_DATA_DIR=<data folder>`. Delete the folder afterwards;
//! nothing is stored outside it.

use anyhow::{bail, Context, Result};
use senvakara_app::workflow::{
    auto_layout, Edge, EdgeKind, Group, Node, Permissions, Viewport, Workflow,
};
use senvakara_app::{App, AppPaths};

/// Card size in world units: the canvas's `NODE_W` and `NODE_H`
/// (`apps/senvakara/src/workflows/geometry.rs`).
const CARD_W: f32 = 220.0;
const CARD_H: f32 = 84.0;
/// Room around the framed cards and the frame's title bar: the canvas's `PAD` and `TITLE_H`
/// (`apps/senvakara/src/workflows/groups.rs`), so the frame looks like one made with Ctrl+G.
const FRAME_PAD: f32 = 24.0;
const FRAME_TITLE_H: f32 = 28.0;
/// Scripts per chain of "after" links.
const CHAIN: usize = 7;
/// Cards in the frame of "Bench 50".
const FRAMED: usize = 10;

fn edge(from: &str, to: &str, kind: EdgeKind) -> Edge {
    Edge {
        from: from.into(),
        to: to.into(),
        kind,
        when: Default::default(),
    }
}

/// One unbound SSH machine and `scripts` custom scripts, `s1` to `sN`, before Auto layout. The
/// links, with `c` a chain and `s(c, k)` its k-th script (1-based):
/// - every script runs on the machine;
/// - "after" along each chain: `s(c, k)` before `s(c, k + 1)`;
/// - "after" from `s1` to the head of every other chain;
/// - "uses the service of" from `s(c, k)` to `s(c + 1, k + 1)` for k = 1, 3 and 5;
/// - "after" from `s(c, 2)` to `s(c + 2, 4)`;
/// - "uses the service of" from `s1` to the last three scripts.
///
/// Every order link runs from a lower chain, or an earlier place in the same chain, to a later
/// one, so there is no loop, and none of them makes a chain longer than eight columns. With 49
/// scripts that is 49 + 74 = 123 connections; with 99, 99 + 152 = 251.
fn graph(scripts: usize) -> Workflow {
    let id = |i: usize| format!("s{i}");
    let at = |chain: usize, k: usize| chain * CHAIN + k;
    let chains = scripts.div_ceil(CHAIN);
    let mut wf = Workflow {
        permissions: Permissions {
            shell: true,
            ..Permissions::default()
        },
        viewport: Viewport {
            x: 40.0,
            y: 40.0,
            zoom: 1.0,
        },
        ..Workflow::default()
    };
    wf.nodes.push(Node {
        id: "host".into(),
        module: "host.ssh".into(),
        title: "Bench machine".into(),
        ..Default::default()
    });
    for i in 1..=scripts {
        let mut node = Node {
            id: id(i),
            module: "automation.custom_script".into(),
            title: format!("Step {i}"),
            // Piled up in the corner; Auto layout spreads them.
            y: i as f32,
            ..Default::default()
        };
        node.scripts.insert("apply.sh".into(), "true\n".into());
        wf.nodes.push(node);
        wf.edges.push(edge(&id(i), "host", EdgeKind::Target));
    }
    let mut link = |from: usize, to: usize, kind: EdgeKind| {
        if from <= scripts && to <= scripts {
            wf.edges.push(edge(&id(from), &id(to), kind));
        }
    };
    for i in (1..scripts).filter(|i| i % CHAIN != 0) {
        link(i, i + 1, EdgeKind::After);
    }
    for chain in 1..chains {
        link(1, at(chain, 1), EdgeKind::After);
    }
    for chain in 0..chains.saturating_sub(1) {
        for k in [1, 3, 5] {
            link(at(chain, k), at(chain + 1, k + 1), EdgeKind::DependsOn);
        }
    }
    for chain in 0..chains.saturating_sub(2) {
        link(at(chain, 2), at(chain + 2, 4), EdgeKind::After);
    }
    for last in scripts.saturating_sub(2)..=scripts {
        link(1, last, EdgeKind::DependsOn);
    }
    wf
}

/// Moves every node where Auto layout puts it.
fn arrange(wf: &mut Workflow) {
    for placed in auto_layout(wf, senvakara_app::catalog(), CARD_W, CARD_H) {
        if let Some(node) = wf.nodes.iter_mut().find(|n| n.id == placed.id) {
            (node.x, node.y) = (placed.x, placed.y);
        }
    }
}

/// The frame Ctrl+G would draw around `ids`: their bounding box with room on every side and the
/// title bar on top, as (x, y, w, h).
fn around(wf: &Workflow, ids: &[&str]) -> (f32, f32, f32, f32) {
    let (mut left, mut top, mut right, mut bottom) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for node in wf.nodes.iter().filter(|n| ids.contains(&n.id.as_str())) {
        left = left.min(node.x);
        top = top.min(node.y);
        right = right.max(node.x + CARD_W);
        bottom = bottom.max(node.y + CARD_H);
    }
    (
        left - FRAME_PAD,
        top - FRAME_PAD - FRAME_TITLE_H,
        right - left + 2.0 * FRAME_PAD,
        bottom - top + 2.0 * FRAME_PAD + FRAME_TITLE_H,
    )
}

/// Frames `count` scripts near the top-left corner: the first block of whole columns, cut at a
/// row, whose frame holds the centre of no other card (a frame holds the cards whose centre it
/// covers). The frame is added to `wf`; its members are returned.
fn frame_block(wf: &mut Workflow, count: usize) -> Result<Vec<String>> {
    let mut columns: Vec<f32> = wf.nodes.iter().map(|n| n.x).collect();
    columns.sort_by(f32::total_cmp);
    columns.dedup();
    let mut rows: Vec<f32> = wf.nodes.iter().map(|n| n.y).collect();
    rows.sort_by(f32::total_cmp);
    rows.dedup();
    for (i, &first) in columns.iter().enumerate() {
        for &last in &columns[i..] {
            for &bottom in &rows {
                let ids: Vec<&str> = wf
                    .nodes
                    .iter()
                    .filter(|n| n.module != "host.ssh")
                    .filter(|n| (first..=last).contains(&n.x) && n.y <= bottom)
                    .map(|n| n.id.as_str())
                    .collect();
                if ids.len() != count {
                    continue;
                }
                let (x, y, w, h) = around(wf, &ids);
                let holds = |n: &Node| {
                    let (cx, cy) = (n.x + CARD_W / 2.0, n.y + CARD_H / 2.0);
                    cx >= x && cx < x + w && cy >= y && cy < y + h
                };
                let held = wf.nodes.iter().filter(|n| holds(n)).count();
                if held != count {
                    continue;
                }
                let members = ids.iter().map(|id| id.to_string()).collect();
                wf.groups.push(Group {
                    id: "g1".into(),
                    title: "Bench frame".into(),
                    color: 0,
                    x: x.round(),
                    y: y.round(),
                    w: w.round(),
                    h: h.round(),
                });
                return Ok(members);
            }
        }
    }
    bail!("no block of {count} cards can be framed alone")
}

fn main() -> Result<()> {
    let dir = std::env::args()
        .nth(1)
        .context("usage: wf_bench_seed <data folder>")?;
    let paths = AppPaths::in_dir(&dir);
    let _instance = senvakara_app::single_instance(&paths)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let app = App::start(paths, runtime.handle().clone())?;

    let mut fifty = graph(49);
    arrange(&mut fifty);
    let framed = frame_block(&mut fifty, FRAMED)?;
    let mut hundred = graph(99);
    arrange(&mut hundred);

    for (name, wf) in [("Bench 50", &fifty), ("Bench 100", &hundred)] {
        let saved = app.workflow_save(None, name.into(), wf)?;
        println!(
            "workflow {name} {}: {} nodes, {} connections",
            saved.id,
            wf.nodes.len(),
            wf.edges.len()
        );
    }
    println!("frame of Bench 50 holds {}", framed.join(" "));
    for node in &fifty.nodes {
        let links = fifty
            .edges
            .iter()
            .filter(|e| e.from == node.id || e.to == node.id)
            .count();
        println!(
            "Bench 50 {} at ({}, {}), {links} connections",
            node.id, node.x, node.y
        );
    }
    Ok(())
}
