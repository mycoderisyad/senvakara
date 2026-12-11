//! The Logs tab of one app (MON-IMPL-17, MON-IMPL-18): the log sources of its components, a
//! search over a time range with the count of matches over time, and a live tail.
//!
//! Nothing is read until the tab is on screen, and a search or a tail ends when the tab, the
//! app or the section is left; the backend ends the remote readers. Log lines stay in memory
//! for as long as the tab shows them and are never written to disk or to the application log.
//! The files the user names for a component are kept for the session only: the backend does
//! not store them yet.
//!
//! Threads: the sink of a search or a tail runs on a backend thread and only queues the event
//! (`Inbox`); the UI thread drains the queue.

mod files;
mod lines;
mod run;
mod sources;
mod words;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use senvakara_app::monitoring::{
    LogRunId, LogScope, LogSourceView, NamedFile, SearchEvent, SourceOutcome, TailEvent,
};
use senvakara_app::{CoreError, Sink};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{App, ChartView, MonLogLine, MonLogSource, Monitoring, TimeRangeView};

use super::chart::{ChartGroup, ChartSpec, Style, Unit};
use super::tabs::Tab;
use super::wording::{count, plain, said, sentence, NAME_CAP};
use super::{now_ms, sync_rows, Page};

use self::files::FILES_NOTE;
use self::lines::Kept;
use self::sources::{source_rows, unreadable_note, Followed};

/// What the chart says before a search has counted anything.
const CHART_EMPTY: &str = "Search to see how many lines matched over the time range.";
/// The first entry of the component list: every component of the app.
const ALL_COMPONENTS: &str = "All components";

/// What the tab is reading now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Idle,
    Searching,
    Tailing,
}

/// The search or tail under way.
#[derive(Default)]
struct Run {
    id: Option<LogRunId>,
    mode: Mode,
    /// The user asked it to stop; its last event is still to come.
    stopping: bool,
    /// A search that goes on where an earlier one stopped: its lines join those on screen.
    continued: bool,
}

/// One event of a search or a tail, as its sink queued it.
enum Event {
    Search(SearchEvent),
    Tail(TailEvent),
}

/// Where the sinks, called on backend threads, leave events for the UI thread.
#[derive(Default)]
struct Inbox {
    /// Each event with the token of the run it belongs to.
    arrivals: Mutex<Vec<(u64, Event)>>,
    /// A drain is already queued on the UI thread.
    dirty: AtomicBool,
    /// Bumped whenever a run starts or is dropped: the sink of an earlier run ends it by
    /// answering false.
    token: AtomicU64,
}

/// A sink for a run started now: it queues the event and wakes the UI thread once per burst.
fn sink<E: Send + 'static>(inbox: &Arc<Inbox>, wrap: fn(E) -> Event) -> Sink<E> {
    let inbox = inbox.clone();
    let token = inbox.token.load(Ordering::Acquire);
    Arc::new(move |event| {
        if inbox.token.load(Ordering::Acquire) != token {
            return false;
        }
        inbox.arrivals.lock().unwrap().push((token, wrap(event)));
        if !inbox.dirty.swap(true, Ordering::AcqRel) {
            let _ = slint::invoke_from_event_loop(|| {
                if let Some(app) = crate::app() {
                    app.monitoring_logs_drain();
                }
            });
        }
        true
    })
}

#[derive(Default)]
pub(super) struct Logs {
    /// The app whose Logs tab is on screen.
    entered: RefCell<Option<String>>,
    /// Owns the time range of the tab and draws the count over time.
    group: RefCell<Option<Rc<ChartGroup>>>,
    chart: Cell<i32>,
    /// The components of the app that can have logs: id and name, in the order of the list
    /// after "All components".
    scopes: RefCell<Vec<(String, String)>>,
    /// The component picked in that list; empty means all of them.
    scope: RefCell<String>,
    query: RefCell<String>,
    /// Log files named by the user, for every app, until the desktop closes.
    named: RefCell<Vec<NamedFile>>,
    probes: RefCell<Vec<LogSourceView>>,
    /// Bumped by every probe: an answer to an older one is dropped.
    probe_request: Cell<u64>,
    /// Why the last probe failed, as a sentence; empty when it did not.
    probe_error: RefCell<String>,
    run: RefCell<Run>,
    kept: RefCell<Kept>,
    outcomes: RefCell<Vec<SourceOutcome>>,
    tails: RefCell<Vec<Followed>>,
    /// Lines a tail dropped because they came faster than they could be queued.
    dropped: Cell<u64>,
    /// The range of the last search in Unix seconds, for "Read on".
    searched: Cell<Option<(i64, i64)>>,
    /// The line whose detail is shown, or -1.
    cursor: Cell<i32>,
    status: RefCell<String>,
    revision: Cell<i32>,
    inbox: Arc<Inbox>,
    line_model: Rc<VecModel<MonLogLine>>,
    source_model: Rc<VecModel<MonLogSource>>,
}

