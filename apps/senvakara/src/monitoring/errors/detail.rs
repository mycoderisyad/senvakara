//! The open issue: its facts, its stored events and one event with its stack trace,
//! breadcrumbs, tags and request; and "Resolve", "Ignore" and "Reopen".
//!
//! Opening an issue reads it and then its newest event; picking another event reads that
//! one. An answer to an issue that was closed meanwhile is dropped.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{EventView, IssueAction, IssueDetailView, IssueRow};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{App, ErrEvent, ErrException, ErrFrame, ErrPair, MonErrors};

use super::super::chart::local_offset_ms;
use super::super::wording::{plain, said, SENTENCE_CAP};
use super::words::{
    crumb_rows, event_head, event_message, event_notes, event_row, exception_views, frame_rows,
    issue_facts, request_rows, state_word, tag_rows,
};

/// Events of an issue asked for with it.
const EVENTS: u32 = 30;
const READING: &str = "Asking the hub...";

#[derive(Default)]
pub(super) struct Detail {
    /// The issue that is open.
    open: Cell<Option<i64>>,
    view: RefCell<Option<IssueDetailView>>,
    /// The event that is shown.
    event: RefCell<Option<EventView>>,
    /// Bumped by every read and when the issue closes: an older answer is dropped.
    request: Cell<u64>,
    acting: Cell<bool>,
    /// What the last read or action of the issue said.
    status: RefCell<String>,
    event_status: RefCell<String>,
}

/// What opening an issue brings: the issue and its newest event, when it has one.
type Opened = (IssueDetailView, Option<EventView>);

fn models<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

impl App {
    /// A click on an issue: open it, or close the one that is open.
    pub(super) fn monitoring_errors_issue_toggle(self: &Rc<Self>, id: &str) {
        let Ok(id) = id.trim().parse::<i64>() else {
            return;
        };
        if self.mon.errors.detail.open.get() == Some(id) {
            self.monitoring_errors_issue_close();
            self.monitoring_errors_detail_publish();
        } else {
            self.monitoring_errors_issue_open(id);
        }
    }

    /// Close the open issue: its events and its reads go.
    pub(super) fn monitoring_errors_issue_close(&self) {
        let errors = &self.mon.errors;
        let detail = &errors.detail;
        detail.request.set(detail.request.get() + 1);
        detail.acting.set(false);
        detail.view.borrow_mut().take();
        detail.event.borrow_mut().take();
        detail.status.borrow_mut().clear();
        detail.event_status.borrow_mut().clear();
        if detail.open.take().is_some() {
            errors.event_model.set_vec(Vec::new());
            self.monitoring_errors_detail_publish();
        }
    }

    /// Read the issue with this id and its newest event.
    pub(super) fn monitoring_errors_issue_open(self: &Rc<Self>, id: i64) {
        let detail = &self.mon.errors.detail;
        self.monitoring_errors_issue_close();
        detail.open.set(Some(id));
        *detail.status.borrow_mut() = READING.to_string();
        let request = detail.request.get() + 1;
        detail.request.set(request);
        self.monitoring_errors_detail_publish();
        let backend = self.backend.clone();
        self.run(
            async move {
                let issue = backend.monitoring_hub_issue(id, EVENTS).await?;
                let event = match issue.events.first() {
                    Some(newest) => Some(backend.monitoring_hub_event(newest.id).await?),
                    None => None,
                };
                Ok((issue, event))
            },
            move |app, result: Result<Opened, CoreError>| {
                let detail = &app.mon.errors.detail;
                if request != detail.request.get() {
                    return;
                }
                match result {
                    Ok((issue, event)) => {
                        *detail.view.borrow_mut() = Some(issue);
                        *detail.event.borrow_mut() = event;
                        detail.status.borrow_mut().clear();
                    }
                    Err(error) => *detail.status.borrow_mut() = said(&error),
                }
                app.monitoring_errors_detail_publish();
            },
        );
    }

