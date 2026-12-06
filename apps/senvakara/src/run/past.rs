//! A past run read back from the history (WF-PROD-22): its steps as they were recorded and the
//! log of one step at a time, read on demand in pieces of at most 256 KiB with a "Load more"
//! row, never the whole file at once. Nothing runs and nothing can be cancelled.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use senvakara_app::{CmdResult, LogChunk, RunDetailView, RunSummary, MAX_LOG_CHUNK};
use slint::{SharedString, VecModel};

use super::feed::Shared;
use super::log::{log_lines, LogBook};
use super::status::StepFacts;
use super::{friendly_raw, step_row, when_text, Header, RunPane};
use crate::{App, Pane};

/// Lines of one step's log kept while it is read piece by piece.
const PAST_LINES: usize = 20_000;

/// The title of a past run's tab: "Run of 2026-11-27 14:05".
pub fn past_title(run: &RunSummary) -> String {
    let what = match run.mode.as_str() {
        "dry_run" => "Check",
        "node" => "Node run",
        "from_here" => "Run from a node",
        "frame" => "Frame run",
        "selection" => "Selection run",
        "dry_steps" => "Partial check",
        "retry" => "Retry",
        "action" => "Remove",
        _ => "Run",
    };
    format!("{what} of {}", when_text(&run.created_at))
}

/// Reading a recorded run's log.
pub(super) struct Past {
    /// Where the next piece of the shown step's log starts; `None` when all of it is shown.
    next: Cell<Option<u64>>,
    /// The end of the last piece when it stopped inside a line; it starts the next piece.
    tail: RefCell<String>,
    loading: Cell<bool>,
    /// Bumped by every request: an answer to an older one is dropped.
    request: Cell<u32>,
}

impl Past {
    pub(super) fn more(&self) -> bool {
        self.next.get().is_some() && !self.loading.get()
    }

    pub(super) fn loading(&self) -> bool {
        self.loading.get()
    }
}

impl RunPane {
    /// A tab that shows the recorded run `detail`. Nothing is read from its log until a step is
    /// picked.
    pub fn past(
        id: i32,
        backend: Arc<senvakara_app::App>,
        header: Header,
        detail: &RunDetailView,
    ) -> Self {
        let dry = matches!(detail.run.mode.as_str(), "dry_run" | "dry_steps");
        let rows: Vec<_> = detail
            .steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                let facts = StepFacts {
                    status: &step.status,
                    attempt: step.attempt,
                    started_at: None,
                    duration_ms: step.duration_ms.and_then(|ms| u64::try_from(ms).ok()),
                    exit_code: step.exit_code,
                    changed: step.changed,
                    failure: step.failure_kind,
                    verdict: step.verdict,
                    detail: step.detail.as_deref(),
                    dry,
                };
                step_row(index + 1, &step.name, &facts, None)
            })
            .collect();
        let message = detail
            .run
            .message
            .as_deref()
            .map(friendly_raw)
            .unwrap_or_default();
        let pane = Self {
            id,
            title: header.title,
            target: header.target,
            hue: header.hue,
            backend,
            shared: Arc::new(Shared::new(|| {})),
            steps: Rc::new(VecModel::from(rows)),
            nodes: detail
                .steps
                .iter()
                .map(|s| s.node_id.clone().unwrap_or_default())
                .collect(),
            log: LogBook::with_limit(PAST_LINES),
            run_id: RefCell::new(Some(detail.run.id.clone())),
            done: RefCell::new(Some((detail.run.status.clone(), message))),
            cancelling: Cell::new(false),
            workflow_id: detail.run.workflow_id.clone(),
            dry,
            // Node actions and removes are one-step runs of mode "action": no Retry failed.
            retry: detail.run.mode != "action",
            live: RefCell::new(None),
            ended: Cell::new(false),
            past: Some(Past {
                next: Cell::new(None),
                tail: RefCell::default(),
                loading: Cell::new(false),
                request: Cell::new(0),
            }),
        };
        pane.load_outputs();
        pane
    }
}

impl App {
    /// A step of the run tab on screen was picked: the log shows that step's lines, or every
    /// line again when the step was already picked (a live run).
    pub(crate) fn run_focus(self: &Rc<Self>, ordinal: Option<usize>) {
        let Some(tab) = self.with_active_run(|pane| pane.id) else {
            return;
        };
        let again = self
            .with_active_run(|pane| pane.past.is_none() && pane.log.focus() == ordinal)
            .unwrap_or(false);
        self.run_show_step(tab, if again { None } else { ordinal });
    }

