//! Sums of access entries over a time range, in memory that does not grow
//! with the log.
//!
//! Bounded parts: the chart buckets (at most [`MAX_SERIES_BUCKETS`], each
//! about 100 bytes plus 2.2 KB once a timed request lands in it), one fine
//! response-time histogram (8 KB), three top tables of
//! [`TOP_CAPACITY`](super::TOP_CAPACITY) keys of at most 256 bytes, the
//! status codes (at most 1000) and five user-agent counters: a few MB at
//! the very worst, whatever the log's size.

use std::collections::BTreeMap;

use super::classify::{normalize_path, AgentClass};
use super::latency::{to_micros, Latency, COARSE, FINE};
use super::report::{
    AccessReport, AgentClasses, ResponseTimeHint, ResponseTimes, SeriesPoint, StatusClasses,
    TopList, TopRow,
};
use super::topk::{sort_by_count, KeyStats, Slot, TopCounter};
use super::{AccessEntry, AccessFormat};
use crate::logline::Timestamp;
use crate::logquery::TimeRange;

/// Most chart buckets of one aggregate: a day of minutes.
pub const MAX_SERIES_BUCKETS: usize = 1440;

const NANOS_PER_SEC: i64 = 1_000_000_000;
const FORMATS: [AccessFormat; 4] = [
    AccessFormat::NginxCombined,
    AccessFormat::NginxTimed,
    AccessFormat::NginxJson,
    AccessFormat::CaddyJson,
];

/// Why an aggregate could not be made or merged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AggregateError {
    #[error("the range is not a whole number of buckets of {0} s")]
    BucketMismatch(u32),
    #[error("the range needs {0} buckets, over the limit of {MAX_SERIES_BUCKETS}")]
    TooManyBuckets(u128),
    #[error("the ranges are neither equal nor adjacent")]
    NotAdjacent,
}

/// Counts of one bucket, or of the whole range.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Bucket {
    requests: u64,
    classes: StatusClasses,
    bytes_sent: u64,
    latency: Latency,
}

impl Bucket {
    fn new(sub_bits: u32) -> Bucket {
        Bucket {
            requests: 0,
            classes: StatusClasses::default(),
            bytes_sent: 0,
            latency: Latency::new(sub_bits),
        }
    }

    fn add(&mut self, entry: &AccessEntry) {
        self.requests += 1;
        self.classes.add(entry.status);
        self.bytes_sent = self
            .bytes_sent
            .saturating_add(entry.bytes_sent.unwrap_or(0));
        if let Some(micros) = entry.request_time_ms.and_then(to_micros) {
            self.latency.add(micros);
        }
    }

    fn merge(&mut self, other: &Bucket) {
        self.requests += other.requests;
        self.classes.merge(&other.classes);
        self.bytes_sent = self.bytes_sent.saturating_add(other.bytes_sent);
        self.latency.merge(&other.latency);
    }
}

/// Access statistics of one time range, fed entry by entry or chunk by
/// chunk through an [`AccessReader`](super::AccessReader), and merged with
/// the aggregate of the same range (another file of the site) or of an
/// adjacent one.
#[derive(Debug, Clone)]
pub struct AccessAggregate {
    range: TimeRange,
    bucket_secs: u32,
    total: Bucket,
    buckets: Vec<Bucket>,
    malformed: u64,
    unreadable: u64,
    outside: u64,
    formats: [bool; FORMATS.len()],
    status_codes: BTreeMap<u16, u64>,
    agents: AgentClasses,
    paths: TopCounter,
    path_requests: u64,
    clients: TopCounter,
    error_clients: TopCounter,
    error_requests: u64,
}

impl AccessAggregate {
    /// An empty aggregate over `range` with chart buckets of `bucket_secs`
    /// seconds. Fails unless the range is a whole number of buckets, at
    /// most [`MAX_SERIES_BUCKETS`].
    pub fn new(range: TimeRange, bucket_secs: u32) -> Result<AccessAggregate, AggregateError> {
        let width = i128::from(bucket_secs) * i128::from(NANOS_PER_SEC);
        let span = i128::from(range.end.unix_nanos()) - i128::from(range.start.unix_nanos());
        if width == 0 || span <= 0 || span % width != 0 {
            return Err(AggregateError::BucketMismatch(bucket_secs));
        }
        let count = (span / width) as u128;
        if count > MAX_SERIES_BUCKETS as u128 {
            return Err(AggregateError::TooManyBuckets(count));
        }
        Ok(AccessAggregate {
            range,
            bucket_secs,
            total: Bucket::new(FINE),
            buckets: vec![Bucket::new(COARSE); count as usize],
            malformed: 0,
            unreadable: 0,
            outside: 0,
            formats: [false; FORMATS.len()],
            status_codes: BTreeMap::new(),
            agents: AgentClasses::default(),
            paths: TopCounter::default(),
            path_requests: 0,
            clients: TopCounter::default(),
            error_clients: TopCounter::default(),
            error_requests: 0,
        })
    }

    pub fn range(&self) -> TimeRange {
        self.range
    }

