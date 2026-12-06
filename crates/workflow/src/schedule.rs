//! The decisions of a run (ADR-036): which step starts now, which is skipped
//! and why. Pure and synchronous; the async engine asks [`Scheduler::next`],
//! starts what it says, and reports back with [`Scheduler::finish`].
//!
//! Rules:
//! - A machine runs one step at a time, in plan order: a step waits until
//!   every earlier step of its machine is decided.
//! - At most `max_parallel_hosts` machines have a running step.
//! - A step is decided once everything it waits for is decided. It runs when
//!   every incoming connection is met, and is skipped otherwise.
//! - With one host at a time and no failure connections, steps run in plan
//!   order, as the serial engine did.

use crate::graph::When;
use crate::plan::Plan;
use std::collections::BTreeSet;

/// Most machines a run works on at once.
const MAX_HOSTS: usize = 8;

/// Which steps of the plan a run covers. Steps are named by node id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunMode {
    /// Every step.
    Full,
    /// Every step; the engine decides what running a step means (ADR-036:
    /// only the checks).
    DryRun,
    /// This step alone.
    Only(String),
    /// This step and everything that waits for it.
    FromHere(String),
    /// These steps alone, in plan order (the nodes of one frame).
    Steps(BTreeSet<String>),
    /// The steps of an earlier run that failed, plus what waits for them.
    /// `failed` and `done` are the node ids that failed and succeeded then.
    RetryFailed {
        failed: BTreeSet<String>,
        done: BTreeSet<String>,
    },
}

/// How a step the engine started ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
    Succeeded,
    Failed,
    Cancelled,
}

/// What the engine should do about a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Start step `.0` now.
    Run(usize),
    /// Step `.0` does not run, for the given reason.
    Skip(usize, SkipReason),
}

/// Why a step does not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// A step it needs to succeed failed or was itself skipped for that.
    UpstreamFailed,
    /// A connection waits for an outcome that did not happen: a failure
    /// handler whose step succeeded, or a branch that was skipped.
    BranchNotTaken,
    /// The run mode leaves it out.
    NotSelected,
    /// The run was cancelled before it started.
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Pending,
    Running,
    Ran(StepOutcome),
    Skipped(SkipReason),
}

impl Fate {
    fn decided(self) -> bool {
        !matches!(self, Self::Pending | Self::Running)
    }
}

/// What the connections into a step say.
enum Verdict {
    Run,
    Skip(SkipReason),
}

/// Decides, step by step, what a run does. Build one per run.
#[derive(Debug, Clone)]
pub struct Scheduler {
    incoming: Vec<Vec<(usize, When)>>,
    keep_going: Vec<bool>,
    lane_of: Vec<usize>,
    lanes: Vec<Vec<usize>>,
    /// Per lane, the position in the lane of its first undecided step.
    head: Vec<usize>,
    fate: Vec<Fate>,
    /// Steps left out by the mode whose skip the engine has not heard yet.
    unannounced: Vec<bool>,
    limit: usize,
    running: usize,
    cancelled: bool,
}

impl Scheduler {
    /// A scheduler for `plan` in `mode`, with at most `max_parallel_hosts`
    /// machines busy at once (clamped to 1 to 8).
    pub fn new(plan: &Plan, mode: &RunMode, max_parallel_hosts: usize) -> Self {
        let count = plan.steps.len();
        let selected = select(plan, mode);
        let lanes: Vec<Vec<usize>> = plan.lanes().into_iter().map(|(_, steps)| steps).collect();
        let mut lane_of = vec![0; count];
        for (lane, steps) in lanes.iter().enumerate() {
            for &step in steps {
                lane_of[step] = lane;
            }
        }
        let mut incoming = plan.incoming.clone();
        incoming.resize(count, Vec::new());
        let mut scheduler = Self {
            incoming,
            keep_going: plan.steps.iter().map(|s| s.continue_on_error).collect(),
            lane_of,
            head: vec![0; lanes.len()],
            lanes,
            fate: selected
                .iter()
                .map(|&on| {
                    if on {
                        Fate::Pending
                    } else {
                        Fate::Skipped(SkipReason::NotSelected)
                    }
                })
                .collect(),
            unannounced: selected.iter().map(|&on| !on).collect(),
            limit: max_parallel_hosts.clamp(1, MAX_HOSTS),
            running: 0,
            cancelled: false,
        };
        for lane in 0..scheduler.lanes.len() {
            scheduler.advance(lane);
        }
        scheduler
    }

