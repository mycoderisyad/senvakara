//! A run tab: one workflow run, followed step by step with its log, or a past run read back
//! from the history. A live run lives in the backend; this pane collects its events on any
//! thread and applies them on the UI thread, so it keeps going while another tab is on screen.
//! The step events of a workflow run are also handed on to the Workflows section for its cards
//! and run bar (WF-PROD-22).

mod feed;
mod log;
mod outputs;
mod past;
mod status;
mod view;
mod words;

pub use outputs::shown_value;
pub use past::past_title;
pub use status::{card_word, duration_text, Skip, StepFacts};
pub use words::{friendly_raw, run_state, when_text};

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use senvakara_app::{
    FlowEvent, NodeActionRequest, RunEvent, RunRequest, Sink, WorkflowRemoveRequest,
};
use slint::{Model, SharedString, VecModel};

use crate::RunStep;

use feed::{Shared, Signal};
use log::{log_lines, LogBook};
use status::tab_words;

/// What to start.
pub enum Job {
    /// A saved workflow in any run mode, with the sudo password and phone serials the user
    /// confirmed; reports typed events (ADR-036).
    Execute(RunRequest),
    /// One node's remove script, after the user confirmed it.
    WorkflowRemove(WorkflowRemoveRequest),
    // node actions
    /// One node action (ADR-038): a one-step run with typed events.
    NodeAction(NodeActionRequest),
}

/// What the tab shows above its steps.
pub struct Header {
    pub title: String,
    /// "Fedora, Ubuntu box"
    pub target: String,
    pub hue: i32,
}

/// What a workflow run told its tab since the Workflows section last heard: the step events and
/// the end for its cards and run bar, and which steps wrote log lines.
#[derive(Debug, Default)]
pub struct LiveBatch {
    pub tab: i32,
    pub workflow_id: String,
    /// The backend named the run in this batch.
    pub run_id: Option<String>,
    /// `Step` and `Done` events, in order; log lines stay in the tab.
    pub events: Vec<RunEvent>,
    /// Steps that wrote log lines.
    pub logged: BTreeSet<usize>,
    /// The backend refused to start the run, and why.
    pub refused: Option<String>,
}

impl LiveBatch {
    fn is_empty(&self) -> bool {
        self.run_id.is_none()
            && self.events.is_empty()
            && self.logged.is_empty()
            && self.refused.is_none()
    }
}

/// The word shown next to a step's shape.
pub fn state_word(state: &str) -> &'static str {
    match state {
        "pending" => "Waiting",
        "running" => "Running",
        "succeeded" => "Done",
        "failed" => "Failed",
        "cancelled" => "Cancelled",
        "skipped" => "Skipped",
        _ => "Unknown",
    }
}

/// A step row as the run tab draws it.
pub fn step_row(number: usize, label: &str, facts: &StepFacts, next: Option<&str>) -> RunStep {
    let (word, extra) = tab_words(facts);
    // A skip's reason is already in `extra`.
    let detail = match facts.status {
        "skipped" | "running" | "pending" => String::new(),
        _ => facts.detail.map(friendly_raw).unwrap_or_default(),
    };
    RunStep {
        number: number.to_string().into(),
        label: label.into(),
        state: facts.status.into(),
        state_text: word.into(),
        detail: detail.into(),
        extra: extra.into(),
        next: next.unwrap_or_default().into(),
        outputs: slint::ModelRc::default(),
    }
}

pub struct RunPane {
    pub id: i32,
    pub title: String,
    pub target: String,
    pub hue: i32,
    backend: Arc<senvakara_app::App>,
    shared: Arc<Shared>,
    steps: Rc<VecModel<RunStep>>,
    /// The node of each step, by ordinal.
    nodes: Vec<String>,
    log: LogBook,
    /// The backend's id of the run, once it has started.
    run_id: RefCell<Option<String>>,
    /// (status, message) when the run is over.
    done: RefCell<Option<(String, String)>>,
    cancelling: Cell<bool>,
    /// The workflow of a typed run, whose section hears its step events.
    workflow_id: Option<String>,
    /// A dry run: steps say what they found instead of Done.
    dry: bool,
    /// The run can offer Retry failed (not a node action or a remove).
    retry: bool,
    live: RefCell<Option<LiveBatch>>,
    /// The run ended and the Workflows section has not been told yet.
    ended: Cell<bool>,
    /// A run read back from the history: nothing runs, its log is read on demand.
    past: Option<past::Past>,
}

