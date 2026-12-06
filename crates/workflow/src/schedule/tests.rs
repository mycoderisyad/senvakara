use super::*;
use crate::graph::Binding;
use crate::validate::CheckedNode;
use std::collections::{BTreeMap, VecDeque};

use Decision::{Run, Skip};
use SkipReason::{BranchNotTaken, NotSelected, UpstreamFailed};

pub(super) fn step(id: &str, host: &str) -> CheckedNode {
    CheckedNode {
        id: id.into(),
        module: "automation.wait".into(),
        target: Binding::Host {
            host_id: host.into(),
        },
        params: BTreeMap::new(),
        needs_root: false,
        source: None,
        timeout_secs: None,
        retry: None,
        continue_on_error: false,
        inputs: BTreeMap::new(),
    }
}

pub(super) fn keep_going(mut s: CheckedNode) -> CheckedNode {
    s.continue_on_error = true;
    s
}

/// A plan of `steps`, already in a valid order, with the given connections
/// (earlier step, later step, when).
pub(super) fn plan_of(steps: Vec<CheckedNode>, edges: &[(usize, usize, When)]) -> Plan {
    let mut waits_for = vec![Vec::new(); steps.len()];
    let mut incoming = vec![Vec::new(); steps.len()];
    for &(from, to, when) in edges {
        assert!(from < to, "steps must be in plan order");
        if !waits_for[to].contains(&from) {
            waits_for[to].push(from);
        }
        incoming[to].push((from, when));
    }
    Plan {
        steps,
        waits_for,
        incoming,
    }
}

/// Five steps on one host: a -> b -> c, and d -> e on the side.
pub(super) fn two_chains() -> Plan {
    let steps = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|id| step(id, "h"))
        .collect();
    plan_of(
        steps,
        &[
            (0, 1, When::Success),
            (1, 2, When::Success),
            (3, 4, When::Success),
        ],
    )
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Seen {
    Ran,
    Skipped(SkipReason),
}

/// What happened in a simulated run.
pub(super) struct Report {
    pub(super) ran: Vec<usize>,
    pub(super) seen: BTreeMap<usize, Seen>,
    pub(super) most_machines: usize,
}

impl Report {
    pub(super) fn of(&self, step: usize) -> &Seen {
        &self.seen[&step]
    }
}

/// Runs the scheduler to the end. Started steps finish oldest first.
/// Checks on the way that no machine has two steps running and that no more
/// than `limit` machines are busy.
pub(super) fn drive(
    plan: &Plan,
    mode: &RunMode,
    limit: usize,
    outcome: impl Fn(usize) -> StepOutcome,
) -> Report {
    let mut scheduler = Scheduler::new(plan, mode, limit);
    let mut flight: VecDeque<usize> = VecDeque::new();
    let mut report = Report {
        ran: Vec::new(),
        seen: BTreeMap::new(),
        most_machines: 0,
    };
    loop {
        for decision in scheduler.next() {
            match decision {
                Run(i) => {
                    flight.push_back(i);
                    report.ran.push(i);
                    assert!(report.seen.insert(i, Seen::Ran).is_none(), "step {i} twice");
                }
                Skip(i, reason) => {
                    assert!(report.seen.insert(i, Seen::Skipped(reason)).is_none());
                }
            }
        }
        let mut machines: Vec<&Binding> = flight.iter().map(|&i| &plan.steps[i].target).collect();
        let busy = machines.len();
        machines.sort();
        machines.dedup();
        assert_eq!(machines.len(), busy, "a machine runs two steps at once");
        assert!(
            busy <= limit.clamp(1, 8),
            "{busy} machines busy, limit {limit}"
        );
        report.most_machines = report.most_machines.max(busy);
        match flight.pop_front() {
            Some(i) => scheduler.finish(i, outcome(i)),
            None => break,
        }
    }
    assert!(scheduler.is_done());
    assert_eq!(report.seen.len(), plan.steps.len(), "every step is decided");
    report
}

pub(super) fn always(outcome: StepOutcome) -> impl Fn(usize) -> StepOutcome {
    move |_| outcome
}

pub(super) fn failing(steps: &'static [usize]) -> impl Fn(usize) -> StepOutcome {
    move |i| {
        if steps.contains(&i) {
            StepOutcome::Failed
        } else {
            StepOutcome::Succeeded
        }
    }
}

