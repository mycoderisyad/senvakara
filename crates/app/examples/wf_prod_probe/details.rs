//! Checks 1 and 2: node states with their details (one exec per host), and
//! the root-only details read on demand with the sudo password.

use std::time::Instant;

use anyhow::{Context, Result};
use senvakara_app::workflow::detail_offered;
use senvakara_app::{catalog, DetailKind, NodeDetail, NodeDetailRequest, NodeState, NodeStateView};

use crate::graphs::{grant_all, graph, node};
use crate::lab::Lab;
use crate::phase5::Pair;

/// Bundled service modules of check 1, with the node id prefix they get.
const SERVICES: [(&str, &str); 4] = [
    ("nginx", "networking.nginx"),
    ("pg", "database.postgresql"),
    ("docker", "runtime.docker"),
    ("f2b", "security.fail2ban"),
];

/// 256 MB and 64 GB in KiB, the range a host's memory total must fall in.
const MEM_KB: std::ops::RangeInclusive<u64> = (256 * 1024)..=(64 * 1024 * 1024);

fn rows_of(details: &[NodeDetail], kind: DetailKind) -> usize {
    details
        .iter()
        .filter(|d| d.kind == kind)
        .map(|d| d.rows.len())
        .sum()
}

fn first_row(details: &[NodeDetail], kind: DetailKind) -> String {
    let row = details
        .iter()
        .find(|d| d.kind == kind)
        .and_then(|d| d.rows.first());
    match row {
        Some(row) => {
            let words: Vec<String> = row.iter().map(|(k, v)| format!("{k}={v}")).collect();
            words.join(" ")
        }
        None => "(no row)".into(),
    }
}

/// The user-level kinds `module` declares in its manifest.
fn declared(module: &str) -> Result<Vec<DetailKind>> {
    let found = catalog()
        .get(module)
        .with_context(|| format!("{module} is not in the catalog"))?;
    let mut kinds: Vec<DetailKind> = detail_offered(found)
        .into_iter()
        .filter(|k| !k.root_only())
        .collect();
    kinds.dedup();
    Ok(kinds)
}

fn check_host(
    lab: &mut Lab,
    name: &str,
    index: usize,
    states: &[NodeStateView],
    secs: f64,
) -> Result<()> {
    println!("  -- {name} host: {} node(s) in {secs:.1}s", states.len());
    for (prefix, module) in SERVICES {
        let id = format!("{prefix}{index}");
        let Some(view) = states.iter().find(|s| s.node_id == id) else {
            lab.checks
                .check(false, format!("{name}: {module} is in the states"));
            continue;
        };
        lab.checks.check(
            view.state == NodeState::Running,
            format!("{name}: {module} is {:?} ({})", view.state, view.detail),
        );
        if prefix == "nginx" || prefix == "pg" {
            lab.checks.check(
                view.summary.as_deref().is_some_and(|s| !s.is_empty()),
                format!("{name}: {module} summary {:?}", view.summary),
            );
        }
        for kind in declared(module)? {
            let rows = rows_of(&view.details, kind);
            println!(
                "    {module} {}: {}",
                kind.as_str(),
                first_row(&view.details, kind)
            );
            lab.checks.check(
                rows >= 1,
                format!("{name}: {module} has {rows} row(s) of {}", kind.as_str()),
            );
        }
        let root = view.details.iter().any(|d| d.kind.root_only());
        lab.checks.check(
            !root,
            format!("{name}: {module} carries no root-only detail"),
        );
    }
    let anchor = states.iter().find(|s| s.node_id == format!("h{index}"));
    let res = anchor.map_or(0, |a| rows_of(&a.details, DetailKind::Res));
    let mem = anchor
        .and_then(|a| a.details.iter().find(|d| d.kind == DetailKind::Res))
        .and_then(|d| d.rows.iter().find_map(|r| r.get("mem_total_kb")))
        .and_then(|v| v.parse::<u64>().ok());
    lab.checks.check(
        res >= 1 && mem.is_some_and(|m| MEM_KB.contains(&m)),
        format!("{name}: the host anchor reports {res} res row(s), memory total {mem:?} kB"),
    );
    Ok(())
}

/// Check 1: `workflow_node_states(.., live = true)` per host; nothing runs.
pub(crate) fn node_states(lab: &mut Lab, pair: Pair) -> Result<()> {
    let mut actions = Vec::new();
    for index in 0..2 {
        for (prefix, module) in SERVICES {
            actions.push((index, node(&format!("{prefix}{index}"), module)));
        }
    }
    let mut wf = graph(&pair.ids(lab), actions, Vec::new());
    grant_all(&mut wf);
    let id = lab.save("probe phase5 states", &wf)?;
    for (name, index, host) in [("Ubuntu", 0, pair.ubuntu), ("Fedora", 1, pair.fedora)] {
        let started = Instant::now();
        let states = lab.backend.block_on(lab.app.workflow_node_states(
            id.clone(),
            lab.hosts[host].clone(),
            true,
        ))?;
        let secs = started.elapsed().as_secs_f64();
        check_host(lab, name, index, &states, secs)?;
    }
    Ok(())
}

/// Check 2: `fw` and `journal` through `workflow_node_detail_root`, then the
/// same call again from the sudo cache.
pub(crate) fn root_details(lab: &mut Lab, pair: Pair) -> Result<()> {
    let mut actions = Vec::new();
    for index in 0..2 {
        actions.push((index, node(&format!("nginx{index}"), "networking.nginx")));
        actions.push((index, node(&format!("fw{index}"), "networking.firewall")));
    }
    let mut wf = graph(&pair.ids(lab), actions, Vec::new());
    grant_all(&mut wf);
    let id = lab.save("probe phase5 root details", &wf)?;
    for (name, index, host) in [("Ubuntu", 0, pair.ubuntu), ("Fedora", 1, pair.fedora)] {
        let sudo = lab.sudo_secret(host);
        for (node_id, kind) in [
            (format!("nginx{index}"), DetailKind::Journal),
            (format!("fw{index}"), DetailKind::Fw),
        ] {
            let ask = |lab: &Lab, sudo| {
                lab.backend
                    .block_on(lab.app.workflow_node_detail_root(NodeDetailRequest {
                        workflow_id: id.clone(),
                        node_id: node_id.clone(),
                        kinds: vec![kind],
                        sudo,
                    }))
            };
            let what = format!("{name}: {} of {node_id}", kind.as_str());
            let first = ask(lab, Some(sudo.clone()))?;
            let rows = rows_of(&first.details, kind);
            for row in first
                .details
                .iter()
                .filter(|d| d.kind == kind)
                .flat_map(|d| d.rows.iter().take(2))
            {
                println!("    {row:?}");
            }
            lab.checks.check(
                rows >= 1,
                format!("{what}: {rows} row(s) with the password"),
            );
            let cached = lab.app.workflow_sudo_cached().contains(&lab.hosts[host]);
            lab.checks.check(
                cached,
                format!("{what}: the host is in workflow_sudo_cached"),
            );
            let again = ask(lab, None);
            lab.checks.check(
                again.as_ref().is_ok_and(|v| rows_of(&v.details, kind) >= 1),
                format!("{what}: the same call without a password uses the cache"),
            );
        }
    }
    Ok(())
}