    /// Shows the log of step `ordinal` in run tab `tab`; a past run reads it from its start.
    pub(crate) fn run_show_step(self: &Rc<Self>, tab: i32, ordinal: Option<usize>) {
        let read = self.with_pane(tab, |pane, _| {
            let Pane::Run(pane) = pane else { return false };
            let Some(past) = &pane.past else {
                pane.focus_live(ordinal);
                return false;
            };
            pane.log.clear();
            pane.log.set_focus(ordinal);
            past.tail.borrow_mut().clear();
            past.next.set(ordinal.map(|_| 0));
            ordinal.is_some()
        });
        if read == Some(true) {
            self.run_read_log(tab);
        }
        self.run_present_active();
    }

    /// "Load more" under a past run's log.
    pub(crate) fn run_load_more(self: &Rc<Self>) {
        if let Some(tab) = self.with_active_run(|pane| pane.id) {
            self.run_read_log(tab);
        }
    }

    /// Reads the next piece of the shown step's log of past run tab `tab`.
    fn run_read_log(self: &Rc<Self>, tab: i32) {
        let asked = self.with_pane(tab, |pane, _| {
            let Pane::Run(pane) = pane else { return None };
            let past = pane.past.as_ref()?;
            let ordinal = pane.log.focus()?;
            let offset = past.next.get()?;
            if past.loading.get() {
                return None;
            }
            past.loading.set(true);
            let request = past.request.get().wrapping_add(1);
            past.request.set(request);
            Some((pane.run_id()?, ordinal, offset, request))
        });
        let Some(Some((run_id, ordinal, offset, request))) = asked else {
            return;
        };
        let backend = self.backend.clone();
        self.run(
            async move {
                backend
                    .workflow_run_log(run_id, ordinal, offset, MAX_LOG_CHUNK)
                    .await
            },
            move |app, result| app.run_log_arrived(tab, request, ordinal, offset, result),
        );
    }

    fn run_log_arrived(
        &self,
        tab: i32,
        request: u32,
        ordinal: usize,
        offset: u64,
        result: CmdResult<LogChunk>,
    ) {
        self.with_pane(tab, |pane, _| {
            let Pane::Run(pane) = pane else { return };
            let Some(past) = &pane.past else { return };
            // Another step was picked since: this piece belongs to nothing on screen.
            if past.request.get() != request || pane.log.focus() != Some(ordinal) {
                return;
            }
            past.loading.set(false);
            let chunk = match result {
                Ok(chunk) => chunk,
                Err(error) => {
                    let line = format!(
                        "The log could not be read. {}",
                        crate::inventory::friendly(&error)
                    );
                    pane.log.add(vec![(Some(ordinal), line.into())]);
                    return;
                }
            };
            if offset == 0 && chunk.text.is_empty() && chunk.eof {
                let line = "This step wrote no log.";
                pane.log.add(vec![(Some(ordinal), line.into())]);
                past.next.set(None);
                return;
            }
            let text = format!("{}{}", past.tail.borrow(), chunk.text);
            let mut lines = log_lines(&text);
            // A piece that stops inside a line keeps that part for the next one.
            let tail = if chunk.eof || text.ends_with('\n') {
                String::new()
            } else {
                lines.pop().unwrap_or_default()
            };
            *past.tail.borrow_mut() = tail;
            past.next.set((!chunk.eof).then_some(chunk.next_offset));
            let lines: Vec<(Option<usize>, SharedString)> = lines
                .into_iter()
                .map(|line| (Some(ordinal), line.into()))
                .collect();
            pane.log.add(lines);
        });
        self.run_present_active();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(mode: &str) -> RunSummary {
        RunSummary {
            id: "r1".into(),
            workflow_id: Some("w1".into()),
            mode: mode.into(),
            status: "failed".into(),
            parent_run_id: None,
            created_at: "not a time".into(),
            finished_at: None,
            message: None,
            seconds: None,
            steps: None,
            graph_sha256: None,
        }
    }

    #[test]
    fn a_past_run_tab_is_named_after_its_mode_and_time() {
        assert_eq!(past_title(&summary("full")), "Run of not a time");
        assert_eq!(past_title(&summary("dry_run")), "Check of not a time");
        assert_eq!(past_title(&summary("retry")), "Retry of not a time");
        assert_eq!(past_title(&summary("node")), "Node run of not a time");
        assert_eq!(
            past_title(&summary("selection")),
            "Selection run of not a time"
        );
        assert_eq!(
            past_title(&summary("dry_steps")),
            "Partial check of not a time"
        );
    }
}
