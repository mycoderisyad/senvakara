//! The run engine (ADR-036): asks the [`Scheduler`] what to do, runs each
//! step it releases as a task through a [`NodeRunner`], reports every end
//! back, and tells the user through [`RunEvent`]s. One machine runs one step
//! at a time; up to `max_parallel_hosts` machines work side by side.
//!
//! - A failed attempt is tried again only as [`retry_allowed`] says, after
//!   the wait it gives; a cancel ends that wait at once.
//! - A cancel stops dispatching at once; running steps end through their own
//!   cancel path (the process-group kill of ADR-030), the rest are cancelled.
//! - A skipped step is reported once every step before it in the plan has
//!   ended, so with one machine at a time the events come in the serial
//!   engine's order.

use super::event::{next_step, DryVerdict, RunEvent, RunStatus, StepStatus};
use super::runner::{Failure, NodeRunner, StepRequest, StepResult};
use crate::workflows::catalog;
use senvakara_workflow::{
    retry_allowed, CheckedNode, Decision, FailureKind, Plan, RetryFacts, RunMode, Scheduler,
    SkipReason, StepOutcome,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;
use tokio::task::{Id, JoinSet};
use tokio::time::Instant;

/// Machines a run works on at once unless the request says otherwise.
pub(crate) const DEFAULT_PARALLEL_HOSTS: usize = 3;

pub(crate) struct Options {
    /// Most machines with a running step at once (the scheduler keeps it
    /// between 1 and 8).
    pub max_parallel_hosts: usize,
    /// The name shown for each step, same index as the plan.
    pub titles: Vec<String>,
    /// A dry run (ADR-036): every finished check counts as succeeded for
    /// ordering, so a failed check skips nothing, and only a refused
    /// connection is tried again.
    pub dry_run: bool,
}

/// Resolves once `cancel` turns true. A switch whose sender is gone never
/// turns true.
pub(crate) async fn stopped(mut cancel: watch::Receiver<bool>) {
    loop {
        if *cancel.borrow_and_update() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// What a task hands back.
enum Ended {
    /// An attempt is over.
    Attempt(StepResult),
    /// The wait before the next attempt is over; `true` when a cancel cut
    /// it short.
    Waited(bool),
}

/// What happened to a step so far.
#[derive(Default)]
struct Track {
    attempt: u8,
    /// Start of the current attempt: wall clock for the user, monotonic for
    /// the duration.
    started_at: u64,
    began: Option<Instant>,
    /// The failure a retry is waiting to make good.
    pending: Option<Failure>,
}

/// The fields of a step event beyond step and status.
#[derive(Default)]
struct Report {
    attempt: u8,
    started_at: Option<u64>,
    duration_ms: Option<u64>,
    exit_code: Option<i32>,
    changed: Option<bool>,
    failure_kind: Option<FailureKind>,
    detail: Option<String>,
    verdict: Option<DryVerdict>,
}

struct Engine<'a, R, E> {
    runner: Arc<R>,
    plan: &'a Plan,
    titles: Vec<String>,
    emit: E,
    cancel: watch::Receiver<bool>,
    tasks: JoinSet<(usize, Ended)>,
    task_steps: HashMap<Id, usize>,
    track: Vec<Track>,
    /// Steps whose last event (end or skip) went out.
    ended: Vec<bool>,
    /// The first step whose last event has not gone out.
    cursor: usize,
    /// Skips waiting for the steps before them to end.
    held: BTreeMap<usize, SkipReason>,
    stopping: bool,
    dry_run: bool,
    done: usize,
    failed: usize,
    unchanged: usize,
    /// Dry run: how many checks found each verdict.
    verdicts: BTreeMap<DryVerdict, usize>,
}

/// Runs `plan` in `mode` with `runner`; returns the run's final status and a
/// sentence about it. Events go to `emit`; `cancel` turning true stops the
/// run.
pub(crate) async fn execute<R: NodeRunner + 'static>(
    runner: Arc<R>,
    plan: &Plan,
    mode: &RunMode,
    opts: Options,
    emit: impl FnMut(RunEvent),
    cancel: watch::Receiver<bool>,
) -> (RunStatus, String) {
    let mut scheduler = Scheduler::new(plan, mode, opts.max_parallel_hosts);
    let count = plan.steps.len();
    let mut engine = Engine {
        runner: runner.clone(),
        plan,
        titles: opts.titles,
        emit,
        cancel: cancel.clone(),
        tasks: JoinSet::new(),
        task_steps: HashMap::new(),
        track: (0..count).map(|_| Track::default()).collect(),
        ended: vec![false; count],
        cursor: 0,
        held: BTreeMap::new(),
        stopping: false,
        dry_run: opts.dry_run,
        done: 0,
        failed: 0,
        unchanged: 0,
        verdicts: BTreeMap::new(),
    };
    let stop = stopped(cancel.clone());
    tokio::pin!(stop);
    loop {
        for decision in scheduler.next() {
            match decision {
                Decision::Run(step) => engine.start(step, 1),
                Decision::Skip(step, reason) => {
                    engine.held.insert(step, reason);
                    engine.flush();
                }
            }
        }
        if engine.tasks.is_empty() {
            // Nothing runs, so the scheduler has decided every step.
            break;
        }
        let joined = tokio::select! {
            biased;
            () = &mut stop, if !engine.stopping => {
                engine.stopping = true;
                scheduler.cancel();
                continue;
            }
            joined = engine.tasks.join_next_with_id() => joined,
        };
        let Some(joined) = joined else { break };
        match joined {
            Ok((id, (step, ended))) => {
                engine.task_steps.remove(&id);
                if let Some(outcome) = engine.ended(step, ended) {
                    scheduler.finish(step, engine.for_order(outcome));
                }
            }
            Err(error) => {
                // The task panicked or was aborted: its outcome is unknown.
                let Some(step) = engine.task_steps.remove(&error.id()) else {
                    continue;
                };
                let lost = Failure::new(FailureKind::Lost, "the step ended unexpectedly");
                let outcome = engine.failed_for_good(step, lost);
                scheduler.finish(step, engine.for_order(outcome));
            }
        }
    }
    engine.flush();
    runner.clean_up().await;
    let cancelled = engine.stopping || *cancel.borrow();
    engine.summary(cancelled)
}

impl<R: NodeRunner + 'static, E: FnMut(RunEvent)> Engine<'_, R, E> {
    fn node(&self, step: usize) -> &CheckedNode {
        &self.plan.steps[step]
    }

    /// The outcome the scheduler hears: in a dry run every finished check
    /// counts as succeeded, so the whole plan is checked.
    fn for_order(&self, outcome: StepOutcome) -> StepOutcome {
        match outcome {
            StepOutcome::Failed if self.dry_run => StepOutcome::Succeeded,
            other => other,
        }
    }

    fn step_event(&mut self, step: usize, status: StepStatus, report: Report) {
        let next = report
            .failure_kind
            .filter(|_| status == StepStatus::Failed)
            .and_then(next_step)
            .map(String::from);
        let event = RunEvent::Step {
            ordinal: step,
            node_id: self.node(step).id.clone(),
            name: self.titles.get(step).cloned().unwrap_or_default(),
            status,
            attempt: report.attempt,
            started_at: report.started_at,
            duration_ms: report.duration_ms,
            exit_code: report.exit_code,
            changed: report.changed,
            failure_kind: report.failure_kind,
            detail: report.detail,
            next_step: next,
            verdict: report.verdict,
        };
        (self.emit)(event);
    }

    /// Starts attempt `attempt` of `step`.
    fn start(&mut self, step: usize, attempt: u8) {
        let started_at = now_ms();
        let track = &mut self.track[step];
        track.attempt = attempt;
        track.started_at = started_at;
        track.began = Some(Instant::now());
        self.step_event(
            step,
            StepStatus::Running,
            Report {
                attempt,
                started_at: Some(started_at),
                ..Report::default()
            },
        );
        let runner = self.runner.clone();
        let req = StepRequest {
            ordinal: step,
            node: self.node(step).clone(),
            attempt,
        };
        let handle = self.tasks.spawn(async move {
            let result = runner.run(req).await;
            (step, Ended::Attempt(result))
        });
        self.task_steps.insert(handle.id(), step);
    }

    /// Waits `wait` before the next attempt of `step`, unless the run is
    /// cancelled first.
    fn wait_then_retry(&mut self, step: usize, wait: Duration) {
        let cancel = self.cancel.clone();
        let handle = self.tasks.spawn(async move {
            let cut = tokio::select! {
                () = tokio::time::sleep(wait) => false,
                () = stopped(cancel) => true,
            };
            (step, Ended::Waited(cut))
        });
        self.task_steps.insert(handle.id(), step);
    }

    /// Handles the end of a task; returns the step's outcome once it has one.
    fn ended(&mut self, step: usize, ended: Ended) -> Option<StepOutcome> {
        match ended {
            Ended::Attempt(Ok(outcome)) => {
                let mut report = self.timing(step);
                report.exit_code = outcome.exit_code.and_then(|c| i32::try_from(c).ok());
                report.changed = outcome.changed;
                report.detail = Some(outcome.detail);
                report.verdict = outcome.verdict;
                if let Some(verdict) = outcome.verdict {
                    *self.verdicts.entry(verdict).or_default() += 1;
                }
                self.done += 1;
                if outcome.changed == Some(false) {
                    self.unchanged += 1;
                }
                self.step_event(step, StepStatus::Succeeded, report);
                self.mark_ended(step);
                Some(StepOutcome::Succeeded)
            }
            Ended::Attempt(Err(failure)) if failure.kind == FailureKind::Cancelled => {
                Some(self.cancelled(step, failure))
            }
            Ended::Attempt(Err(failure)) => {
                let attempt = self.track[step].attempt;
                let facts = retry_facts(self.node(step));
                // A dry run tries again only what never reached the host.
                let retry = retry_allowed(failure.kind, attempt, &facts)
                    .filter(|_| !self.stopping)
                    .filter(|_| !self.dry_run || failure.kind == FailureKind::Refused);
                match retry {
                    Some(wait) => {
                        let line = format!(
                            "[{}] attempt {attempt} failed ({}): {}. Trying again in {} s.",
                            self.titles.get(step).map_or("", String::as_str),
                            failure.kind.as_str(),
                            failure.message,
                            wait.as_secs()
                        );
                        let event = RunEvent::Log {
                            ordinal: Some(step),
                            node_id: Some(self.node(step).id.clone()),
                            text: line,
                        };
                        (self.emit)(event);
                        self.track[step].pending = Some(failure);
                        self.wait_then_retry(step, wait);
                        None
                    }
                    None => Some(self.failed_for_good(step, failure)),
                }
            }
            Ended::Waited(cut) if cut || self.stopping => {
                let last = self.track[step].pending.take();
                let detail = last.map_or_else(
                    || "cancelled by user".to_string(),
                    |f| format!("cancelled before trying again ({})", f.message),
                );
                Some(self.cancelled(step, Failure::new(FailureKind::Cancelled, detail)))
            }
            Ended::Waited(_) => {
                self.track[step].pending = None;
                let attempt = self.track[step].attempt.saturating_add(1);
                self.start(step, attempt);
                None
            }
        }
    }

    fn cancelled(&mut self, step: usize, failure: Failure) -> StepOutcome {
        let mut report = self.timing(step);
        report.failure_kind = Some(FailureKind::Cancelled);
        report.exit_code = failure.exit_code;
        report.detail = Some(failure.message);
        self.step_event(step, StepStatus::Cancelled, report);
        self.mark_ended(step);
        StepOutcome::Cancelled
    }

    fn failed_for_good(&mut self, step: usize, failure: Failure) -> StepOutcome {
        let mut report = self.timing(step);
        report.failure_kind = Some(failure.kind);
        report.exit_code = failure.exit_code;
        report.detail = Some(failure.message);
        self.failed += 1;
        self.step_event(step, StepStatus::Failed, report);
        self.mark_ended(step);
        StepOutcome::Failed
    }

    /// Attempt and timing of the current attempt of `step`.
    fn timing(&self, step: usize) -> Report {
        let track = &self.track[step];
        Report {
            attempt: track.attempt,
            started_at: Some(track.started_at),
            duration_ms: track
                .began
                .map(|t| u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX)),
            ..Report::default()
        }
    }

    fn mark_ended(&mut self, step: usize) {
        self.ended[step] = true;
        self.flush();
    }

    /// Reports the held skips whose turn has come.
    fn flush(&mut self) {
        loop {
            while self.ended.get(self.cursor) == Some(&true) {
                self.cursor += 1;
            }
            let Some(reason) = self.held.remove(&self.cursor) else {
                return;
            };
            let step = self.cursor;
            let (status, detail) = skip_words(reason);
            self.step_event(
                step,
                status,
                Report {
                    detail: detail.map(String::from),
                    ..Report::default()
                },
            );
            self.ended[step] = true;
        }
    }

    /// The run's final status and the sentence the serial engine gave.
    fn summary(&self, cancelled: bool) -> (RunStatus, String) {
        let (done, failed, unchanged) = (self.done, self.failed, self.unchanged);
        if self.dry_run && !cancelled {
            let status = if failed > 0 {
                RunStatus::Failed
            } else {
                RunStatus::Succeeded
            };
            return (status, dry_summary(&self.verdicts, failed));
        }
        if cancelled {
            (
                RunStatus::Cancelled,
                "Steps that had not started were not run.".into(),
            )
        } else if failed > 0 {
            (RunStatus::Failed, format!("{failed} failed, {done} done"))
        } else {
            let steps = if done == 1 {
                "1 step done".to_string()
            } else {
                format!("{done} steps done")
            };
            let message = match unchanged {
                0 => steps,
                n => format!("{steps}, {n} already up to date"),
            };
            (RunStatus::Succeeded, message)
        }
    }
}

