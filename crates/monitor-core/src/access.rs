//! Access analytics from web server logs (MON-IMPL-19).
//!
//! Lines of an nginx or Caddy access log become one typed [`AccessEntry`],
//! and an [`AccessAggregate`] sums them over a
//! [`TimeRange`](crate::logquery::TimeRange) in memory that
//! does not grow with the log. Nothing here does I/O or reads a clock: the
//! agent feeds the lines of a file it follows, the desktop the lines of a
//! bounded read over SSH, both through an [`AccessReader`].
//!
//! # Formats
//!
//! From the nginx `ngx_http_log_module` and Caddy `log` documentation:
//!
//! - [`AccessFormat::NginxCombined`]: nginx's predefined `combined`, which
//!   is the default (`$remote_addr - $remote_user [$time_local] "$request"
//!   $status $body_bytes_sent "$http_referer" "$http_user_agent"`). The
//!   common log format (without the last two fields) and extra fields after
//!   them are read too; extra fields are ignored.
//! - [`AccessFormat::NginxTimed`]: `combined` followed by the fields of
//!   [`NGINX_TIMED_LOG_FORMAT`], the line the setup offers to switch
//!   response times on. It stays a `combined` line for every other reader.
//! - [`AccessFormat::NginxJson`]: one JSON object per line with the field
//!   names of [`NGINX_JSON_LOG_FORMAT`] (`escape=json`).
//! - [`AccessFormat::CaddyJson`]: Caddy's structured access log, with the
//!   `request` object, `status`, `size`, `duration` (seconds, or a Go
//!   duration string) and `ts` (float seconds, or an RFC 3339 or
//!   `common_log` string). Lines of other Caddy loggers are skipped.
//!
//! [`detect_format`] picks the format from the first lines, and says
//! [`AccessFormat::Unknown`] when none fits.
//!
//! # Hostile input
//!
//! Raw lines are cut at the [`LineSplitter`](crate::logline::LineSplitter)
//! limit, every kept field at its own cap, invalid UTF-8 becomes U+FFFD, and
//! no input makes a parser panic. A line whose fields read but whose request
//! line is not `METHOD target [HTTP/x]` (a TLS hello sent to a plain port,
//! `\x16\x03\x01...`) is a request with [`AccessEntry::request`] `None`: it
//! got a status and counts as a request and as malformed. A line that does
//! not read at all is unreadable and is no request. Query strings are
//! dropped from paths and referrers, because they carry tokens.

mod aggregate;
mod classify;
mod detect;
mod json;
mod latency;
mod report;
mod request;
mod signals;
mod text;
mod topk;

pub use aggregate::{AccessAggregate, AggregateError, MAX_SERIES_BUCKETS};
pub use classify::{normalize_path, AgentClass};
pub use detect::{detect_format, parse_line, AccessReader, DETECT_LINES};
pub use report::{
    AccessReport, AgentClasses, ResponseTimeHint, ResponseTimes, SeriesPoint, StatusClasses,
    TopList, TopRow,
};
pub use signals::{
    requests_per_minute, server_error_percent, slowest_response_ms, AccessSignals,
    SIGNAL_REQUESTS_PER_MINUTE, SIGNAL_SERVER_ERROR_PERCENT, SIGNAL_SLOWEST_RESPONSE_MS,
};
pub use topk::TOP_CAPACITY;

use serde::{Deserialize, Serialize};

use crate::logline::Timestamp;

/// The `log_format` the setup offers when an nginx log has no response
/// times: `combined`, then the request time, the upstream time and the
/// host, so other readers of `combined` still read it. Used with
/// `access_log /var/log/nginx/access.log senvakara;`.
pub const NGINX_TIMED_LOG_FORMAT: &str = "log_format senvakara \
'$remote_addr - $remote_user [$time_local] \"$request\" $status \
$body_bytes_sent \"$http_referer\" \"$http_user_agent\" \
rt=$request_time urt=\"$upstream_response_time\" host=\"$host\"';";

