//! Signals for alert rules and the All apps table, read over a window of
//! an [`AccessAggregate`]. A window is cut to the chart buckets that start
//! inside it, so pick a window of whole buckets for exact figures.

use serde::{Deserialize, Serialize};

use super::aggregate::{percent, AccessAggregate};
use crate::logline::Timestamp;
use crate::logquery::TimeRange;

/// Requests per minute over the window.
pub const SIGNAL_REQUESTS_PER_MINUTE: &str = "access.requests_per_minute";
/// 5xx responses per 100 requests; the default rule's signal.
pub const SIGNAL_SERVER_ERROR_PERCENT: &str = "access.server_error_percent";
/// The slowest response time in the window, in milliseconds.
pub const SIGNAL_SLOWEST_RESPONSE_MS: &str = "access.slowest_response_ms";

/// The three signals of one window together.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AccessSignals {
    /// The window as used: the whole buckets that start inside it.
    pub start: Timestamp,
    pub end: Timestamp,
    pub requests: u64,
    pub requests_per_minute: f64,
    /// `None` without requests: no data, not zero.
    pub server_error_percent: Option<f64>,
    /// `None` when the log has no response times.
    pub slowest_response_ms: Option<f64>,
}

impl AccessSignals {
    /// The signals of `window`; `None` when no bucket of the aggregate
    /// starts inside it.
    pub fn read(aggregate: &AccessAggregate, window: TimeRange) -> Option<AccessSignals> {
        let sums = aggregate.window(window)?;
        let minutes = AccessAggregate::span_secs(sums.range) / 60.0;
        Some(AccessSignals {
            start: sums.range.start,
            end: sums.range.end,
            requests: sums.requests,
            requests_per_minute: sums.requests as f64 / minutes,
            server_error_percent: percent(sums.server_errors, sums.requests),
            slowest_response_ms: sums.slowest_ms,
        })
    }
}

/// [`SIGNAL_REQUESTS_PER_MINUTE`]; `None` when no bucket starts in the
/// window.
pub fn requests_per_minute(aggregate: &AccessAggregate, window: TimeRange) -> Option<f64> {
    AccessSignals::read(aggregate, window).map(|signals| signals.requests_per_minute)
}

/// [`SIGNAL_SERVER_ERROR_PERCENT`]; `None` without requests in the window.
pub fn server_error_percent(aggregate: &AccessAggregate, window: TimeRange) -> Option<f64> {
    AccessSignals::read(aggregate, window).and_then(|signals| signals.server_error_percent)
}

/// [`SIGNAL_SLOWEST_RESPONSE_MS`]; `None` when no request in the window
/// logged a response time.
pub fn slowest_response_ms(aggregate: &AccessAggregate, window: TimeRange) -> Option<f64> {
    AccessSignals::read(aggregate, window).and_then(|signals| signals.slowest_response_ms)
}