impl RunPane {
    /// Open the pane and start the run. `steps` names the planned steps in order, with their
    /// node ids. `notify` must only queue a refresh on the UI thread.
    pub fn start(
        id: i32,
        backend: Arc<senvakara_app::App>,
        header: Header,
        steps: Vec<(String, String)>,
        job: Job,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared::new(notify));
        let (workflow_id, dry) = match &job {
            Job::Execute(request) => (
                Some(request.workflow_id.clone()),
                request.mode == senvakara_app::RunMode::DryRun,
            ),
            Job::WorkflowRemove(_) => (None, false),
            Job::NodeAction(request) => (Some(request.workflow_id.clone()), false),
        };
        // Retry failed would run a node action's node again as an apply.
        let retry = matches!(job, Job::Execute(_));
        let rows: Vec<RunStep> = steps
            .iter()
            .enumerate()
            .map(|(index, (label, _))| {
                let facts = StepFacts {
                    status: "pending",
                    ..StepFacts::default()
                };
                step_row(index + 1, label, &facts, None)
            })
            .collect();
        backend.rt.spawn({
            let (backend, shared) = (backend.clone(), shared.clone());
            async move {
                let started = match job {
                    Job::Execute(request) => {
                        let feed = shared.clone();
                        let sink: Sink<RunEvent> = Arc::new(move |event| {
                            feed.push(Signal::Typed(event));
                            true
                        });
                        backend.workflow_execute(request, sink).await
                    }
                    Job::WorkflowRemove(request) => {
                        let feed = shared.clone();
                        let sink: Sink<FlowEvent> = Arc::new(move |event| {
                            feed.push(Signal::Flow(event));
                            true
                        });
                        backend.workflow_remove(request, sink).await
                    }
                    Job::NodeAction(request) => {
                        let feed = shared.clone();
                        let sink: Sink<RunEvent> = Arc::new(move |event| {
                            feed.push(Signal::Typed(event));
                            true
                        });
                        backend.workflow_node_action(request, sink).await
                    }
                };
                shared.push(match started {
                    Ok(run_id) => {
                        // The tab may have been closed before the run had an id.
                        let early = shared.cancel.lock().unwrap().started(&run_id);
                        if let Some(run_id) = early {
                            backend.flow_cancel(&run_id);
                        }
                        Signal::Started(run_id)
                    }
                    Err(error) => Signal::Refused(crate::inventory::friendly(&error)),
                });
            }
        });
        let live = workflow_id.as_ref().map(|workflow_id| LiveBatch {
            tab: id,
            workflow_id: workflow_id.clone(),
            ..LiveBatch::default()
        });
        Self {
            id,
            title: header.title,
            target: header.target,
            hue: header.hue,
            backend,
            shared,
            steps: Rc::new(VecModel::from(rows)),
            nodes: steps.into_iter().map(|(_, node)| node).collect(),
            log: LogBook::default(),
            run_id: RefCell::new(None),
            done: RefCell::new(None),
            cancelling: Cell::new(false),
            workflow_id,
            dry,
            retry,
            live: RefCell::new(live),
            ended: Cell::new(false),
            past: None,
        }
    }

    /// Whether the run is still going.
    pub fn running(&self) -> bool {
        self.done.borrow().is_none()
    }

    /// The backend's id of the run, once it has one.
    pub fn run_id(&self) -> Option<String> {
        self.run_id.borrow().clone()
    }

    /// The workflow this run belongs to, for a workflow run.
    pub fn workflow_id(&self) -> Option<&str> {
        self.workflow_id.as_deref()
    }

    /// The node of step `ordinal`.
    pub fn node_of(&self, ordinal: usize) -> Option<&str> {
        self.nodes.get(ordinal).map(String::as_str)
    }

    /// Ask the backend to stop the run. It ends at the next point where it can. A run that has
    /// no id yet is stopped as soon as it gets one.
    pub fn cancel(&self) {
        if !self.running() {
            return;
        }
        let started = self.shared.cancel.lock().unwrap().request();
        if let Some(run_id) = started {
            self.backend.flow_cancel(&run_id);
        }
        self.cancelling.set(true);
    }

    /// Shows the log lines of step `ordinal` only, or every line for `None`. A past run reads
    /// that step's log through [`App::run_focus`].
    pub fn focus_live(&self, ordinal: Option<usize>) {
        self.log.set_focus(ordinal);
    }

    fn finish(&self, status: &str, message: String) {
        // Steps that never started will not start now.
        for index in 0..self.steps.row_count() {
            if let Some(mut step) = self.steps.row_data(index) {
                if step.state == "pending" {
                    step.state = "skipped".into();
                    step.state_text = state_word("skipped").into();
                    self.steps.set_row_data(index, step);
                }
            }
        }
        *self.done.borrow_mut() = Some((status.to_string(), message));
    }

    fn set_step(&self, ordinal: usize, facts: &StepFacts, next: Option<&str>) {
        if let Some(step) = self.steps.row_data(ordinal) {
            let mut row = step_row(ordinal + 1, &step.label, facts, next);
            // What the step printed stays when its facts change.
            row.outputs = step.outputs.clone();
            if row != step {
                self.steps.set_row_data(ordinal, row);
            }
        }
    }

    /// Apply what arrived since the last call. Returns true when the run ended in this call.
    /// UI thread only.
    pub fn take(&self) -> bool {
        let mut ended = false;
        let mut lines: Vec<(Option<usize>, SharedString)> = Vec::new();
        let mut live = self.live.borrow_mut();
        for signal in self.shared.take() {
            match signal {
                Signal::Started(run_id) => {
                    if let Some(live) = live.as_mut() {
                        live.run_id = Some(run_id.clone());
                    }
                    *self.run_id.borrow_mut() = Some(run_id);
                }
                Signal::Refused(reason) => {
                    if let Some(live) = live.as_mut() {
                        live.refused = Some(reason.clone());
                    }
                    self.finish("failed", reason);
                    ended = true;
                }
                Signal::Flow(FlowEvent::Step {
                    ordinal,
                    status,
                    detail,
                    ..
                }) => {
                    let facts = StepFacts {
                        status: &status,
                        detail: detail.as_deref(),
                        ..StepFacts::default()
                    };
                    self.set_step(ordinal, &facts, None);
                }
                Signal::Flow(FlowEvent::Log { text }) => {
                    lines.extend(log_lines(&text).into_iter().map(|l| (None, l.into())));
                }
                Signal::Flow(FlowEvent::Done { status, message }) => {
                    self.finish(&status, friendly_raw(&message));
                    ended = true;
                }
                Signal::Typed(event) => {
                    match &event {
                        RunEvent::Step {
                            ordinal,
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
                            let facts = StepFacts {
                                status: status.as_str(),
                                attempt: u32::from(*attempt),
                                started_at: *started_at,
                                duration_ms: *duration_ms,
                                exit_code: exit_code.map(i64::from),
                                changed: *changed,
                                failure: *failure_kind,
                                verdict: *verdict,
                                detail: detail.as_deref(),
                                dry: self.dry,
                            };
                            self.set_step(*ordinal, &facts, next_step.as_deref());
                        }
                        RunEvent::Log { ordinal, text, .. } => {
                            lines.extend(log_lines(text).into_iter().map(|l| (*ordinal, l.into())));
                            if let (Some(live), Some(ordinal)) = (live.as_mut(), ordinal) {
                                live.logged.insert(*ordinal);
                            }
                            continue;
                        }
                        RunEvent::Done { status, message } => {
                            self.finish(status.as_str(), friendly_raw(message));
                            ended = true;
                        }
                    }
                    if let Some(live) = live.as_mut() {
                        live.events.push(event);
                    }
                }
            }
        }
        drop(live);
        self.log.add(lines);
        if ended {
            self.ended.set(true);
            // The steps stored what they printed before the run ended: read it once.
            self.load_outputs();
        }
        ended
    }

    /// What the Workflows section has not heard yet of a workflow run; `None` when nothing.
    pub fn take_live(&self) -> Option<LiveBatch> {
        let mut live = self.live.borrow_mut();
        let batch = live.as_mut().filter(|b| !b.is_empty())?;
        let fresh = LiveBatch {
            tab: batch.tab,
            workflow_id: batch.workflow_id.clone(),
            ..LiveBatch::default()
        };
        Some(std::mem::replace(batch, fresh))
    }

    /// The run ended since the last call: true once.
    pub fn take_ended(&self) -> bool {
        self.ended.replace(false)
    }

    /// A finished workflow run whose failed steps can be run again from the tab.
    fn offers_retry(&self) -> bool {
        let failed = self.steps.iter().any(|s| s.state == "failed");
        self.workflow_id.is_some()
            && self.retry
            && !self.dry
            && !self.running()
            && self.run_id.borrow().is_some()
            && failed
    }
}

