//! Access analytics of web server sites (MON-IMPL-19), read agentless: a
//! bounded window of each site's access log, its format detected, its
//! entries aggregated in monitor-core's `access` module.
//!
//! - nginx sites read `/var/log/nginx/access.log`, Caddy sites
//!   `/var/log/caddy/access.log`, plus files the user names. One log
//!   shared by several sites is read once and counted once.
//! - The newest 16 MiB of a log are read. When that was the whole file and
//!   its first entry is after the range's start, the previous rotation
//!   (`access.log.1`) is read too, if it is plain text. Older rotations are
//!   gzip files and are not read agentless.
//! - Only counts and outcomes reach the application log.

mod read;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use senvakara_core::{CoreError, ErrorCode};
use senvakara_monitor_core::access::{
    AccessAggregate, AccessReport, AccessSignals, ResponseTimeHint,
};
use senvakara_monitor_core::logline::Timestamp;
use senvakara_monitor_core::logquery::TimeRange;
use senvakara_monitor_core::scan::{Locator, SiteServer};
use serde::Serialize;

use super::collect;
use super::logs::sources::check_path;
use super::logs::{now, LogScope, NamedFile, NotReadable};
use crate::state::{db_err, CmdResult};
use crate::App;

pub use read::{Rotation, ACCESS_TIMEOUT, ACCESS_WINDOW_BYTES, SIGNALS_WINDOW_BYTES};

/// Rows of each top list.
pub const TOP_ROWS: usize = 20;
/// The span the signals cover, before now.
pub const SIGNALS_SPAN_SECS: i64 = 300;
/// Chart bucket widths tried in order; the first that gives at most 1 440
/// buckets is taken.
const BUCKET_SECS: [u32; 8] = [60, 300, 900, 1_800, 3_600, 10_800, 21_600, 86_400];

const NGINX_ACCESS_LOG: &str = "/var/log/nginx/access.log";
const CADDY_ACCESS_LOG: &str = "/var/log/caddy/access.log";

/// One access log of the call.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AccessLogView {
    pub host_id: String,
    pub path: String,
    /// The components it was read for.
    pub component_ids: Vec<String>,
    pub bytes_read: u64,
    /// Where the window started; above 0, older bytes were not read.
    pub window_start: u64,
    pub rotation: Rotation,
    pub report: Option<AccessReport>,
    pub not_readable: Option<NotReadable>,
    pub reason: Option<String>,
}

/// What `monitoring_access` gives.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AccessView {
    /// Every log read, merged; `None` when none could be read.
    pub report: Option<AccessReport>,
    pub logs: Vec<AccessLogView>,
    /// A sentence when no response time is logged.
    pub hint: Option<String>,
    pub notes: Vec<String>,
}

/// The signals of an app for the All apps table.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AccessSignalsView {
    pub app_id: String,
    pub signals: Option<AccessSignals>,
    /// Why there are none.
    pub reason: Option<String>,
    /// Unix seconds of the read.
    pub read_at: i64,
}

/// Signals kept per app for one scheduler interval.
#[derive(Default)]
pub struct State {
    signals: Mutex<HashMap<String, (Instant, AccessSignalsView)>>,
}

/// The sentence of a response time hint.
pub fn hint_sentence(hint: &ResponseTimeHint) -> String {
    match hint {
        ResponseTimeHint::NginxLogFormat {
            log_format,
            access_log,
        } => format!(
            "No response time is logged. Add to nginx's http block: {log_format} \
             and use it: {access_log}"
        ),
        ResponseTimeHint::CaddyLogsDuration => {
            "No response time is logged: a filter of Caddy's log directive takes `duration` out"
                .into()
        }
    }
}

/// The range widened to whole buckets of the first width that fits.
fn bucketed(start: i64, end: i64) -> Option<(TimeRange, u32)> {
    if end <= start {
        return None;
    }
    for bucket in BUCKET_SECS {
        let b = i64::from(bucket);
        let (s, e) = (start.div_euclid(b) * b, (end + b - 1).div_euclid(b) * b);
        if (e - s) / b <= senvakara_monitor_core::access::MAX_SERIES_BUCKETS as i64 {
            let range =
                TimeRange::new(Timestamp::from_unix_secs(s)?, Timestamp::from_unix_secs(e)?)?;
            return Some((range, bucket));
        }
    }
    None
}

/// Component ids by (host id, log path).
type SiteLogs = BTreeMap<(String, String), Vec<String>>;

/// The access logs of `scope` by host and path, with the components each
/// was read for, and the components that refused a named path.
fn access_logs(
    app: &App,
    scope: &LogScope,
    named: &[NamedFile],
) -> CmdResult<(SiteLogs, Vec<String>)> {
    let components = {
        let db = app.state.db.lock().unwrap();
        match scope {
            LogScope::App { app_id } => db.list_components(app_id),
            LogScope::Component { component_id } => db.get_component(component_id).map(|c| vec![c]),
        }
        .map_err(|e| db_err("monitoring", e))?
    };
    let named = &super::logs::named::with_stored(app, &[super::logs::named::ACCESS], named);
    let mut logs = SiteLogs::new();
    let mut refused = Vec::new();
    for component in &components {
        let Some((host, locator)) = collect::locator(component) else {
            continue;
        };
        let default = match locator {
            Locator::Site {
                server: SiteServer::Nginx,
                ..
            } => Some(NGINX_ACCESS_LOG),
            Locator::Site {
                server: SiteServer::Caddy,
                ..
            } => Some(CADDY_ACCESS_LOG),
            _ => None,
        };
        let own = named.iter().filter(|f| f.component_id == component.id);
        let mut paths: Vec<String> = default.map(str::to_string).into_iter().collect();
        for file in own {
            match check_path(&file.path) {
                Ok(()) => paths.push(file.path.clone()),
                Err(message) => refused.push(format!("{}: {message}", file.path)),
            }
        }
        for path in paths {
            let ids = logs.entry((host.clone(), path)).or_default();
            ids.push(component.id.clone());
        }
    }
    Ok((logs, refused))
}

