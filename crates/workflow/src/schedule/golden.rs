//! The serial order the earlier engine used, and a plan built from a drawn graph.

use super::tests::{always, drive, failing, plan_of, step, Seen};
use super::*;
use crate::graph::{Binding, Edge, EdgeKind, Node, Permissions, Workflow};
use crate::{plan, Catalog};
use SkipReason::{BranchNotTaken, UpstreamFailed};

/// What the serial engine did: plan order, and a failure skips everything
/// that waits for the failed step (`wfrun.rs`, `execute`).
fn serial_engine(plan: &Plan, fails: &[usize]) -> Vec<usize> {
    let mut skip = BTreeSet::new();
    let mut ran = Vec::new();
    for i in 0..plan.steps.len() {
        if skip.contains(&i) {
            continue;
        }
        ran.push(i);
        if fails.contains(&i) {
            skip.extend(plan.downstream(i));
        }
    }
    ran
}

/// Eight steps over three machines with dependencies across them.
fn tangle() -> Plan {
    let hosts = ["h1", "h2", "h1", "h3", "h2", "h1", "h3", "h2"];
    let steps = hosts
        .iter()
        .enumerate()
        .map(|(i, host)| step(&format!("s{i}"), host))
        .collect();
    plan_of(
        steps,
        &[
            (0, 2, When::Success),
            (0, 3, When::Success),
            (1, 4, When::Success),
            (2, 5, When::Success),
            (3, 6, When::Success),
            (4, 7, When::Success),
            (5, 7, When::Success),
        ],
    )
}

#[test]
fn one_host_at_a_time_runs_in_the_order_of_the_serial_engine() {
    let plan = tangle();
    let everything = drive(&plan, &RunMode::Full, 1, always(StepOutcome::Succeeded));
    assert_eq!(everything.ran, [0, 1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(everything.ran, serial_engine(&plan, &[]));

    // A failure mid-run, at every position, and a pair of failures.
    for fails in [
        &[0][..],
        &[1],
        &[2],
        &[3],
        &[4],
        &[5],
        &[6],
        &[7],
        &[2, 3],
        &[1, 5],
    ] {
        let want = serial_engine(&plan, fails);
        let mut owned: Vec<usize> = fails.to_vec();
        owned.sort_unstable();
        let report = drive(&plan, &RunMode::Full, 1, move |i| {
            if owned.contains(&i) {
                StepOutcome::Failed
            } else {
                StepOutcome::Succeeded
            }
        });
        assert_eq!(report.ran, want, "failing {fails:?}");
    }
}

fn script(id: &str, apply: &str) -> Node {
    let mut node = Node {
        id: id.into(),
        module: "automation.custom_script".into(),
        ..Node::default()
    };
    node.scripts.insert("apply.sh".into(), apply.into());
    node
}

fn on_host(id: &str, host_id: &str) -> Node {
    Node {
        id: id.into(),
        module: "host.ssh".into(),
        binding: Some(Binding::Host {
            host_id: host_id.into(),
        }),
        ..Node::default()
    }
}

fn wire(from: &str, to: &str, kind: EdgeKind, when: When) -> Edge {
    Edge {
        from: from.into(),
        to: to.into(),
        kind,
        when,
    }
}

#[test]
fn a_planned_workflow_gives_todays_order_and_carries_its_conditions() {
    let wf = Workflow {
        nodes: vec![
            on_host("h1", "host-1"),
            on_host("h2", "host-2"),
            script("db", "install db"),
            script("app", "install app"),
            script("proxy", "install proxy"),
            script("alert", "tell someone"),
            script("other", "on host 2"),
        ],
        edges: vec![
            wire("db", "h1", EdgeKind::Target, When::Success),
            wire("app", "h1", EdgeKind::Target, When::Success),
            wire("proxy", "h1", EdgeKind::Target, When::Success),
            wire("alert", "h2", EdgeKind::Target, When::Success),
            wire("other", "h2", EdgeKind::Target, When::Success),
            wire("db", "app", EdgeKind::DependsOn, When::Success),
            wire("app", "proxy", EdgeKind::After, When::Success),
            wire("app", "alert", EdgeKind::After, When::Failure),
        ],
        permissions: Permissions {
            shell: true,
            ..Permissions::default()
        },
        ..Workflow::default()
    };
    let planned = plan(&wf, &Catalog::bundled().unwrap()).unwrap();
    let ids: Vec<&str> = planned.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["db", "app", "proxy", "alert", "other"]);
    assert_eq!(
        planned.incoming,
        [
            vec![],
            vec![(0, When::Success)],
            vec![(1, When::Success)],
            vec![(1, When::Failure)],
            vec![]
        ]
    );

    // Everything fine: the failure handler is not taken, the rest runs in
    // plan order.
    let fine = drive(&planned, &RunMode::Full, 1, always(StepOutcome::Succeeded));
    assert_eq!(fine.ran, [0, 1, 2, 4]);
    assert_eq!(*fine.of(3), Seen::Skipped(BranchNotTaken));
    // app fails: proxy is skipped, the handler runs.
    let broken = drive(&planned, &RunMode::Full, 1, failing(&[1]));
    assert_eq!(broken.ran, [0, 1, 3, 4]);
    assert_eq!(*broken.of(2), Seen::Skipped(UpstreamFailed));
}