/// The sentence that ends a dry run: "2 would change, 5 up to date,
/// 1 unsupported", with unknown and failed checks when there are any.
fn dry_summary(verdicts: &BTreeMap<DryVerdict, usize>, failed: usize) -> String {
    let count = |v| verdicts.get(&v).copied().unwrap_or(0);
    let mut parts = vec![
        format!("{} would change", count(DryVerdict::WillChange)),
        format!("{} up to date", count(DryVerdict::UpToDate)),
    ];
    for (n, words) in [
        (count(DryVerdict::Unsupported), "unsupported"),
        (count(DryVerdict::Unknown), "unknown"),
        (failed, "could not be checked"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {words}"));
        }
    }
    parts.join(", ")
}

/// How a skip is shown: a step cancelled before its turn is "cancelled"
/// with no detail, as before; the others are "skipped" with the reason.
fn skip_words(reason: SkipReason) -> (StepStatus, Option<&'static str>) {
    match reason {
        SkipReason::Cancelled => (StepStatus::Cancelled, None),
        SkipReason::UpstreamFailed => (
            StepStatus::Skipped,
            Some("an earlier step it waits for failed"),
        ),
        SkipReason::BranchNotTaken => (
            StepStatus::Skipped,
            Some("its connection runs it only on another outcome of the earlier step"),
        ),
        SkipReason::NotSelected => (StepStatus::Skipped, Some("not part of this run")),
    }
}

/// What decides whether a failed exit of `node` is tried again.
fn retry_facts(node: &CheckedNode) -> RetryFacts {
    match catalog().get(&node.module) {
        Some(module) => RetryFacts::of(node.retry, module),
        // Unknown module: nothing about it is known to be safe.
        None => RetryFacts {
            retry: None,
            has_check: false,
            guarded: true,
            user_scripts: true,
        },
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests;