    /// Another event of the open issue was picked.
    pub(super) fn monitoring_errors_event_picked(self: &Rc<Self>, id: &str) {
        let detail = &self.mon.errors.detail;
        let Ok(id) = id.trim().parse::<i64>() else {
            return;
        };
        let known = detail
            .view
            .borrow()
            .as_ref()
            .is_some_and(|view| view.events.iter().any(|event| event.id == id));
        let shown = detail.event.borrow().as_ref().map(|event| event.id) == Some(id);
        if !known || shown {
            return;
        }
        let request = detail.request.get() + 1;
        detail.request.set(request);
        *detail.event_status.borrow_mut() = READING.to_string();
        self.monitoring_errors_detail_publish();
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_hub_event(id).await },
            move |app, result| {
                let detail = &app.mon.errors.detail;
                if request != detail.request.get() {
                    return;
                }
                match result {
                    Ok(event) => {
                        *detail.event.borrow_mut() = Some(event);
                        detail.event_status.borrow_mut().clear();
                    }
                    Err(error) => *detail.event_status.borrow_mut() = said(&error),
                }
                app.monitoring_errors_detail_publish();
            },
        );
    }

    /// "Resolve", "Ignore" or "Reopen" on the open issue.
    pub(super) fn monitoring_errors_issue_act(self: &Rc<Self>, action: &str) {
        let detail = &self.mon.errors.detail;
        let action = match action {
            "resolve" => IssueAction::Resolve,
            "ignore" => IssueAction::Ignore,
            "reopen" => IssueAction::Reopen,
            _ => return,
        };
        let Some(id) = detail.open.get() else { return };
        if detail.acting.replace(true) {
            return;
        }
        self.monitoring_errors_detail_publish();
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_hub_set_issue_state(id, action).await },
            move |app, result: Result<IssueRow, CoreError>| {
                let detail = &app.mon.errors.detail;
                // The list shows the issue's state whether or not it is still open.
                app.monitoring_errors_issues_read();
                if detail.open.get() != Some(id) {
                    return;
                }
                detail.acting.set(false);
                match result {
                    Ok(row) => {
                        if let Some(view) = detail.view.borrow_mut().as_mut() {
                            view.issue = row;
                        }
                        detail.status.borrow_mut().clear();
                    }
                    Err(error) => *detail.status.borrow_mut() = said(&error),
                }
                app.monitoring_errors_detail_publish();
            },
        );
    }

    /// Draw the open issue and its event from what is known now.
    pub(super) fn monitoring_errors_detail_publish(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonErrors>();
        let errors = &self.mon.errors;
        let detail = &errors.detail;
        let offset = &local_offset_ms;
        view.set_open(
            detail
                .open
                .get()
                .map(|id| id.to_string())
                .unwrap_or_default()
                .into(),
        );
        view.set_issue_status(detail.status.borrow().as_str().into());
        view.set_acting(detail.acting.get());
        view.set_event_status(detail.event_status.borrow().as_str().into());

        let issue = detail.view.borrow();
        let event = detail.event.borrow();
        let shown = event.as_ref().map(|event| event.id);
        match issue.as_ref() {
            Some(issue) => {
                let (tone, state) = state_word(issue.issue.issue.state);
                view.set_issue_title(plain(&issue.issue.issue.title, SENTENCE_CAP).into());
                view.set_issue_culprit(plain(&issue.issue.issue.culprit, SENTENCE_CAP).into());
                view.set_issue_tone(tone.into());
                view.set_issue_state(state.into());
                let facts: Vec<SharedString> = issue_facts(&issue.issue, offset)
                    .into_iter()
                    .map(SharedString::from)
                    .collect();
                view.set_issue_facts(models(facts));
                let rows: Vec<ErrEvent> = issue
                    .events
                    .iter()
                    .map(|summary| event_row(summary, shown == Some(summary.id), offset))
                    .collect();
                super::super::sync_rows(&errors.event_model, rows);
            }
            None => {
                view.set_issue_title("".into());
                view.set_issue_culprit("".into());
                view.set_issue_tone("idle".into());
                view.set_issue_state("".into());
                view.set_issue_facts(models(Vec::<SharedString>::new()));
            }
        }
        match event.as_ref() {
            Some(event) => {
                view.set_event_head(event_head(event, offset).into());
                view.set_event_message(event_message(&event.event).into());
                view.set_exceptions(models(exception_views(&event.event)));
                view.set_frames(models(frame_rows(&event.event.stacktrace)));
                view.set_crumbs(models(crumb_rows(&event.event, offset)));
                view.set_tags(models(tag_rows(&event.event)));
                view.set_request(models(request_rows(event.event.request.as_ref())));
                let notes: Vec<SharedString> = event_notes(event)
                    .into_iter()
                    .map(SharedString::from)
                    .collect();
                view.set_event_notes(models(notes));
            }
            None => {
                view.set_event_head("".into());
                view.set_event_message("".into());
                view.set_exceptions(models(Vec::<ErrException>::new()));
                view.set_frames(models(Vec::<ErrFrame>::new()));
                view.set_crumbs(models(Vec::<ErrPair>::new()));
                view.set_tags(models(Vec::<ErrPair>::new()));
                view.set_request(models(Vec::<ErrPair>::new()));
                view.set_event_notes(models(Vec::<SharedString>::new()));
                if issue.is_some() && detail.event_status.borrow().is_empty() {
                    view.set_event_status("The hub keeps no event of this issue any more.".into());
                }
            }
        }
    }
}
