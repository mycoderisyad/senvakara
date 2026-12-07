//! The live state of the latest run of a workflow (WF-PROD-22), kept in memory per workflow
//! while the app runs: each step's status, attempt, start, duration, exit code, failure kind,
//! dry-run verdict, detail and next step, plus the run's mode and where it stands. Pure: it is
//! fed the engine's events and says what the cards and the run bar show. It outlives its run
//! tab, and is replaced when a new run of the workflow starts.

mod bar;
mod frames;

pub use bar::bar;
pub use frames::{frame_status, FrameStatus, Member};

use std::collections::HashSet;

use senvakara_app::workflow::FailureKind;
use senvakara_app::{DryVerdict, RunEvent, RunStatus, StepStatus, Workflow};

use super::scope::Mode;
use crate::run::{card_word, Skip, StepFacts};

/// Where the run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Asked of the backend, not named yet.
    Starting,
    Running,
    /// Cancel was pressed; the engine has not confirmed the end yet.
    Cancelling,
    Ended(Ended),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Succeeded,
    Failed,
    Cancelled,
    /// The backend did not start it.
    Refused,
}

/// One step of the run as the engine last reported it.
#[derive(Debug, Clone, PartialEq)]
pub struct StepLive {
    pub node_id: String,
    /// The run covers it; a step the mode leaves out is not counted or shown.
    pub covered: bool,
    /// Its node was deleted from the graph: the card is gone.
    pub gone: bool,
    pub status: StepStatus,
    pub attempt: u8,
    pub started_at: Option<u64>,
    pub duration_ms: Option<u64>,
    pub exit_code: Option<i32>,
    pub changed: Option<bool>,
    pub failure: Option<FailureKind>,
    pub verdict: Option<DryVerdict>,
    pub detail: Option<String>,
    pub next_step: Option<String>,
    /// It wrote log lines in this run.
    pub logged: bool,
}

impl StepLive {
    fn new(node_id: String, covered: bool) -> Self {
        Self {
            node_id,
            covered,
            gone: false,
            status: StepStatus::Pending,
            attempt: 0,
            started_at: None,
            duration_ms: None,
            exit_code: None,
            changed: None,
            failure: None,
            verdict: None,
            detail: None,
            next_step: None,
            logged: false,
        }
    }

    fn ended(&self) -> bool {
        !matches!(self.status, StepStatus::Pending | StepStatus::Running)
    }
}

/// Totals of the covered steps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub ended: usize,
    pub total: usize,
    pub failed: usize,
    pub will_change: usize,
    pub up_to_date: usize,
    pub unsupported: usize,
    pub unknown: usize,
}

/// What a workflow's graph does when it runs, without where its cards sit or what they are
/// called: a dry run's verdicts go out of date when this changes.
pub fn run_shape(graph: &Workflow) -> String {
    let mut graph = graph.clone();
    graph.viewport = Default::default();
    graph.groups.clear();
    for node in &mut graph.nodes {
        node.x = 0.0;
        node.y = 0.0;
        node.title.clear();
    }
    serde_json::to_string(&graph).unwrap_or_default()
}

/// A card's status line: (tone, words).
pub type Line = (String, String);

/// Where a card's status line can come from, the most important first (WF-PROD-22, ADR-038).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sources {
    /// The latest run of the workflow (or node action) while it goes, and its result until the
    /// node's state is read again ([`run_word_holds`]).
    pub live: Option<Line>,
    /// What the last dry run found for the node, until the next run.
    pub dry: Option<Line>,
    /// "Review script" or "Needs setup".
    pub review: Option<Line>,
    /// The node's state on its host (`node_state.rs`), or a repository's CI word.
    pub state: Option<Line>,
    /// How its step ended in the last recorded run.
    pub last_run: Option<Line>,
}

/// The one status line a card shows: the first of [`Sources`] that says something, else the
/// card's own state.
pub fn status_line(sources: Sources, own: Line) -> Line {
    sources
        .live
        .or(sources.dry)
        .or(sources.review)
        .or(sources.state)
        .or(sources.last_run)
        .unwrap_or(own)
}

