//! Log sources, search and live tail of the Monitoring section
//! (MON-IMPL-17, 18), read agentless over the host's SSH connection.
//!
//! - Reads run only while the section is on screen; leaving it, or
//!   [`App::monitoring_logs_stop`], ends every run and kills its remote
//!   readers (see `remote`).
//! - A host that would need the user is skipped, never prompted.
//! - Every exec is read-only and none uses sudo. A unit, container name or
//!   path that fails the checks is refused before any exec.
//! - Log lines go only to the desktop's sink: never to disk, never to the
//!   application log, which gets counts and outcomes only.

pub(crate) mod named;
mod reader;
pub(crate) mod remote;
mod search;
pub(crate) mod sources;
mod tail;
mod views;

#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use senvakara_core::{CoreError, ErrorCode};
use senvakara_monitor_core::logline::{Origin, Timestamp};
use senvakara_monitor_core::logquery::{parse, TimeRange, MAX_SOURCE_BYTES, MAX_SOURCE_LINES};
use tokio::sync::watch;
use tokio::task::AbortHandle;

pub use search::{SEARCH_LINE_CAP, SOURCE_TIMEOUT};
pub use tail::TAIL_STOP_BOUND;
pub use views::{
    Cut, HistogramView, LogRunId, LogScope, LogSearch, LogSourceView, LogTail, NamedFile,
    NotReadable, QueryProblem, Resume, ResumeFrom, SearchEvent, SourceOutcome, SourceSpec,
    TailEvent, TailState,
};

use crate::sink::Sink;
use crate::state::CmdResult;
use crate::App;

/// Lines per `Page` or `Lines` event.
pub const PAGE_LINES: usize = 200;
/// Most lines a search keeps, merged over its sources.
pub const MAX_RESULTS: usize = 5_000;
/// Most searches and tails running at once.
const MAX_RUNS: usize = 8;

pub(super) const NOT_ON_SCREEN: &str = "Logs are read only while Monitoring is open";

/// The runs of the section, to stop them by id.
#[derive(Default)]
pub struct State {
    next: AtomicU64,
    runs: Mutex<HashMap<u64, Arc<watch::Sender<bool>>>>,
}

/// The desktop's clock now.
pub(crate) fn now() -> Timestamp {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    Timestamp::from_unix_secs(secs).unwrap_or_default()
}

/// The labels of a source's lines: the host's, app's and component's
/// names, as the query's `host:`, `app:` and `component:` match them.
pub(super) fn origin_of(app: &App, view: &LogSourceView) -> Origin {
    let host = app
        .state
        .db
        .lock()
        .unwrap()
        .get_host(&view.host_id)
        .map_or_else(|_| view.host_id.clone(), |h| h.display_name);
    Origin {
        host,
        app: view.app.clone(),
        component: view.component.clone(),
    }
}