    /// Everything that can be decided now, in plan order. Call it at the
    /// start and after every [`finish`](Self::finish) or
    /// [`cancel`](Self::cancel). A step it returns as `Run` counts as
    /// running until `finish`.
    // Not an iterator: one call returns a batch, and the next batch depends on
    // what `finish` reported in between.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Vec<Decision> {
        let mut out = Vec::new();
        for step in 0..self.fate.len() {
            if std::mem::take(&mut self.unannounced[step]) {
                out.push(Decision::Skip(step, SkipReason::NotSelected));
                continue;
            }
            if self.fate[step] != Fate::Pending {
                continue;
            }
            if self.cancelled {
                self.decide(step, Fate::Skipped(SkipReason::Cancelled));
                out.push(Decision::Skip(step, SkipReason::Cancelled));
                continue;
            }
            match self.verdict(step) {
                None => {}
                Some(Verdict::Skip(reason)) => {
                    self.decide(step, Fate::Skipped(reason));
                    out.push(Decision::Skip(step, reason));
                }
                Some(Verdict::Run) if self.may_start(step) => {
                    self.fate[step] = Fate::Running;
                    self.running += 1;
                    out.push(Decision::Run(step));
                }
                Some(Verdict::Run) => {}
            }
        }
        out
    }

    /// Reports how a step that was told to run ended. Anything else (a step
    /// that is not running, an index outside the plan) is ignored.
    pub fn finish(&mut self, step: usize, outcome: StepOutcome) {
        if self.fate.get(step) == Some(&Fate::Running) {
            self.running -= 1;
            self.decide(step, Fate::Ran(outcome));
        }
    }

    /// Stops the run: nothing new starts, and the next [`next`](Self::next)
    /// skips every undecided step as cancelled. Steps already running are
    /// the engine's to stop; they end through `finish`.
    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    /// Whether every step is decided and every decision was handed out.
    pub fn is_done(&self) -> bool {
        self.fate.iter().all(|f| f.decided()) && !self.unannounced.iter().any(|&u| u)
    }

    fn decide(&mut self, step: usize, fate: Fate) {
        self.fate[step] = fate;
        self.advance(self.lane_of[step]);
    }

    /// Moves a lane's head past the steps that are decided.
    fn advance(&mut self, lane: usize) {
        let steps = &self.lanes[lane];
        while steps
            .get(self.head[lane])
            .is_some_and(|&s| self.fate[s].decided())
        {
            self.head[lane] += 1;
        }
    }

    /// Whether the machine is free for `step` and the host limit allows it.
    fn may_start(&self, step: usize) -> bool {
        let lane = self.lane_of[step];
        self.lanes[lane].get(self.head[lane]) == Some(&step) && self.running < self.limit
    }

    /// What the connections into `step` say, or `None` while something it
    /// waits for is not decided.
    fn verdict(&self, step: usize) -> Option<Verdict> {
        let mut reason = None;
        for &(from, when) in &self.incoming[step] {
            let fate = self.fate[from];
            if !fate.decided() {
                return None;
            }
            reason = match (reason, self.unmet(from, when, fate)) {
                (Some(SkipReason::UpstreamFailed), _) | (_, Some(SkipReason::UpstreamFailed)) => {
                    Some(SkipReason::UpstreamFailed)
                }
                (kept, found) => found.or(kept),
            };
        }
        Some(reason.map_or(Verdict::Run, Verdict::Skip))
    }

    /// Why the connection from `from` (which ended as `fate`) is not met,
    /// or `None` when it is.
    fn unmet(&self, from: usize, when: When, fate: Fate) -> Option<SkipReason> {
        use Fate::{Ran, Skipped};
        use SkipReason::{BranchNotTaken, NotSelected, UpstreamFailed};
        match (when, fate) {
            (_, Skipped(NotSelected)) | (When::Always, _) => None,
            (When::Success, Ran(StepOutcome::Succeeded))
            | (When::Failure, Ran(StepOutcome::Failed)) => None,
            (When::Success, Ran(StepOutcome::Failed)) if self.keep_going[from] => None,
            (When::Success, Skipped(BranchNotTaken)) | (When::Failure, _) => Some(BranchNotTaken),
            (When::Success, _) => Some(UpstreamFailed),
        }
    }
}

/// For each step of `plan` (same index), whether a run in `mode` covers it:
/// what preflight checks before such a run.
pub fn covers(plan: &Plan, mode: &RunMode) -> Vec<bool> {
    select(plan, mode)
}

/// For each step, whether the mode covers it.
fn select(plan: &Plan, mode: &RunMode) -> Vec<bool> {
    let mut on = vec![false; plan.steps.len()];
    let index = |id: &str| plan.steps.iter().position(|s| s.id == id);
    match mode {
        RunMode::Full | RunMode::DryRun => on.fill(true),
        RunMode::Only(id) => {
            if let Some(i) = index(id) {
                on[i] = true;
            }
        }
        RunMode::FromHere(id) => {
            if let Some(i) = index(id) {
                on[i] = true;
                for j in plan.downstream(i) {
                    on[j] = true;
                }
            }
        }
        RunMode::Steps(ids) => {
            for i in ids.iter().filter_map(|id| index(id)) {
                on[i] = true;
            }
        }
        RunMode::RetryFailed { failed, done } => {
            for i in failed.iter().filter_map(|id| index(id)) {
                on[i] = true;
                for j in plan.downstream(i) {
                    on[j] = true;
                }
            }
            for i in done.iter().filter_map(|id| index(id)) {
                on[i] = false;
            }
        }
    }
    on
}

#[cfg(test)]
mod golden;
#[cfg(test)]
mod hosts;
#[cfg(test)]
mod tests;
