//! What the Access tab draws: totals, quantiles, the chart series and the
//! top tables of one [`AccessAggregate`](super::AccessAggregate).

use serde::{Deserialize, Serialize};

use super::classify::AgentClass;
use super::{AccessFormat, NGINX_TIMED_ACCESS_LOG, NGINX_TIMED_LOG_FORMAT};
use crate::logline::Timestamp;

/// The numbers of one time range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccessReport {
    pub start: Timestamp,
    pub end: Timestamp,
    pub bucket_secs: u32,
    /// Formats of the entries counted, in the order of [`AccessFormat`].
    pub formats: Vec<AccessFormat>,
    /// Entries in the range, malformed requests included.
    pub requests: u64,
    /// Requests whose request line was missing or garbage.
    pub malformed_requests: u64,
    /// Lines that did not read in the log's format; no request.
    pub unreadable_lines: u64,
    /// Entries read but outside the range.
    pub outside_range: u64,
    pub status_classes: StatusClasses,
    /// 5xx responses per 100 requests; `None` without requests.
    pub server_error_percent: Option<f64>,
    pub requests_per_minute: f64,
    pub bytes_sent: u64,
    /// `None` when no request in the range logged a response time.
    pub response_time: Option<ResponseTimes>,
    /// Set when there were requests but none logged a response time.
    pub response_time_hint: Option<ResponseTimeHint>,
    /// One point per bucket from `start`, zeros where nothing came.
    pub series: Vec<SeriesPoint>,
    /// Normalised paths by requests.
    pub top_paths: TopList,
    /// Normalised paths by mean response time; `None` without times.
    pub slowest_paths: Option<TopList>,
    /// Client addresses by requests.
    pub top_clients: TopList,
    /// Client addresses by requests answered 400 to 599; `count` is those.
    pub error_clients: TopList,
    /// Every status seen, by count, then by code.
    pub status_codes: Vec<(u16, u64)>,
    pub user_agents: AgentClasses,
}

/// Requests per class of status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StatusClasses {
    /// 100 to 199, `101 Switching Protocols` (WebSocket) among them.
    pub informational: u64,
    pub success: u64,
    pub redirection: u64,
    /// 400 to 499, nginx's 499 (client closed the connection) among them.
    pub client_error: u64,
    pub server_error: u64,
    /// Below 100 or above 599, such as Caddy's 0 for an aborted request.
    pub other: u64,
}

impl StatusClasses {
    pub(super) fn add(&mut self, status: u16) {
        let class = match status {
            100..=199 => &mut self.informational,
            200..=299 => &mut self.success,
            300..=399 => &mut self.redirection,
            400..=499 => &mut self.client_error,
            500..=599 => &mut self.server_error,
            _ => &mut self.other,
        };
        *class += 1;
    }

    pub(super) fn merge(&mut self, other: &StatusClasses) {
        self.informational += other.informational;
        self.success += other.success;
        self.redirection += other.redirection;
        self.client_error += other.client_error;
        self.server_error += other.server_error;
        self.other += other.other;
    }
}

/// Response-time quantiles over the requests that logged one. Each is
/// within 1.6 % of the true value (see the histogram's docs), never above
/// the maximum, which is exact; so is the mean.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ResponseTimes {
    /// Requests the quantiles are taken over.
    pub timed_requests: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    pub mean_ms: f64,
}

/// What the UI offers when the log has no response times.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseTimeHint {
    /// nginx: switch to this `log_format` and `access_log`.
    NginxLogFormat {
        log_format: String,
        access_log: String,
    },
    /// Caddy logs `duration` on every access entry by itself; when it is
    /// missing, a filter of the `log` directive took it out.
    CaddyLogsDuration,
}

impl ResponseTimeHint {
    pub(super) fn nginx() -> ResponseTimeHint {
        ResponseTimeHint::NginxLogFormat {
            log_format: NGINX_TIMED_LOG_FORMAT.to_string(),
            access_log: NGINX_TIMED_ACCESS_LOG.to_string(),
        }
    }
}

/// One chart bucket. Quantiles come from a coarser histogram than the
/// totals and are within 6.3 %.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SeriesPoint {
    pub start: Timestamp,
    pub requests: u64,
    pub status_classes: StatusClasses,
    pub bytes_sent: u64,
    pub timed_requests: u64,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub max_ms: Option<f64>,
}

/// The first rows of a top table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopList {
    pub rows: Vec<TopRow>,
    /// Requests of the keys not listed: the table's total less the counts
    /// of the rows, so rows plus `other` make the total.
    pub other: u64,
    /// Every count is exact; when not, each row carries its error.
    pub exact: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopRow {
    pub key: String,
    /// An upper bound; the true count is at least `count - count_error`.
    pub count: u64,
    pub count_error: u64,
    /// Requests answered 400 to 499, then 500 to 599.
    pub client_errors: u64,
    pub server_errors: u64,
    /// Over the requests of this key that logged a time.
    pub mean_ms: Option<f64>,
    pub max_ms: Option<f64>,
}

/// Requests per coarse class of user agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgentClasses {
    pub browser: u64,
    pub bot: u64,
    pub tool: u64,
    pub other: u64,
    pub missing: u64,
}

impl AgentClasses {
    pub(super) fn add(&mut self, class: AgentClass) {
        let count = match class {
            AgentClass::Browser => &mut self.browser,
            AgentClass::Bot => &mut self.bot,
            AgentClass::Tool => &mut self.tool,
            AgentClass::Other => &mut self.other,
            AgentClass::Missing => &mut self.missing,
        };
        *count += 1;
    }

    pub(super) fn merge(&mut self, other: &AgentClasses) {
        self.browser += other.browser;
        self.bot += other.bot;
        self.tool += other.tool;
        self.other += other.other;
        self.missing += other.missing;
    }
}
