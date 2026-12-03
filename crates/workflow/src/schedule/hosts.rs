//! Machines, limits and cancel: how many steps run at once and where.

use super::tests::{always, drive, failing, plan_of, step, two_chains};
use super::*;
use Decision::{Run, Skip};
use SkipReason::Cancelled;

#[test]
fn three_machines_with_a_limit_of_two_never_have_three_busy() {
    let mut steps = Vec::new();
    for round in 0..3 {
        for host in ["h1", "h2", "h3"] {
            steps.push(step(&format!("{host}-{round}"), host));
        }
    }
    let plan = plan_of(steps, &[]);
    let report = drive(&plan, &RunMode::Full, 2, always(StepOutcome::Succeeded));
    assert_eq!(report.ran.len(), 9);
    assert_eq!(report.most_machines, 2);
    // Each machine keeps its own steps in plan order.
    for (_, lane) in plan.lanes() {
        let seen: Vec<usize> = report
            .ran
            .iter()
            .copied()
            .filter(|i| lane.contains(i))
            .collect();
        assert_eq!(seen, lane);
    }
    // Without a limit below the machine count all three go side by side.
    let free = drive(&plan, &RunMode::Full, 3, always(StepOutcome::Succeeded));
    assert_eq!(free.most_machines, 3);
}

#[test]
fn the_host_limit_is_kept_between_one_and_eight() {
    let steps = (0..10)
        .map(|i| step(&format!("s{i}"), &format!("h{i}")))
        .collect();
    let plan = plan_of(steps, &[]);
    let none = drive(&plan, &RunMode::Full, 0, always(StepOutcome::Succeeded));
    assert_eq!(none.most_machines, 1);
    let huge = drive(&plan, &RunMode::Full, 99, always(StepOutcome::Succeeded));
    assert_eq!(huge.most_machines, 8);
}

#[test]
fn a_machine_waits_for_its_earlier_steps_even_when_they_wait_for_another_machine() {
    // a on h1; b on h2 waits for a; c on h1 has no wait, but comes after a.
    let plan = plan_of(
        vec![step("a", "h1"), step("b", "h2"), step("c", "h1")],
        &[(0, 1, When::Success)],
    );
    let mut scheduler = Scheduler::new(&plan, &RunMode::Full, 3);
    assert_eq!(scheduler.next(), [Run(0)]);
    assert!(scheduler.next().is_empty());
    scheduler.finish(0, StepOutcome::Succeeded);
    assert_eq!(scheduler.next(), [Run(1), Run(2)]);
}

#[test]
fn a_skipped_step_frees_its_machine_for_the_next_one() {
    // b is skipped because a failed; c, behind b on the same machine, runs.
    let plan = plan_of(
        vec![step("a", "h1"), step("b", "h2"), step("c", "h2")],
        &[(0, 1, When::Success)],
    );
    let report = drive(&plan, &RunMode::Full, 3, failing(&[0]));
    assert_eq!(report.ran, [0, 2]);
}

#[test]
fn cancel_dispatches_nothing_more_and_skips_the_rest() {
    let plan = plan_of(
        vec![step("a", "h1"), step("b", "h1"), step("c", "h2")],
        &[(0, 1, When::Success)],
    );
    let mut scheduler = Scheduler::new(&plan, &RunMode::Full, 2);
    assert_eq!(scheduler.next(), [Run(0), Run(2)]);
    scheduler.cancel();
    assert_eq!(scheduler.next(), [Skip(1, Cancelled)]);
    assert!(!scheduler.is_done(), "two steps are still running");
    scheduler.finish(0, StepOutcome::Cancelled);
    scheduler.finish(2, StepOutcome::Succeeded);
    assert!(scheduler.next().is_empty());
    assert!(scheduler.is_done());
}

#[test]
fn cancel_before_the_start_skips_everything_and_runs_nothing() {
    let mut scheduler = Scheduler::new(&two_chains(), &RunMode::Full, 3);
    scheduler.cancel();
    let decisions = scheduler.next();
    assert_eq!(decisions.len(), 5);
    assert!(decisions.iter().all(|d| matches!(d, Skip(_, Cancelled))));
    assert!(scheduler.is_done());
}

#[test]
fn finish_ignores_steps_that_are_not_running() {
    let plan = two_chains();
    let mut scheduler = Scheduler::new(&plan, &RunMode::Full, 1);
    scheduler.finish(0, StepOutcome::Failed);
    scheduler.finish(99, StepOutcome::Failed);
    assert_eq!(scheduler.next(), [Run(0)]);
    scheduler.finish(0, StepOutcome::Succeeded);
    scheduler.finish(0, StepOutcome::Failed);
    assert_eq!(scheduler.next(), [Run(1)]);
}