impl Drop for RunPane {
    fn drop(&mut self) {
        // Closing the tab of a run that is still going stops it; the user was asked first.
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use senvakara_app::workflow::FailureKind;

    #[test]
    fn every_step_state_has_a_word() {
        for state in [
            "pending",
            "running",
            "succeeded",
            "failed",
            "cancelled",
            "skipped",
        ] {
            assert_ne!(state_word(state), "Unknown");
        }
    }

    #[test]
    fn a_failed_step_row_carries_its_kind_and_the_next_step() {
        let facts = StepFacts {
            status: "failed",
            attempt: 2,
            duration_ms: Some(4_200),
            failure: Some(FailureKind::Timeout),
            detail: Some("no answer after 600 s"),
            ..StepFacts::default()
        };
        let row = step_row(
            3,
            "Install Docker",
            &facts,
            Some("Raise the node's time limit."),
        );
        assert_eq!(row.number, "3");
        assert_eq!(row.state_text, "Failed");
        assert_eq!(row.extra, "attempt 2 · 4.2 s · timed out");
        assert_eq!(row.detail, "no answer after 600 s");
        assert_eq!(row.next, "Raise the node's time limit.");
        // A skip says its reason once, in the facts after the word.
        let skipped = StepFacts {
            status: "skipped",
            detail: Some("not part of this run"),
            ..StepFacts::default()
        };
        let row = step_row(1, "Hardening", &skipped, None);
        assert_eq!(
            (row.extra.as_str(), row.detail.as_str()),
            ("not selected", "")
        );
    }
}