/// Whether the latest run's word still leads a card: while the run goes, for a dry run's
/// verdicts, and for a finished run or action until the node's state is read after its end
/// (`ended_ms` and `state_ms` in milliseconds since the Unix epoch).
pub fn run_word_holds(
    active: bool,
    dry: bool,
    ended_ms: Option<u64>,
    state_ms: Option<u64>,
) -> bool {
    if active || dry {
        return true;
    }
    match (ended_ms, state_ms) {
        (Some(ended), Some(state)) => state < ended,
        _ => true,
    }
}

/// The latest run of one workflow.
#[derive(Debug, Clone, PartialEq)]
pub struct RunLive {
    pub mode: Mode,
    /// The run tab that follows it (it may have been closed since).
    pub tab: i32,
    pub run_id: Option<String>,
    pub phase: Phase,
    /// The closing sentence, or why the run did not start.
    pub message: String,
    /// The run bar was closed; the cards keep the result.
    pub hidden: bool,
    steps: Vec<StepLive>,
    /// [`run_shape`] of the graph the run started from.
    shape: String,
    started_ms: u64,
    ended_ms: Option<u64>,
}

impl RunLive {
    /// A run that was just asked for. `steps` are the plan's node ids in order, each with
    /// whether the run covers it.
    pub fn new(
        mode: Mode,
        tab: i32,
        steps: Vec<(String, bool)>,
        shape: String,
        now_ms: u64,
    ) -> Self {
        Self {
            mode,
            tab,
            run_id: None,
            phase: Phase::Starting,
            message: String::new(),
            hidden: false,
            steps: steps
                .into_iter()
                .map(|(node, covered)| StepLive::new(node, covered))
                .collect(),
            shape,
            started_ms: now_ms,
            ended_ms: None,
        }
    }

    /// The run is going: started, or asked for and not over.
    pub fn active(&self) -> bool {
        !matches!(self.phase, Phase::Ended(_))
    }

    /// The backend named the run.
    pub fn started(&mut self, run_id: &str) {
        self.run_id = Some(run_id.to_string());
        if self.phase == Phase::Starting {
            self.phase = Phase::Running;
        }
    }

    /// Cancel was pressed. False when the run is already over.
    pub fn cancelling(&mut self) -> bool {
        if !self.active() {
            return false;
        }
        self.phase = Phase::Cancelling;
        true
    }

    /// The backend refused to start the run.
    pub fn refused(&mut self, message: &str, now_ms: u64) {
        self.phase = Phase::Ended(Ended::Refused);
        self.message = message.to_string();
        self.ended_ms = Some(now_ms);
    }

    /// Step `ordinal` wrote log lines.
    pub fn logged(&mut self, ordinal: usize) {
        if let Some(step) = self.steps.get_mut(ordinal) {
            step.logged = true;
        }
    }

    /// Applies one event; returns the node whose words may have changed.
    pub fn apply(&mut self, event: &RunEvent, now_ms: u64) -> Option<String> {
        match event {
            RunEvent::Step {
                ordinal,
                node_id,
                status,
                attempt,
                started_at,
                duration_ms,
                exit_code,
                changed,
                failure_kind,
                detail,
                next_step,
                verdict,
                ..
            } => {
                if self.phase == Phase::Starting {
                    self.phase = Phase::Running;
                }
                // The plan the run made may hold a step this one did not know.
                while self.steps.len() <= *ordinal {
                    self.steps.push(StepLive::new(String::new(), true));
                }
                let step = &mut self.steps[*ordinal];
                if step.node_id.is_empty() {
                    step.node_id = node_id.clone();
                }
                step.status = *status;
                step.attempt = *attempt;
                step.started_at = *started_at;
                step.duration_ms = *duration_ms;
                step.exit_code = *exit_code;
                step.changed = *changed;
                step.failure = *failure_kind;
                step.verdict = *verdict;
                step.detail = detail.clone();
                step.next_step = next_step.clone();
                if *status == StepStatus::Skipped
                    && Skip::of(detail.as_deref()) == Skip::NotSelected
                {
                    step.covered = false;
                }
                Some(step.node_id.clone())
            }
            RunEvent::Log { ordinal, .. } => {
                if let Some(ordinal) = ordinal {
                    self.logged(*ordinal);
                }
                None
            }
            RunEvent::Done { status, message } => {
                self.phase = Phase::Ended(match status {
                    RunStatus::Succeeded => Ended::Succeeded,
                    RunStatus::Failed => Ended::Failed,
                    RunStatus::Cancelled => Ended::Cancelled,
                });
                self.message = message.clone();
                self.ended_ms = Some(now_ms);
                // A covered step the engine never reported did not run.
                for step in self.steps.iter_mut().filter(|s| s.covered) {
                    if matches!(step.status, StepStatus::Pending | StepStatus::Running) {
                        step.status = if *status == RunStatus::Cancelled {
                            StepStatus::Cancelled
                        } else {
                            StepStatus::Skipped
                        };
                    }
                }
                None
            }
        }
    }