/// The entries of the component list.
fn scope_names(scopes: &[(String, String)]) -> Vec<SharedString> {
    std::iter::once(ALL_COMPONENTS.into())
        .chain(scopes.iter().map(|(_, name)| name.as_str().into()))
        .collect()
}

/// What the Sources view says over its list.
fn sources_note(sources: usize, checking: bool, error: &str) -> String {
    if !error.is_empty() {
        return error.to_string();
    }
    match (checking, sources) {
        (true, _) => "Checking which sources can be read...".to_string(),
        (false, 0) => "This app has no log source. Add a service on a host on the Overview tab, \
                       or name a log file below."
            .to_string(),
        (false, n) => format!(
            "{} found. None is read until you search or follow.",
            count(n, "source", "sources")
        ),
    }
}

/// What a query that does not parse says under the field.
fn query_sentence(column: usize, message: &str, hint: Option<&str>) -> String {
    let hint = hint.map(|hint| format!(" {}", sentence(hint)));
    format!(
        "Column {column}: {}{}",
        sentence(message),
        hint.unwrap_or_default()
    )
}

impl App {
    /// Hand the models of the tab to the view, once.
    pub(super) fn monitoring_logs_models(&self, view: &Monitoring) {
        view.set_log_lines(ModelRc::from(self.mon.logs.line_model.clone()));
        view.set_log_sources(ModelRc::from(self.mon.logs.source_model.clone()));
        view.set_log_files_note(FILES_NOTE.into());
    }

    /// The app whose Logs tab is the page in front.
    fn monitoring_logs_app(&self) -> Option<String> {
        if !self.mon.shown.get() || self.mon.tab.get() != Tab::Logs {
            return None;
        }
        match &*self.mon.page.borrow() {
            Page::App(id) => Some(id.clone()),
            _ => None,
        }
    }

    /// The time range and chart of the tab, while it is on screen.
    pub(super) fn monitoring_logs_group(&self) -> Option<Rc<ChartGroup>> {
        self.mon.logs.group.borrow().clone()
    }

    /// Open or leave the tab to match what is on screen, and keep its component list in step
    /// with the app. Called whenever the page, the tab or the components change; cheap when
    /// nothing did.
    pub(super) fn monitoring_logs_sync(self: &Rc<Self>) {
        let Some(app_id) = self.monitoring_logs_app() else {
            self.monitoring_logs_leave();
            return;
        };
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let logs = &self.mon.logs;
        let scopes: Vec<(String, String)> = self
            .mon
            .components
            .borrow()
            .iter()
            .filter(|component| component.app_id == app_id && component.host_id.is_some())
            .map(|component| (component.id.clone(), plain(&component.name, NAME_CAP)))
            .collect();
        let same_app = logs.entered.borrow().as_deref() == Some(app_id.as_str());
        let same_scopes = *logs.scopes.borrow() == scopes;
        if same_app && same_scopes {
            return;
        }
        if !same_app {
            self.monitoring_logs_leave();
            *logs.entered.borrow_mut() = Some(app_id);
            logs.scope.borrow_mut().clear();
            let group =
                ChartGroup::new(Style::from_theme(&ui), ui.window().scale_factor(), now_ms());
            logs.chart.set(group.add(ChartSpec {
                title: "Matching lines over time".into(),
                unit: Unit::Count,
                empty: CHART_EMPTY.into(),
                ..ChartSpec::default()
            }));
            // The tab reads when the user searches, never on a timer.
            group.set_refresh(false, group.range_view().refresh_index);
            let app = Rc::downgrade(self);
            group.on_range_changed(move || {
                if let Some(app) = app.upgrade() {
                    app.monitoring_logs_range_publish();
                }
            });
            view.set_log_charts(group.model());
            *logs.group.borrow_mut() = Some(group);
            view.set_log_query(logs.query.borrow().as_str().into());
            self.monitoring_logs_range_publish();
            self.monitoring_logs_publish_state();
        }
        if !scopes.iter().any(|(id, _)| *id == *logs.scope.borrow()) {
            logs.scope.borrow_mut().clear();
        }
        let names = scope_names(&scopes);
        view.set_log_file_components(ModelRc::new(VecModel::from(names[1..].to_vec())));
        view.set_log_scopes(ModelRc::new(VecModel::from(names)));
        *logs.scopes.borrow_mut() = scopes;
        self.monitoring_logs_publish_scope();
        self.monitoring_logs_publish_files();
        self.monitoring_logs_probe();
    }