    pub fn bucket_secs(&self) -> u32 {
        self.bucket_secs
    }

    /// Counts one entry; one outside the range is counted as such only.
    pub fn add(&mut self, entry: &AccessEntry) {
        if !self.range.contains(entry.time) {
            self.outside += 1;
            return;
        }
        let offset =
            i128::from(entry.time.unix_nanos()) - i128::from(self.range.start.unix_nanos());
        let width = i128::from(self.bucket_secs) * i128::from(NANOS_PER_SEC);
        let index = ((offset / width) as usize).min(self.buckets.len() - 1);
        self.buckets[index].add(entry);
        self.total.add(entry);
        if let Some(at) = FORMATS.iter().position(|format| *format == entry.format) {
            self.formats[at] = true;
        }
        *self.status_codes.entry(entry.status).or_insert(0) += 1;
        self.agents.add(AgentClass::of(entry.user_agent.as_deref()));
        let stats = KeyStats::of(entry.status, entry.request_time_ms);
        match &entry.request {
            Some(request) => {
                self.paths.add(&normalize_path(&request.path), &stats);
                self.path_requests += 1;
            }
            None => self.malformed += 1,
        }
        self.clients.add(&entry.client, &stats);
        if (400..600).contains(&entry.status) {
            self.error_clients.add(&entry.client, &stats);
            self.error_requests += 1;
        }
    }

    /// Counts a line that did not read.
    pub fn add_unreadable(&mut self) {
        self.unreadable += 1;
    }

    /// Adds the aggregate of the same range, or of the range just before
    /// or just after this one with the same bucket width; the range then
    /// covers both. Fails, changing nothing, for any other range or when
    /// the buckets would exceed [`MAX_SERIES_BUCKETS`].
    pub fn merge(&mut self, other: &AccessAggregate) -> Result<(), AggregateError> {
        if other.bucket_secs != self.bucket_secs {
            return Err(AggregateError::BucketMismatch(other.bucket_secs));
        }
        let joined = self.buckets.len() + other.buckets.len();
        if other.range == self.range {
            for (mine, theirs) in self.buckets.iter_mut().zip(&other.buckets) {
                mine.merge(theirs);
            }
        } else if other.range.start == self.range.end || other.range.end == self.range.start {
            if joined > MAX_SERIES_BUCKETS {
                return Err(AggregateError::TooManyBuckets(joined as u128));
            }
            if other.range.start == self.range.end {
                self.buckets.extend(other.buckets.iter().cloned());
                self.range.end = other.range.end;
            } else {
                let mut buckets = other.buckets.clone();
                buckets.append(&mut self.buckets);
                self.buckets = buckets;
                self.range.start = other.range.start;
            }
        } else {
            return Err(AggregateError::NotAdjacent);
        }
        self.total.merge(&other.total);
        self.malformed += other.malformed;
        self.unreadable += other.unreadable;
        self.outside += other.outside;
        for (mine, theirs) in self.formats.iter_mut().zip(other.formats) {
            *mine |= theirs;
        }
        for (status, count) in &other.status_codes {
            *self.status_codes.entry(*status).or_insert(0) += count;
        }
        self.agents.merge(&other.agents);
        self.paths.merge(&other.paths);
        self.path_requests += other.path_requests;
        self.clients.merge(&other.clients);
        self.error_clients.merge(&other.error_clients);
        self.error_requests += other.error_requests;
        Ok(())
    }

    /// The report with at most `rows` rows per top table.
    pub fn report(&self, rows: usize) -> AccessReport {
        let requests = self.total.requests;
        let minutes = Self::span_secs(self.range) / 60.0;
        let timed = self.total.latency.count() > 0;
        AccessReport {
            start: self.range.start,
            end: self.range.end,
            bucket_secs: self.bucket_secs,
            formats: FORMATS
                .iter()
                .zip(self.formats)
                .filter_map(|(format, seen)| seen.then_some(*format))
                .collect(),
            requests,
            malformed_requests: self.malformed,
            unreadable_lines: self.unreadable,
            outside_range: self.outside,
            status_classes: self.total.classes,
            server_error_percent: percent(self.total.classes.server_error, requests),
            requests_per_minute: requests as f64 / minutes,
            bytes_sent: self.total.bytes_sent,
            response_time: response_times(&self.total.latency),
            response_time_hint: (requests > 0 && !timed).then(|| self.hint()).flatten(),
            series: self.series(),
            top_paths: top_list(&self.paths, self.path_requests, rows),
            slowest_paths: timed.then(|| self.slowest_paths(rows)),
            top_clients: top_list(&self.clients, requests, rows),
            error_clients: top_list(&self.error_clients, self.error_requests, rows),
            status_codes: self.status_codes_by_count(),
            user_agents: self.agents,
        }
    }