    /// The step of `node_id`, with its ordinal.
    pub fn step_of(&self, node_id: &str) -> Option<(usize, &StepLive)> {
        self.steps
            .iter()
            .enumerate()
            .find(|(_, s)| s.node_id == node_id && !s.gone)
    }

    /// Steps of nodes no longer in the graph are dropped from the cards.
    pub fn forget_missing(&mut self, ids: &HashSet<&str>) {
        for step in &mut self.steps {
            if !ids.contains(step.node_id.as_str()) {
                step.gone = true;
            }
        }
    }

    /// A dry run whose graph changed since: its verdicts are out of date.
    pub fn outdated(&self, shape: &str) -> bool {
        self.mode.dry() && self.shape != shape
    }

    /// The line a card shows for `node_id` (tone, words), or `None` when this run says nothing
    /// about it: a step it does not cover, a node that is no step.
    pub fn word(&self, node_id: &str, outdated: bool) -> Option<(&'static str, String)> {
        let (_, step) = self.step_of(node_id)?;
        // A run that never started says nothing about its steps.
        if !step.covered || self.phase == Phase::Ended(Ended::Refused) {
            return None;
        }
        let dry = self.mode.dry();
        if dry && outdated && step.ended() {
            return Some(("idle", "Outdated check".into()));
        }
        let facts = StepFacts {
            status: step.status.as_str(),
            attempt: u32::from(step.attempt),
            started_at: step.started_at,
            duration_ms: step.duration_ms,
            exit_code: step.exit_code.map(i64::from),
            changed: step.changed,
            failure: step.failure,
            verdict: step.verdict,
            detail: step.detail.as_deref(),
            dry,
        };
        Some(card_word(&facts))
    }

    /// How `node_id`'s step stands for the frame that holds it, or `None` when this run says
    /// nothing about it (the cases [`word`](Self::word) leaves out).
    pub fn member(&self, node_id: &str, outdated: bool) -> Option<Member> {
        let (_, step) = self.step_of(node_id)?;
        if !step.covered || self.phase == Phase::Ended(Ended::Refused) {
            return None;
        }
        Some(Member::of(
            step.status,
            step.verdict,
            self.mode.dry() && outdated,
        ))
    }

    pub fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for step in self.steps.iter().filter(|s| s.covered) {
            counts.total += 1;
            if step.ended() {
                counts.ended += 1;
            }
            if step.status == StepStatus::Failed {
                counts.failed += 1;
            }
            if step.status == StepStatus::Succeeded {
                match step.verdict {
                    Some(DryVerdict::WillChange) => counts.will_change += 1,
                    Some(DryVerdict::UpToDate) => counts.up_to_date += 1,
                    Some(DryVerdict::Unsupported) => counts.unsupported += 1,
                    Some(DryVerdict::Unknown) => counts.unknown += 1,
                    None => {}
                }
            }
        }
        counts
    }

    /// When the run ended, in milliseconds since the Unix epoch.
    pub fn ended_at(&self) -> Option<u64> {
        self.ended_ms
    }

    /// The node of step `ordinal`.
    pub fn step_node(&self, ordinal: usize) -> Option<String> {
        self.steps.get(ordinal).map(|s| s.node_id.clone())
    }

    /// The nodes whose step failed because sudo did not accept the password.
    pub fn sudo_failed(&self) -> Vec<String> {
        self.steps
            .iter()
            .filter(|s| s.status == StepStatus::Failed && s.failure == Some(FailureKind::SudoAuth))
            .map(|s| s.node_id.clone())
            .collect()
    }

    /// How long the whole run took, once it is over.
    pub fn duration_ms(&self) -> Option<u64> {
        self.ended_ms.map(|end| end.saturating_sub(self.started_ms))
    }
}

/// Now, in milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests;