fn refused(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

fn query_problem(text: &str) -> Option<QueryProblem> {
    parse(text).err().map(|e| QueryProblem {
        column: e.column,
        message: e.kind.to_string(),
        hint: e.kind.hint().map(str::to_string),
    })
}

impl App {
    /// The log sources of `scope` (and the files the user named), each
    /// with whether it can be read now and why not: one probe exec per
    /// host, none for a host that would need the user.
    pub async fn monitoring_log_sources(
        self: &Arc<Self>,
        scope: LogScope,
        named_files: Vec<NamedFile>,
    ) -> CmdResult<Vec<LogSourceView>> {
        let items = sources::wanted(self, &scope, &named_files)?;
        let (id, stop) = self.logs_start()?;
        let watcher = self.watch_hidden(&stop);
        let (app, cancel) = (self.clone(), stop.subscribe());
        let result = self
            .run(async move {
                let mut out = Vec::new();
                for (host_id, items) in items {
                    out.extend(sources::resolve(&app, &host_id, &items, cancel.clone()).await);
                }
                Ok(out)
            })
            .await;
        watcher.abort();
        self.logs_end(id);
        result
    }

    /// Checks query text; `None` when it parses.
    pub fn monitoring_logs_check_query(&self, text: String) -> CmdResult<Option<QueryProblem>> {
        Ok(query_problem(&text))
    }

    /// Starts a bounded search of `search.scope`; its events go to `sink`
    /// and `SearchEvent::Done` is the last. Fails at once for a query that
    /// does not parse (with its column), a bad range or a closed section.
    pub fn monitoring_logs_search(
        self: &Arc<Self>,
        search: LogSearch,
        sink: Sink<SearchEvent>,
    ) -> CmdResult<LogRunId> {
        if let Some(p) = query_problem(&search.query) {
            return Err(refused(format!(
                "The query does not parse at column {}: {}",
                p.column, p.message
            )));
        }
        let query = Arc::new(parse(&search.query).map_err(|e| refused(e.to_string()))?);
        let range = Timestamp::from_unix_secs(search.start)
            .zip(Timestamp::from_unix_secs(search.end))
            .and_then(|(start, end)| TimeRange::new(start, end))
            .ok_or_else(|| refused("The time range must end after it starts"))?;
        if !(1..=MAX_RESULTS).contains(&search.max_results) {
            return Err(refused(format!("Keep 1 to {MAX_RESULTS} lines")));
        }
        let line_cap = search.line_cap.unwrap_or(search::SEARCH_LINE_CAP);
        let byte_cap = search.byte_cap.unwrap_or(MAX_SOURCE_BYTES);
        if !(1..=MAX_SOURCE_LINES).contains(&line_cap)
            || !(1..=MAX_SOURCE_BYTES).contains(&byte_cap)
        {
            return Err(refused(format!(
                "Read 1 to {MAX_SOURCE_LINES} lines and 1 to {MAX_SOURCE_BYTES} bytes per source"
            )));
        }
        let items = sources::wanted(self, &search.scope, &search.named_files)?;
        let resume: BTreeMap<_, _> = search
            .resume
            .into_iter()
            .map(|r| ((r.host_id, r.key), r.resume))
            .collect();
        let per_host =
            search::MAX_READS_PER_HOST.min(self.monitor.service.budget(self).max_concurrent);
        let (id, stop) = self.logs_start()?;
        let job = search::Job {
            app: self.clone(),
            query,
            range,
            max_results: search.max_results,
            line_cap,
            byte_cap,
            per_host: per_host.max(1),
            resume,
            cancel: stop.subscribe(),
            sink,
        };
        let (app, watcher) = (self.clone(), self.watch_hidden(&stop));
        self.rt.spawn(async move {
            search::run(job, items).await;
            watcher.abort();
            app.logs_end(id);
        });
        Ok(LogRunId(id))
    }

    /// Starts a live tail of `tail.scope` until
    /// [`App::monitoring_logs_stop`] or the section leaves the screen;
    /// `TailEvent::Ended` is the last event.
    pub fn monitoring_logs_tail(
        self: &Arc<Self>,
        tail: LogTail,
        sink: Sink<TailEvent>,
    ) -> CmdResult<LogRunId> {
        let query = match tail.query.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(text) => {
                Some(Arc::new(parse(text).map_err(|e| {
                    refused(format!("The query does not parse: {e}"))
                })?))
            }
        };
        let items = sources::wanted(self, &tail.scope, &tail.named_files)?;
        let (id, stop) = self.logs_start()?;
        let (app, watcher) = (self.clone(), self.watch_hidden(&stop));
        let job = tail::Job {
            app: self.clone(),
            query,
            stop,
            sink,
        };
        self.rt.spawn(async move {
            tail::run(job, items).await;
            watcher.abort();
            app.logs_end(id);
        });
        Ok(LogRunId(id))
    }

    /// Stops a search or tail. Its last event follows once every remote
    /// reader is ended (at most [`tail::TAIL_STOP_BOUND`] for a tail).
    pub fn monitoring_logs_stop(self: &Arc<Self>, id: LogRunId) -> CmdResult<()> {
        let runs = self.monitor.service.logs.runs.lock().unwrap();
        if let Some(stop) = runs.get(&id.0) {
            stop.send_replace(true);
        }
        Ok(())
    }

    /// Turns `stop` when the section leaves the screen, until aborted.
    pub(super) fn watch_hidden(self: &Arc<Self>, stop: &Arc<watch::Sender<bool>>) -> AbortHandle {
        let shown = self.monitor.service.scheduler(self).shown();
        self.rt
            .spawn(stop_when_hidden(shown, stop.clone()))
            .abort_handle()
    }

    /// Registers a run with its stop switch; refused while the section is
    /// off screen.
    pub(super) fn logs_start(self: &Arc<Self>) -> CmdResult<(u64, Arc<watch::Sender<bool>>)> {
        if !self.monitor.service.scheduler(self).is_visible() {
            return Err(CoreError::new(ErrorCode::Conflict, NOT_ON_SCREEN));
        }
        let state = &self.monitor.service.logs;
        let mut runs = state.runs.lock().unwrap();
        if runs.len() >= MAX_RUNS {
            return Err(refused(format!(
                "At most {MAX_RUNS} searches and tails run at once"
            )));
        }
        let id = state.next.fetch_add(1, Ordering::SeqCst) + 1;
        let stop = Arc::new(watch::channel(false).0);
        runs.insert(id, stop.clone());
        Ok((id, stop))
    }

    pub(super) fn logs_end(&self, id: u64) {
        let state = &self.monitor.service.logs;
        state.runs.lock().unwrap().remove(&id);
    }
}

/// Turns `stop` when the section leaves the screen.
async fn stop_when_hidden(mut shown: watch::Receiver<bool>, stop: Arc<watch::Sender<bool>>) {
    if shown.wait_for(|visible| !*visible).await.is_ok() {
        stop.send_replace(true);
    }
}