    fn hint(&self) -> Option<ResponseTimeHint> {
        let seen = |format| {
            FORMATS
                .iter()
                .zip(self.formats)
                .any(|(f, s)| s && *f == format)
        };
        if [
            AccessFormat::NginxCombined,
            AccessFormat::NginxTimed,
            AccessFormat::NginxJson,
        ]
        .into_iter()
        .any(seen)
        {
            Some(ResponseTimeHint::nginx())
        } else if seen(AccessFormat::CaddyJson) {
            Some(ResponseTimeHint::CaddyLogsDuration)
        } else {
            None
        }
    }

    fn series(&self) -> Vec<SeriesPoint> {
        self.buckets
            .iter()
            .enumerate()
            .map(|(index, bucket)| SeriesPoint {
                start: self.bucket_start(index),
                requests: bucket.requests,
                status_classes: bucket.classes,
                bytes_sent: bucket.bytes_sent,
                timed_requests: bucket.latency.count(),
                p50_ms: bucket.latency.quantile_ms(0.50),
                p95_ms: bucket.latency.quantile_ms(0.95),
                p99_ms: bucket.latency.quantile_ms(0.99),
                max_ms: bucket.latency.max_ms(),
            })
            .collect()
    }

    fn slowest_paths(&self, rows: usize) -> TopList {
        let mut timed: Vec<&Slot> = self
            .paths
            .slots()
            .iter()
            .filter(|slot| slot.stats.timed > 0)
            .collect();
        let mean = |slot: &Slot| slot.stats.time_sum_us as f64 / slot.stats.timed as f64;
        timed.sort_by(|a, b| mean(b).total_cmp(&mean(a)).then_with(|| a.key.cmp(&b.key)));
        let chosen: Vec<Slot> = timed.into_iter().take(rows).cloned().collect();
        list(chosen, self.path_requests, self.paths.exact())
    }

    fn status_codes_by_count(&self) -> Vec<(u16, u64)> {
        let mut codes: Vec<(u16, u64)> = self.status_codes.iter().map(|(s, c)| (*s, *c)).collect();
        codes.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        codes
    }

    pub(super) fn bucket_start(&self, index: usize) -> Timestamp {
        let offset = i64::from(self.bucket_secs).saturating_mul(index as i64);
        self.range.start.saturating_add_secs(offset)
    }

    pub(super) fn span_secs(range: TimeRange) -> f64 {
        (range.end.unix_nanos() as f64 - range.start.unix_nanos() as f64) / 1e9
    }

    /// Sums of the buckets that start inside `window`, which is cut to
    /// those whole buckets; `None` when no bucket starts inside it.
    pub(super) fn window(&self, window: TimeRange) -> Option<WindowSums> {
        let mut sums: Option<WindowSums> = None;
        for (index, bucket) in self.buckets.iter().enumerate() {
            let start = self.bucket_start(index);
            if !window.contains(start) {
                continue;
            }
            let end = self.bucket_start(index + 1);
            let sums = sums.get_or_insert(WindowSums {
                range: TimeRange { start, end },
                requests: 0,
                server_errors: 0,
                slowest_ms: None,
            });
            sums.range.end = end;
            sums.requests += bucket.requests;
            sums.server_errors += bucket.classes.server_error;
            sums.slowest_ms = match (sums.slowest_ms, bucket.latency.max_ms()) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
        }
        sums
    }
}

/// What the signals read from the buckets of a window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct WindowSums {
    pub(super) range: TimeRange,
    pub(super) requests: u64,
    pub(super) server_errors: u64,
    pub(super) slowest_ms: Option<f64>,
}

fn response_times(latency: &Latency) -> Option<ResponseTimes> {
    Some(ResponseTimes {
        timed_requests: latency.count(),
        p50_ms: latency.quantile_ms(0.50)?,
        p95_ms: latency.quantile_ms(0.95)?,
        p99_ms: latency.quantile_ms(0.99)?,
        max_ms: latency.max_ms()?,
        mean_ms: latency.mean_ms()?,
    })
}

pub(super) fn percent(part: u64, whole: u64) -> Option<f64> {
    (whole > 0).then(|| part as f64 * 100.0 / whole as f64)
}

/// The `rows` largest counts of a table that counted `total` requests.
fn top_list(table: &TopCounter, total: u64, rows: usize) -> TopList {
    let mut chosen = table.slots().to_vec();
    sort_by_count(&mut chosen);
    chosen.truncate(rows);
    list(chosen, total, table.exact())
}

/// Rows in the order given, with what they leave of `total` as `other`.
fn list(chosen: Vec<Slot>, total: u64, exact: bool) -> TopList {
    let listed: u64 = chosen.iter().map(|slot| slot.count).sum();
    TopList {
        other: total.saturating_sub(listed),
        exact,
        rows: chosen
            .into_iter()
            .map(|slot| {
                let timed = slot.stats.timed;
                TopRow {
                    key: slot.key.into(),
                    count: slot.count,
                    count_error: slot.error,
                    client_errors: slot.stats.client_errors,
                    server_errors: slot.stats.server_errors,
                    mean_ms: (timed > 0)
                        .then(|| slot.stats.time_sum_us as f64 / timed as f64 / 1000.0),
                    max_ms: (timed > 0).then(|| slot.stats.time_max_us as f64 / 1000.0),
                }
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests;
