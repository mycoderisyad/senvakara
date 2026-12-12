//! Params and answers of the uptime methods of the hub (MON-IMPL-42 to 45,
//! `docs/API.md` §13).
//!
//! The desktop owns the check definitions and pushes the whole set with a
//! version ([`ChecksPut`]); the hub runs them and answers status, results,
//! incidents and uptime percentages. Times are Unix milliseconds.

use std::fmt;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::protocol::{Redacted, WriteAuth};
use crate::uptime::{Availability, CheckResult, MaintenanceWindow, Status, StatusWindow};

/// Most checks one hub runs.
pub const MAX_CHECKS: usize = 500;

/// Most incidents one `hub.incidents` answer carries.
pub const MAX_INCIDENTS_PER_PAGE: u32 = 500;

/// One uptime check as the desktop defines it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckSpec {
    /// Stable id chosen by the desktop: 1 to 64 of `A-Z a-z 0-9 - _`.
    pub id: String,
    /// What the user calls it; plain text.
    #[serde(default)]
    pub name: String,
    /// Seconds between two runs (20 to 86,400). Ignored by heartbeats,
    /// which are judged every minute.
    #[serde(default = "default_interval")]
    pub interval_secs: u32,
    /// Seconds one run may take (1 to 60, below the interval).
    #[serde(default = "default_timeout")]
    pub timeout_secs: u32,
    /// How many failures out of how many checks mean down.
    #[serde(default)]
    pub window: StatusWindow,
    /// The user allowed loopback, private, link-local and the hub's own
    /// addresses for this check. Off unless the user set it.
    #[serde(default)]
    pub allow_private: bool,
    pub target: Target,
    /// The user paused the check: the hub neither runs nor judges it and
    /// gives no signal for it until it is resumed; its state and history
    /// stay. Sent only when set. A hub older than the flag ignores it and
    /// answers without it, which is how the desktop tells.
    #[serde(default, skip_serializing_if = "is_false")]
    pub paused: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_interval() -> u32 {
    60
}

fn default_timeout() -> u32 {
    10
}

/// What a check looks at. Its `Debug` never prints a heartbeat's token.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Target {
    /// An HTTP or HTTPS address.
    Http(HttpTarget),
    /// A TCP port that must accept a connection.
    Tcp { host: String, port: u16 },
    /// A name that must resolve, optionally to one address.
    Dns {
        name: String,
        #[serde(default)]
        expect: Option<IpAddr>,
    },
    /// Days until the TLS certificate of `host:port` expires.
    Certificate {
        host: String,
        #[serde(default = "default_tls_port")]
        port: u16,
        /// Down when fewer days than this are left (0 to 365).
        #[serde(default = "default_warn_days")]
        warn_days: u32,
    },
    /// One ICMP echo, where the hub allows unprivileged ping.
    Ping { host: String },
    /// A URL that a cron job or backup calls (`/hb/<token>`).
    Heartbeat {
        /// 32 to 128 of `A-Z a-z 0-9 - _`. Sent on `hub.checks.put`; the
        /// hub keeps only its SHA-256 and never sends it back. Leaving it
        /// out keeps the token the hub already has for this id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        /// Seconds between two expected calls (60 to 31 days).
        period_secs: u64,
        /// Extra seconds of silence allowed after the period.
        #[serde(default)]
        grace_secs: u64,
    },
}

fn default_tls_port() -> u16 {
    443
}

fn default_warn_days() -> u32 {
    14
}

impl Target {
    /// The kind as a word: `http`, `tcp`, `dns`, `certificate`, `ping`,
    /// `heartbeat`.
    pub fn kind(&self) -> &'static str {
        match self {
            Target::Http(_) => "http",
            Target::Tcp { .. } => "tcp",
            Target::Dns { .. } => "dns",
            Target::Certificate { .. } => "certificate",
            Target::Ping { .. } => "ping",
            Target::Heartbeat { .. } => "heartbeat",
        }
    }
}

impl fmt::Debug for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Target::Http(http) => f.debug_tuple("Http").field(http).finish(),
            Target::Tcp { host, port } => f
                .debug_struct("Tcp")
                .field("host", host)
                .field("port", port)
                .finish(),
            Target::Dns { name, expect } => f
                .debug_struct("Dns")
                .field("name", name)
                .field("expect", expect)
                .finish(),
            Target::Certificate {
                host,
                port,
                warn_days,
            } => f
                .debug_struct("Certificate")
                .field("host", host)
                .field("port", port)
                .field("warn_days", warn_days)
                .finish(),
            Target::Ping { host } => f.debug_struct("Ping").field("host", host).finish(),
            Target::Heartbeat {
                token,
                period_secs,
                grace_secs,
            } => f
                .debug_struct("Heartbeat")
                .field("token", &token.as_ref().map(|_| Redacted))
                .field("period_secs", period_secs)
                .field("grace_secs", grace_secs)
                .finish(),
        }
    }
}

