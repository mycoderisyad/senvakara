//! The engine against a scripted runner, on a paused clock.

use super::*;
use crate::wfrun::Outcome;
use senvakara_workflow::{Binding, Retry, When};
use std::sync::Mutex;

/// What a scripted attempt does.
#[derive(Debug, Clone, Copy)]
enum Act {
    Ok,
    UpToDate,
    Fail(FailureKind),
    /// A dry-run check that found this.
    Verdict(DryVerdict),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Call {
    step: usize,
    attempt: u8,
    /// Time since the run started.
    at: Duration,
}

#[derive(Default)]
struct Seen {
    calls: Vec<Call>,
    busy: HashMap<String, usize>,
    in_flight: usize,
    most_in_flight: usize,
    /// A machine had two steps running at once.
    overlap: bool,
    cleaned: bool,
}

/// A runner that does what it is told per step and attempt (a step with no
/// script succeeds), takes `took` per attempt and ends at once on cancel,
/// as the real one does through the process-group kill.
struct Fake {
    acts: HashMap<usize, Vec<Act>>,
    took: Duration,
    cancel: watch::Receiver<bool>,
    t0: Instant,
    seen: Mutex<Seen>,
}

fn machine(node: &CheckedNode) -> String {
    format!("{:?}", node.target)
}

impl NodeRunner for Fake {
    async fn run(&self, req: StepRequest) -> StepResult {
        let host = machine(&req.node);
        {
            let mut seen = self.seen.lock().unwrap();
            seen.calls.push(Call {
                step: req.ordinal,
                attempt: req.attempt,
                at: self.t0.elapsed(),
            });
            seen.in_flight += 1;
            seen.most_in_flight = seen.most_in_flight.max(seen.in_flight);
            let busy = seen.busy.entry(host.clone()).or_default();
            *busy += 1;
            if *busy > 1 {
                seen.overlap = true;
            }
        }
        let act = self
            .acts
            .get(&req.ordinal)
            .and_then(|acts| acts.get(usize::from(req.attempt) - 1))
            .copied()
            .unwrap_or(Act::Ok);
        let result = tokio::select! {
            () = tokio::time::sleep(self.took) => match act {
                Act::Ok => Ok(outcome(Some(true))),
                Act::UpToDate => Ok(outcome(Some(false))),
                Act::Verdict(verdict) => Ok(Outcome {
                    verdict: Some(verdict),
                    ..outcome(None)
                }),
                Act::Fail(FailureKind::Exit) => Err(Failure::exit(1, "apply.sh failed with exit status 1")),
                Act::Fail(kind) => Err(Failure::new(kind, kind.as_str())),
            },
            () = stopped(self.cancel.clone()) => Err(Failure::new(FailureKind::Cancelled, "cancelled by user")),
        };
        let mut seen = self.seen.lock().unwrap();
        seen.in_flight -= 1;
        if let Some(busy) = seen.busy.get_mut(&host) {
            *busy -= 1;
        }
        result
    }

    async fn clean_up(&self) {
        self.seen.lock().unwrap().cleaned = true;
    }
}

fn outcome(changed: Option<bool>) -> Outcome {
    Outcome {
        detail: if changed == Some(false) {
            "already up to date".into()
        } else {
            "applied".into()
        },
        changed,
        exit_code: Some(0),
        verdict: None,
    }
}

fn node(id: &str, host: &str) -> CheckedNode {
    let mut node = crate::wfrun::tests::checked(id, "automation.wait");
    node.target = Binding::Host {
        host_id: host.into(),
    };
    node
}

/// A plan of `steps`, already in a valid order, with the given connections
/// (earlier step, later step, when).
fn plan_of(steps: Vec<CheckedNode>, edges: &[(usize, usize, When)]) -> Plan {
    let mut waits_for = vec![Vec::new(); steps.len()];
    let mut incoming = vec![Vec::new(); steps.len()];
    for &(from, to, when) in edges {
        waits_for[to].push(from);
        incoming[to].push((from, when));
    }
    Plan {
        steps,
        waits_for,
        incoming,
    }
}

struct Ran {
    events: Vec<RunEvent>,
    status: RunStatus,
    message: String,
    seen: Seen,
    elapsed: Duration,
}

impl Ran {
    /// (step, status) of every step event, in order.
    fn steps(&self) -> Vec<(usize, &'static str)> {
        self.events
            .iter()
            .filter_map(|e| match e {
                RunEvent::Step {
                    ordinal, status, ..
                } => Some((*ordinal, status.as_str())),
                _ => None,
            })
            .collect()
    }