#[test]
fn a_connection_lets_a_step_run_by_what_happened_before() {
    // z -> a is a success connection; z decides what happens to a. Then
    // a -> b carries the condition under test.
    let how_a_ends: [(&str, &'static [usize], Seen); 3] = [
        ("succeeded", &[], Seen::Ran),
        ("failed", &[1], Seen::Ran),
        ("skipped", &[0], Seen::Skipped(UpstreamFailed)),
    ];
    // Expected fate of b, per condition, for a succeeded, failed, skipped.
    let expected = [
        (
            When::Success,
            [
                Seen::Ran,
                Seen::Skipped(UpstreamFailed),
                Seen::Skipped(UpstreamFailed),
            ],
        ),
        (
            When::Failure,
            [
                Seen::Skipped(BranchNotTaken),
                Seen::Ran,
                Seen::Skipped(BranchNotTaken),
            ],
        ),
        (When::Always, [Seen::Ran, Seen::Ran, Seen::Ran]),
    ];
    for (when, outcomes) in expected {
        for ((label, fails, a_seen), want) in how_a_ends.iter().zip(outcomes) {
            let plan = plan_of(
                vec![step("z", "h"), step("a", "h"), step("b", "h")],
                &[(0, 1, When::Success), (1, 2, when)],
            );
            let fails: &'static [usize] = fails;
            let report = drive(&plan, &RunMode::Full, 3, failing(fails));
            assert_eq!(report.of(1), a_seen, "{when:?} a {label}");
            assert_eq!(*report.of(2), want, "{when:?} after a {label}");
        }
    }
}

#[test]
fn a_skipped_branch_stays_skipped_down_a_success_chain() {
    // a -> b only if a failed; b -> c on success; b -> d always.
    let plan = plan_of(
        vec![
            step("a", "h"),
            step("b", "h"),
            step("c", "h"),
            step("d", "h"),
        ],
        &[
            (0, 1, When::Failure),
            (1, 2, When::Success),
            (1, 3, When::Always),
        ],
    );
    let ok = drive(&plan, &RunMode::Full, 1, always(StepOutcome::Succeeded));
    assert_eq!(*ok.of(1), Seen::Skipped(BranchNotTaken));
    assert_eq!(*ok.of(2), Seen::Skipped(BranchNotTaken));
    assert_eq!(*ok.of(3), Seen::Ran);

    let bad = drive(&plan, &RunMode::Full, 1, failing(&[0]));
    assert_eq!(bad.ran, [0, 1, 2, 3]);
}

#[test]
fn a_step_with_several_connections_needs_all_of_them() {
    // a -> c on success, b -> c on failure.
    let plan = plan_of(
        vec![step("a", "h1"), step("b", "h2"), step("c", "h3")],
        &[(0, 2, When::Success), (1, 2, When::Failure)],
    );
    let both_ok = drive(&plan, &RunMode::Full, 3, always(StepOutcome::Succeeded));
    assert_eq!(*both_ok.of(2), Seen::Skipped(BranchNotTaken));
    let only_b = drive(&plan, &RunMode::Full, 3, failing(&[1]));
    assert_eq!(*only_b.of(2), Seen::Ran);
    let both_bad = drive(&plan, &RunMode::Full, 3, failing(&[0, 1]));
    assert_eq!(*both_bad.of(2), Seen::Skipped(UpstreamFailed));
    // One unmet connection is a failure upstream, the other a branch not
    // taken: the failure is what the user needs to hear about.
    let only_a = drive(&plan, &RunMode::Full, 3, failing(&[0]));
    assert_eq!(*only_a.of(2), Seen::Skipped(UpstreamFailed));
}

#[test]
fn continue_on_error_counts_as_met_for_success_connections() {
    let build = |keep: bool| {
        let a = if keep {
            keep_going(step("a", "h"))
        } else {
            step("a", "h")
        };
        plan_of(
            vec![a, step("b", "h"), step("c", "h"), step("d", "h")],
            &[
                (0, 1, When::Success),
                (0, 2, When::Failure),
                (0, 3, When::Always),
            ],
        )
    };
    let kept = drive(&build(true), &RunMode::Full, 1, failing(&[0]));
    assert_eq!(kept.ran, [0, 1, 2, 3]);

    let strict = drive(&build(false), &RunMode::Full, 1, failing(&[0]));
    assert_eq!(strict.ran, [0, 2, 3]);
    assert_eq!(*strict.of(1), Seen::Skipped(UpstreamFailed));

    // Succeeding is unchanged by the setting.
    let fine = drive(
        &build(true),
        &RunMode::Full,
        1,
        always(StepOutcome::Succeeded),
    );
    assert_eq!(fine.ran, [0, 1, 3]);
    assert_eq!(*fine.of(2), Seen::Skipped(BranchNotTaken));
}

#[test]
fn full_and_dry_run_cover_every_step() {
    for mode in [RunMode::Full, RunMode::DryRun] {
        let report = drive(&two_chains(), &mode, 1, always(StepOutcome::Succeeded));
        assert_eq!(report.ran, [0, 1, 2, 3, 4]);
    }
}

#[test]
fn only_runs_the_one_step_and_counts_the_rest_as_met() {
    let report = drive(
        &two_chains(),
        &RunMode::Only("b".into()),
        1,
        always(StepOutcome::Succeeded),
    );
    assert_eq!(report.ran, [1]);
    for left_out in [0, 2, 3, 4] {
        assert_eq!(*report.of(left_out), Seen::Skipped(NotSelected));
    }
    // b waits for a on success, yet a is not part of the run, so b is free.
    // A failure connection from a left-out step is met as well.
    let plan = plan_of(
        vec![step("a", "h"), step("b", "h")],
        &[(0, 1, When::Failure)],
    );
    let report = drive(
        &plan,
        &RunMode::Only("b".into()),
        1,
        always(StepOutcome::Failed),
    );
    assert_eq!(report.ran, [1]);
}

#[test]
fn from_here_runs_the_step_and_what_waits_for_it() {
    let report = drive(
        &two_chains(),
        &RunMode::FromHere("b".into()),
        1,
        always(StepOutcome::Succeeded),
    );
    assert_eq!(report.ran, [1, 2]);
    for left_out in [0, 3, 4] {
        assert_eq!(*report.of(left_out), Seen::Skipped(NotSelected));
    }
    // A failure inside the selection still skips what follows.
    let report = drive(
        &two_chains(),
        &RunMode::FromHere("b".into()),
        1,
        failing(&[1]),
    );
    assert_eq!(report.ran, [1]);
    assert_eq!(*report.of(2), Seen::Skipped(UpstreamFailed));
}

#[test]
fn retry_failed_runs_the_failed_steps_and_what_waited_for_them() {
    let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    let mode = RunMode::RetryFailed {
        failed: ids(&["b"]),
        done: ids(&["a", "d", "e"]),
    };
    let report = drive(&two_chains(), &mode, 1, always(StepOutcome::Succeeded));
    assert_eq!(report.ran, [1, 2]);
    assert_eq!(*report.of(0), Seen::Skipped(NotSelected));

    let mode = RunMode::RetryFailed {
        failed: ids(&["d"]),
        done: ids(&["a", "b", "c"]),
    };
    let report = drive(&two_chains(), &mode, 1, always(StepOutcome::Succeeded));
    assert_eq!(report.ran, [3, 4]);

    // A step that ran after the failure through an `always` connection is
    // done and stays out, though it waits for the failed one.
    let plan = plan_of(
        vec![step("a", "h"), step("b", "h"), step("c", "h")],
        &[(0, 1, When::Always), (1, 2, When::Success)],
    );
    let mode = RunMode::RetryFailed {
        failed: ids(&["a"]),
        done: ids(&["b"]),
    };
    let report = drive(&plan, &mode, 1, always(StepOutcome::Succeeded));
    assert_eq!(report.ran, [0, 2]);
}

#[test]
fn steps_runs_the_chosen_steps_in_plan_order_and_counts_the_rest_as_met() {
    let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    // The set is not in plan order and names a node the plan does not hold.
    let mode = RunMode::Steps(ids(&["e", "b", "ghost"]));
    let report = drive(&two_chains(), &mode, 1, always(StepOutcome::Succeeded));
    assert_eq!(report.ran, [1, 4]);
    for left_out in [0, 2, 3] {
        assert_eq!(*report.of(left_out), Seen::Skipped(NotSelected));
    }
    // A chosen step that waits for a chosen step that failed does not run.
    let mode = RunMode::Steps(ids(&["a", "b"]));
    let report = drive(&two_chains(), &mode, 1, failing(&[0]));
    assert_eq!(report.ran, [0]);
    assert_eq!(*report.of(1), Seen::Skipped(UpstreamFailed));
}

#[test]
fn a_mode_that_names_no_step_runs_nothing() {
    for mode in [
        RunMode::Only("ghost".into()),
        RunMode::FromHere("ghost".into()),
    ] {
        let report = drive(&two_chains(), &mode, 3, always(StepOutcome::Succeeded));
        assert!(report.ran.is_empty());
        assert!(report
            .seen
            .values()
            .all(|s| *s == Seen::Skipped(NotSelected)));
    }
}

#[test]
fn left_out_steps_are_announced_once_in_plan_order() {
    let plan = two_chains();
    let mut scheduler = Scheduler::new(&plan, &RunMode::Only("b".into()), 1);
    assert!(!scheduler.is_done());
    assert_eq!(
        scheduler.next(),
        [
            Skip(0, NotSelected),
            Run(1),
            Skip(2, NotSelected),
            Skip(3, NotSelected),
            Skip(4, NotSelected),
        ]
    );
    assert!(scheduler.next().is_empty());
    scheduler.finish(1, StepOutcome::Succeeded);
    assert!(scheduler.next().is_empty());
    assert!(scheduler.is_done());
}