/// An HTTP or HTTPS check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HttpTarget {
    /// `http://` or `https://`, without user and password.
    pub url: String,
    #[serde(default)]
    pub method: HttpMethod,
    /// Status codes that count as up: `"200"` or a range `"200-299"`.
    #[serde(default = "default_accepted")]
    pub accepted: Vec<String>,
    /// What the body must contain, if anything.
    #[serde(default)]
    pub body: Option<BodyMatch>,
    /// Follow up to 3 redirects to the same host. Off: a redirect is
    /// judged by its own status code.
    #[serde(default)]
    pub follow_redirects: bool,
    /// Bytes of the body read for the match (1,024 to 1,048,576).
    #[serde(default = "default_body_bytes")]
    pub max_body_bytes: u32,
}

fn default_accepted() -> Vec<String> {
    vec!["200-299".to_owned()]
}

fn default_body_bytes() -> u32 {
    64 * 1024
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    #[default]
    Get,
    Head,
}

/// What the body of an HTTP answer must contain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BodyMatch {
    /// The text appears as it is (case matters).
    Text { text: String },
    /// The regular expression matches somewhere.
    Regex { pattern: String },
    /// The JSON path exists (and is not `null` or `false`), or equals
    /// `equals` when that is given. Path grammar: `$`, then `.key` or
    /// `[index]` steps; a key is 1 to 64 of `A-Z a-z 0-9 - _`.
    Json {
        path: String,
        #[serde(default)]
        equals: Option<Value>,
    },
}

/// Params of `hub.checks.put`: the whole set replaces the previous one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChecksPut {
    pub auth: WriteAuth,
    /// Higher than the version the hub holds; a lower one is refused.
    pub version: u64,
    pub checks: Vec<CheckSpec>,
}

/// Answer to `hub.checks.put` and `hub.checks.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChecksList {
    pub version: u64,
    /// Heartbeats come back without their token.
    pub checks: Vec<CheckSpec>,
}

/// One check in the answer to `hub.status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckStatus {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub status: Status,
    /// The latest result, if the check ran.
    pub last: Option<CheckResult>,
    pub open_incident: Option<IncidentRow>,
    /// Days until the certificate expires, for certificate checks.
    pub days_left: Option<i64>,
    /// The check is paused ([`CheckSpec::paused`]); its status is the one
    /// it had when paused. Absent from a hub older than the flag.
    #[serde(default, skip_serializing_if = "is_false")]
    pub paused: bool,
}

/// Answer to `hub.status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusList {
    pub checks: Vec<CheckStatus>,
}

/// Which stored results `hub.results.read` returns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultsTier {
    /// Raw results when `from_ms` is within their retention, else hours.
    #[default]
    Auto,
    Raw,
    Hour,
}

/// Params of `hub.results.read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultsRead {
    pub check_id: String,
    pub from_ms: i64,
    pub to_ms: i64,
    #[serde(default)]
    pub tier: ResultsTier,
}

/// One CHUNK of `hub.results.read`: raw results or hourly roll-ups.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultsChunk {
    pub tier: ResultsTier,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<CheckResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hours: Vec<HourRow>,
}

/// One hour of one check, rolled up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HourRow {
    /// Start of the hour.
    pub hour_ms: i64,
    pub up: u32,
    pub down: u32,
    pub not_run: u32,
    pub response_min_ms: Option<u32>,
    pub response_max_ms: Option<u32>,
    pub response_mean_ms: Option<f64>,
    /// `uptime::availability` of the hour, from its raw results.
    pub availability: Availability,
}

/// Params of `hub.incidents`, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentsQuery {
    /// One check, or every check when absent.
    #[serde(default)]
    pub check_id: Option<String>,
    /// Only incidents with a smaller id (the previous page's last).
    #[serde(default)]
    pub before_id: Option<i64>,
    #[serde(default = "default_incident_limit")]
    pub limit: u32,
}

fn default_incident_limit() -> u32 {
    MAX_INCIDENTS_PER_PAGE
}

/// One incident as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentRow {
    pub id: i64,
    pub check_id: String,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub cause: String,
    pub failed_checks: u32,
}

/// Answer to `hub.incidents`. Ask again with `before_id` set to
/// `next_before_id` while it is present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentsPage {
    pub incidents: Vec<IncidentRow>,
    pub next_before_id: Option<i64>,
}

/// Params of `hub.availability`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailabilityQuery {
    pub check_id: String,
    pub from_ms: i64,
    pub to_ms: i64,
}

/// Answer to `hub.availability`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailabilityAnswer {
    /// `raw` when counted from stored results, `hour` when summed from
    /// hourly roll-ups (the range starts before raw retention).
    pub source: ResultsTier,
    /// The range counted; with `hour` it is rounded out to whole hours.
    pub from_ms: i64,
    pub to_ms: i64,
    pub counted: Availability,
    /// Up time over counted time, `None` when nothing was counted.
    pub percent: Option<f64>,
    /// Stored results (or hours) the number was computed from.
    pub rows: u64,
}

/// One maintenance window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceEntry {
    /// The check it mutes, or every check when absent.
    #[serde(default)]
    pub check_id: Option<String>,
    pub window: MaintenanceWindow,
    #[serde(default)]
    pub label: String,
}

/// Params of `hub.maintenance.put`: the list replaces the previous one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenancePut {
    pub auth: WriteAuth,
    pub windows: Vec<MaintenanceEntry>,
}

/// Answer to `hub.maintenance.put` and `hub.maintenance.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceList {
    pub windows: Vec<MaintenanceEntry>,
}