    /// The last step event of `step`.
    fn last(&self, step: usize) -> &RunEvent {
        self.events
            .iter()
            .rev()
            .find(|e| matches!(e, RunEvent::Step { ordinal, .. } if *ordinal == step))
            .expect("the step was reported")
    }

    fn calls_of(&self, step: usize) -> Vec<Call> {
        let calls = self.seen.calls.iter().filter(|c| c.step == step);
        calls.cloned().collect()
    }
}

/// Runs `plan` against the fake; cancels after `cancel_at` when given.
async fn run(
    plan: &Plan,
    limit: usize,
    acts: &[(usize, &[Act])],
    took: Duration,
    cancel_at: Option<Duration>,
) -> Ran {
    run_as(plan, limit, acts, took, cancel_at, false).await
}

/// [`run`], as a dry run when `dry_run`.
async fn run_as(
    plan: &Plan,
    limit: usize,
    acts: &[(usize, &[Act])],
    took: Duration,
    cancel_at: Option<Duration>,
    dry_run: bool,
) -> Ran {
    let mode = if dry_run {
        RunMode::DryRun
    } else {
        RunMode::Full
    };
    run_in(plan, &mode, limit, acts, took, cancel_at, dry_run).await
}

/// [`run_as`] in `mode`.
async fn run_in(
    plan: &Plan,
    mode: &RunMode,
    limit: usize,
    acts: &[(usize, &[Act])],
    took: Duration,
    cancel_at: Option<Duration>,
    dry_run: bool,
) -> Ran {
    let (tx, rx) = watch::channel(false);
    let t0 = Instant::now();
    let fake = Arc::new(Fake {
        acts: acts.iter().map(|(s, a)| (*s, a.to_vec())).collect(),
        took,
        cancel: rx.clone(),
        t0,
        seen: Mutex::new(Seen::default()),
    });
    let mut events = Vec::new();
    let opts = Options {
        max_parallel_hosts: limit,
        titles: plan.steps.iter().map(|s| s.id.clone()).collect(),
        dry_run,
    };
    let (status, message) = {
        let engine = execute(fake.clone(), plan, mode, opts, |e| events.push(e), rx);
        tokio::pin!(engine);
        match cancel_at {
            None => engine.await,
            Some(at) => tokio::select! {
                out = &mut engine => out,
                () = tokio::time::sleep(at) => {
                    tx.send(true).unwrap();
                    engine.await
                }
            },
        }
    };
    let seen = std::mem::take(&mut *fake.seen.lock().unwrap());
    Ran {
        events,
        status,
        message,
        seen,
        elapsed: t0.elapsed(),
    }
}

const SECOND: Duration = Duration::from_secs(1);

#[tokio::test(start_paused = true)]
async fn one_machine_at_a_time_reports_steps_as_the_serial_engine_did() {
    // a, c, e on h1; b, d, f on h2. c waits for a, d for c (across
    // machines), f for b; e waits for nothing. c fails, and the scheduler
    // decides d's skip while e runs: it is still reported after e.
    let plan = plan_of(
        vec![
            node("a", "h1"),
            node("b", "h2"),
            node("c", "h1"),
            node("e", "h1"),
            node("d", "h2"),
            node("f", "h2"),
        ],
        &[
            (0, 2, When::Success),
            (2, 4, When::Success),
            (1, 5, When::Success),
        ],
    );
    let exit: &[Act] = &[Act::Fail(FailureKind::Exit)];
    let ran = run(&plan, 1, &[(2, exit), (3, &[Act::UpToDate])], SECOND, None).await;
    // The serial engine: plan order; a failure skips what waits for it, the
    // unrelated steps go on.
    assert_eq!(
        ran.steps(),
        [
            (0, "running"),
            (0, "succeeded"),
            (1, "running"),
            (1, "succeeded"),
            (2, "running"),
            (2, "failed"),
            (3, "running"),
            (3, "succeeded"),
            (4, "skipped"),
            (5, "running"),
            (5, "succeeded"),
        ]
    );
    assert!(matches!(
        ran.last(4),
        RunEvent::Step { detail: Some(d), attempt: 0, .. } if d == "an earlier step it waits for failed"
    ));
    assert!(matches!(
        ran.last(2),
        RunEvent::Step {
            failure_kind: Some(FailureKind::Exit),
            exit_code: Some(1),
            next_step: Some(_),
            attempt: 1,
            ..
        }
    ));
    assert_eq!(ran.status, RunStatus::Failed);
    assert_eq!(ran.message, "1 failed, 4 done");
    assert!(ran.seen.cleaned);
    assert_eq!(ran.seen.most_in_flight, 1);

    // Without the failure the sentence counts what was already up to date.
    let ran = run(&plan, 1, &[(3, &[Act::UpToDate])], SECOND, None).await;
    assert_eq!(ran.status, RunStatus::Succeeded);
    assert_eq!(ran.message, "6 steps done, 1 already up to date");
}

#[tokio::test(start_paused = true)]
async fn three_machines_with_a_limit_of_two_never_run_more_than_two_and_each_stays_serial() {
    let mut steps = Vec::new();
    for round in 0..3 {
        for host in ["h1", "h2", "h3"] {
            steps.push(node(&format!("{host}-{round}"), host));
        }
    }
    let plan = plan_of(steps, &[]);
    let ran = run(&plan, 2, &[], 5 * SECOND, None).await;
    assert_eq!(ran.seen.calls.len(), 9);
    assert_eq!(ran.seen.most_in_flight, 2);
    assert!(!ran.seen.overlap, "a machine ran two steps at once");
    for host in ["h1", "h2", "h3"] {
        let order: Vec<usize> = ran
            .seen
            .calls
            .iter()
            .filter(|c| machine(&plan.steps[c.step]).contains(host))
            .map(|c| c.step)
            .collect();
        let planned: Vec<usize> = (0..9)
            .filter(|&i| machine(&plan.steps[i]).contains(host))
            .collect();
        assert_eq!(order, planned, "{host}");
    }
    assert_eq!(ran.status, RunStatus::Succeeded);
    assert_eq!(ran.message, "9 steps done");
    // Two at a time: 9 steps of 5 s take 25 s, not 45.
    assert_eq!(ran.elapsed, 25 * SECOND);
}

#[tokio::test(start_paused = true)]
async fn a_cancel_stops_dispatching_and_cancels_what_had_not_started() {
    let plan = plan_of(
        vec![node("a", "h1"), node("b", "h1"), node("c", "h2")],
        &[(0, 1, When::Success)],
    );
    let ran = run(&plan, 1, &[], 10 * SECOND, Some(SECOND)).await;
    assert_eq!(
        ran.seen.calls,
        [Call {
            step: 0,
            attempt: 1,
            at: Duration::ZERO
        }]
    );
    assert_eq!(
        ran.steps(),
        [
            (0, "running"),
            (0, "cancelled"),
            (1, "cancelled"),
            (2, "cancelled"),
        ]
    );
    assert!(matches!(ran.last(1), RunEvent::Step { detail: None, .. }));
    assert_eq!(ran.status, RunStatus::Cancelled);
    assert_eq!(ran.message, "Steps that had not started were not run.");
    // The running step ended through its own cancel, right away.
    assert_eq!(ran.elapsed, SECOND);
    assert!(ran.seen.cleaned);
}

#[tokio::test(start_paused = true)]
async fn a_refusal_is_tried_twice_more_after_two_then_eight_seconds() {
    let plan = plan_of(vec![node("a", "h1")], &[]);
    let refused: &[Act] = &[Act::Fail(FailureKind::Refused); 4];
    let ran = run(&plan, 3, &[(0, refused)], Duration::ZERO, None).await;
    let at: Vec<(u8, Duration)> = ran.calls_of(0).iter().map(|c| (c.attempt, c.at)).collect();
    assert_eq!(at, [(1, Duration::ZERO), (2, 2 * SECOND), (3, 10 * SECOND)]);
    let running: Vec<u8> = ran
        .events
        .iter()
        .filter_map(|e| match e {
            RunEvent::Step {
                status: StepStatus::Running,
                attempt,
                ..
            } => Some(*attempt),
            _ => None,
        })
        .collect();
    assert_eq!(running, [1, 2, 3]);
    assert!(matches!(
        ran.last(0),
        RunEvent::Step {
            status: StepStatus::Failed,
            attempt: 3,
            failure_kind: Some(FailureKind::Refused),
            ..
        }
    ));
    assert!(ran.events.iter().any(
        |e| matches!(e, RunEvent::Log { ordinal: Some(0), text, .. } if text.contains("Trying again in 8 s."))
    ));

    // A refusal that clears up on the second attempt ends well.
    let once: &[Act] = &[Act::Fail(FailureKind::Refused), Act::Ok];
    let ran = run(&plan, 3, &[(0, once)], Duration::ZERO, None).await;
    assert_eq!(ran.status, RunStatus::Succeeded);
    assert!(matches!(ran.last(0), RunEvent::Step { attempt: 2, .. }));
}

#[tokio::test(start_paused = true)]
async fn a_lost_or_timed_out_step_is_never_tried_again() {
    let plan = plan_of(vec![node("a", "h1")], &[]);
    for kind in [
        FailureKind::Lost,
        FailureKind::Timeout,
        FailureKind::SudoAuth,
    ] {
        let acts: &[Act] = &[Act::Fail(kind), Act::Ok];
        let ran = run(&plan, 3, &[(0, acts)], SECOND, None).await;
        assert_eq!(ran.calls_of(0).len(), 1, "{kind:?}");
        assert_eq!(ran.status, RunStatus::Failed);
        assert!(matches!(
            ran.last(0),
            RunEvent::Step { failure_kind: Some(k), next_step: Some(_), .. } if *k == kind
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_exit_is_tried_again_only_when_the_node_asks_and_its_module_is_safe() {
    let redis = catalog().get("database.redis").unwrap();
    let facts = RetryFacts::of(None, redis);
    assert!(facts.has_check && !facts.guarded && !facts.user_scripts);
    let retry = Some(Retry {
        max: 2,
        backoff_secs: 5,
    });
    // x: Redis with retry; y: Wait (no check.sh) with retry; z: Redis
    // without retry.
    let mut x = node("x", "h1");
    x.module = "database.redis".into();
    x.retry = retry;
    let mut y = node("y", "h2");
    y.retry = retry;
    let mut z = node("z", "h3");
    z.module = "database.redis".into();
    let plan = plan_of(vec![x, y, z], &[]);
    let exit_then_ok: &[Act] = &[Act::Fail(FailureKind::Exit), Act::Ok];
    let ran = run(
        &plan,
        3,
        &[(0, exit_then_ok), (1, exit_then_ok), (2, exit_then_ok)],
        Duration::ZERO,
        None,
    )
    .await;
    let x_calls: Vec<Duration> = ran.calls_of(0).iter().map(|c| c.at).collect();
    assert_eq!(x_calls, [Duration::ZERO, 5 * SECOND]);
    assert_eq!(ran.calls_of(1).len(), 1);
    assert_eq!(ran.calls_of(2).len(), 1);
    assert_eq!(ran.steps().last(), Some(&(0, "succeeded")));
    assert_eq!(ran.message, "2 failed, 1 done");
}

#[tokio::test(start_paused = true)]
async fn a_cancel_during_the_wait_for_a_retry_ends_the_step_at_once() {
    let plan = plan_of(vec![node("a", "h1")], &[]);
    let refused: &[Act] = &[Act::Fail(FailureKind::Refused); 3];
    let ran = run(&plan, 3, &[(0, refused)], Duration::ZERO, Some(SECOND)).await;
    assert_eq!(ran.calls_of(0).len(), 1);
    assert_eq!(ran.steps(), [(0, "running"), (0, "cancelled")]);
    assert_eq!(ran.status, RunStatus::Cancelled);
    assert_eq!(ran.elapsed, SECOND);
}

#[tokio::test(start_paused = true)]
async fn a_failure_connection_runs_its_step_only_after_a_failure() {
    let plan = plan_of(
        vec![node("a", "h1"), node("alert", "h1")],
        &[(0, 1, When::Failure)],
    );
    let fine = run(&plan, 1, &[], SECOND, None).await;
    assert_eq!(
        fine.steps(),
        [(0, "running"), (0, "succeeded"), (1, "skipped")]
    );
    assert!(matches!(
        fine.last(1),
        RunEvent::Step { detail: Some(d), .. } if d.contains("another outcome")
    ));
    assert_eq!(fine.message, "1 step done");

    let exit: &[Act] = &[Act::Fail(FailureKind::Exit)];
    let broken = run(&plan, 1, &[(0, exit)], SECOND, None).await;
    assert_eq!(
        broken.steps(),
        [
            (0, "running"),
            (0, "failed"),
            (1, "running"),
            (1, "succeeded")
        ]
    );
    assert_eq!(broken.status, RunStatus::Failed);
    assert_eq!(broken.message, "1 failed, 1 done");
}

#[tokio::test(start_paused = true)]
async fn continue_on_error_lets_a_success_connection_go_on_and_the_run_still_fails() {
    let mut a = node("a", "h1");
    a.continue_on_error = true;
    let plan = plan_of(vec![a, node("b", "h1")], &[(0, 1, When::Success)]);
    let exit: &[Act] = &[Act::Fail(FailureKind::Exit)];
    let ran = run(&plan, 1, &[(0, exit)], SECOND, None).await;
    assert_eq!(
        ran.steps(),
        [
            (0, "running"),
            (0, "failed"),
            (1, "running"),
            (1, "succeeded")
        ]
    );
    assert_eq!(ran.status, RunStatus::Failed);
    assert_eq!(ran.message, "1 failed, 1 done");
}

mod dry;