impl App {
    /// Requests, status codes, response times and top lists of the sites
    /// of `scope` over `[start, end)` (Unix seconds, widened to whole chart
    /// buckets). One exec per log (two when the previous rotation is
    /// needed); a host that would need the user is skipped, never
    /// prompted.
    pub async fn monitoring_access(
        self: &Arc<Self>,
        scope: LogScope,
        start: i64,
        end: i64,
        named_files: Vec<NamedFile>,
    ) -> CmdResult<AccessView> {
        let (range, bucket) = bucketed(start, end).ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidInput,
                "The time range must end after it starts",
            )
        })?;
        let (logs, refused) = access_logs(self, &scope, &named_files)?;
        let (id, stop) = self.logs_start()?;
        let watcher = self.watch_hidden(&stop);
        let app = self.clone();
        let cancel = stop.subscribe();
        let result = self
            .run(async move {
                let mut views = Vec::new();
                let mut total: Option<AccessAggregate> = None;
                for ((host_id, path), ids) in &logs {
                    let (view, agg) =
                        read::read_site(&app, host_id, path, range, bucket, cancel.clone()).await;
                    let mut view = view;
                    view.component_ids = ids.clone();
                    if let Some(agg) = agg {
                        view.report = Some(agg.report(TOP_ROWS));
                        match &mut total {
                            Some(t) => t
                                .merge(&agg)
                                .map_err(|e| CoreError::internal(e.to_string()))?,
                            None => total = Some(agg),
                        }
                    }
                    views.push(view);
                }
                let report = total.map(|t| t.report(TOP_ROWS));
                let mut notes: Vec<String> = refused
                    .iter()
                    .map(|r| format!("Refused before any read: {r}"))
                    .collect();
                notes.extend(read::notes(&views, &logs));
                Ok(AccessView {
                    hint: report
                        .as_ref()
                        .and_then(|r| r.response_time_hint.as_ref())
                        .map(hint_sentence),
                    report,
                    logs: views,
                    notes,
                })
            })
            .await;
        watcher.abort();
        self.logs_end(id);
        result
    }

    /// Requests per minute, server error percent and slowest response of
    /// the last 5 minutes of `app_id`'s sites, for the All apps table.
    /// Kept for one scheduler interval: a call within it reads nothing.
    pub async fn monitoring_access_signals(
        self: &Arc<Self>,
        app_id: String,
    ) -> CmdResult<AccessSignalsView> {
        let interval = self.monitor.service.budget(self).interval;
        if let Some((at, view)) = self
            .monitor
            .service
            .access
            .signals
            .lock()
            .unwrap()
            .get(&app_id)
        {
            if at.elapsed() < interval {
                return Ok(view.clone());
            }
        }
        let scope = LogScope::App {
            app_id: app_id.clone(),
        };
        let (logs, _) = access_logs(self, &scope, &[])?;
        let now_secs = now().unix_secs_floor();
        let (range, bucket) = bucketed(now_secs - SIGNALS_SPAN_SECS, now_secs)
            .ok_or_else(|| CoreError::internal("no signal range"))?;
        let window = TimeRange::new(
            Timestamp::from_unix_secs(now_secs - SIGNALS_SPAN_SECS).unwrap_or(range.start),
            Timestamp::from_unix_secs(now_secs).unwrap_or(range.end),
        )
        .unwrap_or(range);
        let (id, stop) = self.logs_start()?;
        let watcher = self.watch_hidden(&stop);
        let app = self.clone();
        let cancel = stop.subscribe();
        let read_app = app_id.clone();
        let result = self
            .run(async move {
                let mut total: Option<AccessAggregate> = None;
                let mut reason =
                    (logs.is_empty()).then(|| "No site with an access log".to_string());
                for (host_id, path) in logs.keys() {
                    let agg =
                        read::read_signals(&app, host_id, path, range, bucket, cancel.clone())
                            .await;
                    match (agg, &mut total) {
                        (Ok(agg), Some(t)) => {
                            let _ = t.merge(&agg);
                        }
                        (Ok(agg), None) => total = Some(agg),
                        (Err(why), _) => reason = Some(why.sentence()),
                    }
                }
                let signals = total.as_ref().and_then(|t| AccessSignals::read(t, window));
                Ok(AccessSignalsView {
                    app_id: read_app,
                    reason: if signals.is_some() { None } else { reason },
                    signals,
                    read_at: now_secs,
                })
            })
            .await;
        watcher.abort();
        self.logs_end(id);
        let view = result?;
        let mut cache = self.monitor.service.access.signals.lock().unwrap();
        cache.insert(app_id, (Instant::now(), view.clone()));
        Ok(view)
    }
}