/// The `access_log` line that goes with [`NGINX_TIMED_LOG_FORMAT`].
pub const NGINX_TIMED_ACCESS_LOG: &str = "access_log /var/log/nginx/access.log senvakara;";

/// The JSON `log_format` whose field names [`AccessFormat::NginxJson`]
/// reads. Numbers nginx always prints are bare; the upstream time, which
/// may be `-` or a list, is a string.
pub const NGINX_JSON_LOG_FORMAT: &str = "log_format senvakara_json escape=json \
'{\"time\":\"$time_iso8601\",\"remote_addr\":\"$remote_addr\",\
\"remote_user\":\"$remote_user\",\"request\":\"$request\",\"status\":$status,\
\"body_bytes_sent\":$body_bytes_sent,\"http_referer\":\"$http_referer\",\
\"http_user_agent\":\"$http_user_agent\",\"host\":\"$host\",\
\"request_time\":$request_time,\
\"upstream_response_time\":\"$upstream_response_time\"}';";

/// Longest method kept, in bytes; a longer one makes the request malformed.
pub const MAX_METHOD_BYTES: usize = 24;
/// Longest path kept, in bytes of UTF-8.
pub const MAX_PATH_BYTES: usize = 2048;
/// Longest client address, referrer, user agent and host kept, in bytes.
pub const MAX_CLIENT_BYTES: usize = 64;
pub const MAX_REFERRER_BYTES: usize = 1024;
pub const MAX_USER_AGENT_BYTES: usize = 512;
pub const MAX_HOST_BYTES: usize = 256;

/// One request of an access log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccessEntry {
    pub format: AccessFormat,
    /// When the server wrote the line, at the end of the request.
    pub time: Timestamp,
    /// `None` when the request line was missing or garbage.
    pub request: Option<Request>,
    /// Status sent; nginx's own 499 means the client closed first.
    pub status: u16,
    /// Body bytes sent, as the server logged them.
    pub bytes_sent: Option<u64>,
    /// Client address as logged (`$remote_addr`, Caddy's `client_ip`).
    pub client: String,
    /// Referrer without its query string, `None` when not sent.
    pub referrer: Option<String>,
    pub user_agent: Option<String>,
    /// Host or site, when the format logs it.
    pub host: Option<String>,
    /// Time from the first byte read to the last byte sent, when logged.
    pub request_time_ms: Option<f64>,
    /// Time spent waiting for upstream servers, summed when nginx tried
    /// several, when logged.
    pub upstream_time_ms: Option<f64>,
}

/// A request line that read as `METHOD target [protocol]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub method: String,
    /// Path without query string or fragment; for an absolute target, the
    /// path after the authority; for `CONNECT`, the authority.
    pub path: String,
    /// The target had a query string, which is not kept.
    pub has_query: bool,
    /// `HTTP/1.1`, `HTTP/2.0`; `None` for an HTTP/0.9 line.
    pub protocol: Option<String>,
}

/// Format of an access log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessFormat {
    /// No known format fits the first lines.
    #[default]
    Unknown,
    NginxCombined,
    NginxTimed,
    NginxJson,
    CaddyJson,
}

impl AccessFormat {
    /// Whether lines of this format carry a response time.
    pub fn logs_response_time(self) -> bool {
        matches!(
            self,
            AccessFormat::NginxTimed | AccessFormat::NginxJson | AccessFormat::CaddyJson
        )
    }
}

/// Why a line gave no [`AccessEntry`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccessLineError {
    /// An empty line, or a line of another Caddy logger: not counted.
    #[error("the line is not an access log entry")]
    NotAccess,
    /// The line does not read in the format: counted as unreadable.
    #[error("the line does not read as {0:?}")]
    Unreadable(AccessFormat),
}

#[cfg(test)]
mod tests;