    /// The tab left the screen: its run ends and nothing it read is kept. The query and the
    /// named files stay for the next visit.
    pub(super) fn monitoring_logs_leave(&self) {
        let logs = &self.mon.logs;
        if logs.entered.borrow_mut().take().is_none() {
            return;
        }
        self.monitoring_logs_end_run();
        logs.probe_request.set(logs.probe_request.get() + 1);
        logs.kept.borrow_mut().clear();
        logs.outcomes.borrow_mut().clear();
        logs.tails.borrow_mut().clear();
        logs.probes.borrow_mut().clear();
        logs.probe_error.borrow_mut().clear();
        logs.scopes.borrow_mut().clear();
        logs.status.borrow_mut().clear();
        logs.dropped.set(0);
        logs.searched.set(None);
        logs.cursor.set(-1);
        logs.line_model.set_vec(Vec::new());
        logs.source_model.set_vec(Vec::new());
        logs.group.borrow_mut().take();
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_log_charts(ModelRc::new(VecModel::<ChartView>::default()));
            view.set_log_range(TimeRangeView::default());
        }
        self.monitoring_logs_publish_state();
    }

    fn monitoring_logs_range_publish(&self) {
        let (Some(ui), Some(group)) = (self.ui.upgrade(), self.monitoring_logs_group()) else {
            return;
        };
        ui.global::<Monitoring>().set_log_range(group.range_view());
    }

    /// What a search, a tail or a probe reads: the picked component, or the whole app.
    fn monitoring_logs_scope(&self) -> Option<LogScope> {
        let app_id = self.mon.logs.entered.borrow().clone()?;
        let picked = self.mon.logs.scope.borrow().clone();
        Some(if picked.is_empty() {
            LogScope::App { app_id }
        } else {
            LogScope::Component {
                component_id: picked,
            }
        })
    }

    fn monitoring_logs_publish_scope(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let logs = &self.mon.logs;
        let index = logs
            .scopes
            .borrow()
            .iter()
            .position(|(id, _)| *id == *logs.scope.borrow())
            .map_or(0, |place| place + 1);
        ui.global::<Monitoring>().set_log_scope(index as i32);
    }

    /// Another entry of the component list was picked: what is on screen belongs to the old
    /// one, so the run ends and the sources are checked again.
    pub(super) fn monitoring_logs_scope_picked(self: &Rc<Self>, index: i32) {
        let logs = &self.mon.logs;
        let picked = match usize::try_from(index) {
            Ok(0) | Err(_) => String::new(),
            Ok(place) => match logs.scopes.borrow().get(place - 1) {
                Some((id, _)) => id.clone(),
                None => return,
            },
        };
        if *logs.scope.borrow() == picked {
            return;
        }
        *logs.scope.borrow_mut() = picked;
        self.monitoring_logs_end_run();
        logs.outcomes.borrow_mut().clear();
        logs.tails.borrow_mut().clear();
        self.monitoring_logs_publish_scope();
        self.monitoring_logs_publish_state();
        self.monitoring_logs_probe();
    }

    /// The problem of the query as typed, as a sentence; empty when it parses.
    fn monitoring_logs_query_problem(&self, text: &str) -> String {
        match self.backend.monitoring_logs_check_query(text.to_string()) {
            Ok(None) => String::new(),
            Ok(Some(problem)) => {
                query_sentence(problem.column, &problem.message, problem.hint.as_deref())
            }
            Err(error) => said(&error),
        }
    }

    /// The query changed: remember it and say at once what is wrong with it.
    pub(super) fn monitoring_logs_query_edited(&self, text: &str) {
        *self.mon.logs.query.borrow_mut() = text.to_string();
        let problem = self.monitoring_logs_query_problem(text);
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>()
                .set_log_query_problem(problem.into());
        }
    }

    /// Ask the hosts which sources can be read now, off the UI thread: one probe per host.
    pub(super) fn monitoring_logs_probe(self: &Rc<Self>) {
        let logs = &self.mon.logs;
        let Some(scope) = self.monitoring_logs_scope() else {
            return;
        };
        let request = logs.probe_request.get() + 1;
        logs.probe_request.set(request);
        logs.probe_error.borrow_mut().clear();
        self.monitoring_logs_publish_sources(true);
        let backend = self.backend.clone();
        let named = logs.named.borrow().clone();
        self.run(
            async move { backend.monitoring_log_sources(scope, named).await },
            move |app, result| app.monitoring_logs_probed(request, result),
        );
    }

    fn monitoring_logs_probed(&self, request: u64, result: Result<Vec<LogSourceView>, CoreError>) {
        let logs = &self.mon.logs;
        // A newer probe is on its way, or the tab was left meanwhile.
        if request != logs.probe_request.get() || logs.entered.borrow().is_none() {
            return;
        }
        match result {
            Ok(probes) => *logs.probes.borrow_mut() = probes,
            Err(error) => {
                logs.probes.borrow_mut().clear();
                *logs.probe_error.borrow_mut() = said(&error);
            }
        }
        self.monitoring_logs_publish_sources(false);
    }

    /// Draw the sources: what the probe found, with what the last search or the tail says.
    fn monitoring_logs_publish_sources(&self, checking: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let logs = &self.mon.logs;
        let hosts = self.mon.hosts.borrow();
        let host_name = |id: &str| {
            hosts
                .iter()
                .find(|host| host.host_id == id)
                .map_or_else(|| id.to_string(), |host| host.name.clone())
        };
        let rows = source_rows(
            &logs.probes.borrow(),
            &logs.outcomes.borrow(),
            &logs.tails.borrow(),
            host_name,
        );
        let view = ui.global::<Monitoring>();
        view.set_log_unreadable(unreadable_note(&rows).into());
        view.set_log_sources_note(
            sources_note(rows.len(), checking, &logs.probe_error.borrow()).into(),
        );
        view.set_log_sources_failed(!logs.probe_error.borrow().is_empty());
        sync_rows(&logs.source_model, rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_component_list_starts_with_all_of_them() {
        let scopes = vec![
            ("c1".to_string(), "web".to_string()),
            ("c2".to_string(), "db".to_string()),
        ];
        let names: Vec<String> = scope_names(&scopes)
            .iter()
            .map(SharedString::to_string)
            .collect();
        assert_eq!(names, ["All components", "web", "db"]);
        assert_eq!(scope_names(&[]).len(), 1);
    }

    #[test]
    fn the_sources_view_says_what_it_waits_for_and_what_it_found() {
        assert!(sources_note(0, true, "").starts_with("Checking"));
        assert!(sources_note(0, false, "").starts_with("This app has no log source."));
        assert_eq!(
            sources_note(2, false, ""),
            "2 sources found. None is read until you search or follow."
        );
        assert_eq!(
            sources_note(2, false, "The host did not answer."),
            "The host did not answer."
        );
    }

    #[test]
    fn a_query_problem_names_its_column_and_the_way_out() {
        assert_eq!(
            query_sentence(7, "a regex does not close", Some("End it with /")),
            "Column 7: a regex does not close. End it with /."
        );
        assert_eq!(
            query_sentence(1, "unknown label", None),
            "Column 1: unknown label."
        );
    }
}
