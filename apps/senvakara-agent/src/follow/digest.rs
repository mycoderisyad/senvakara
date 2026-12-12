//! What a follower keeps of the lines it reads: counts for the store, an
//! access window, the security summary, and a few lines for `logs.recent`.
//! Lines are dropped once counted; only the short lists below hold any.

use std::collections::VecDeque;

use senvakara_monitor_core::access::{parse_line, AccessFormat};
use senvakara_monitor_core::logline::{Level, LogLine, Timestamp};
use senvakara_monitor_core::protocol::LogsRecent;
use senvakara_monitor_core::security::SecuritySummary;

/// Last lines kept for `logs.recent`.
pub const RECENT_LINES: usize = 32;
/// Error excerpts kept: the lines around the latest errors.
pub const EXCERPTS: usize = 4;
/// Lines kept before and after the error of an excerpt.
pub const EXCERPT_CONTEXT: usize = 10;
/// Longest message kept in those lists; longer ones are cut. With labels,
/// a kept line is under 1 KiB, so a source keeps under about 120 KiB.
pub const KEPT_MESSAGE_BYTES: usize = 512;
/// The window of the access gauges, in seconds.
const ACCESS_WINDOW_SECS: i64 = 300;

/// Counts not yet written to the store.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub errors: u64,
    pub warnings: u64,
    pub requests: u64,
}

impl Counts {
    pub fn add(&mut self, other: Counts) {
        self.errors += other.errors;
        self.warnings += other.warnings;
        self.requests += other.requests;
    }
}

/// Requests of one minute of an access log, by the time logged.
#[derive(Debug, Clone, Copy)]
struct Minute {
    start: i64,
    requests: u64,
    server_errors: u64,
    slowest_ms: Option<f64>,
}

/// The digest of one source.
#[derive(Debug, Default)]
pub struct Digest {
    pending: Counts,
    /// Lines read since the agent started.
    pub lines: u64,
    count_levels: bool,
    access: Option<VecDeque<Minute>>,
    security: Option<SecuritySummary>,
    recent: VecDeque<LogLine>,
    excerpts: VecDeque<Vec<LogLine>>,
    /// An excerpt still taking the lines after its error.
    open: Option<(Vec<LogLine>, usize)>,
}

impl Digest {
    /// For a plain source: counts errors and warnings.
    pub fn plain() -> Self {
        Self {
            count_levels: true,
            ..Self::default()
        }
    }

    /// For an access log: counts requests, not levels.
    pub fn access() -> Self {
        Self {
            access: Some(VecDeque::new()),
            ..Self::default()
        }
    }

    /// For the SSH and sudo entries of the journal.
    pub fn security() -> Self {
        Self {
            security: Some(SecuritySummary::new()),
            ..Self::default()
        }
    }

    /// Takes one line; `raw` is the line as read, for the access parser.
    pub fn observe(&mut self, line: &LogLine, raw: &[u8]) {
        self.lines += 1;
        if self.count_levels {
            match line.level {
                Level::Error | Level::Fatal => self.pending.errors += 1,
                Level::Warning => self.pending.warnings += 1,
                _ => {}
            }
        }
        if let Some(minutes) = &mut self.access {
            if let Ok(entry) = parse_line(AccessFormat::Unknown, raw) {
                self.pending.requests += 1;
                add_request(minutes, entry.time, entry.status, entry.request_time_ms);
            }
        }
        if let Some(summary) = &mut self.security {
            summary.observe_line(line);
        }
        if self.security.is_none() {
            self.keep(line);
        }
    }

    /// The counts since the last call.
    pub fn take_counts(&mut self) -> Counts {
        std::mem::take(&mut self.pending)
    }

    /// Gives back counts a failed write took.
    pub fn restore_counts(&mut self, counts: Counts) {
        self.pending.add(counts);
    }

    /// 5xx share and slowest response of the access window before `now`,
    /// `None` without requests.
    pub fn access_gauges(&self, now: i64) -> Option<(f64, Option<f64>)> {
        let minutes = self.access.as_ref()?;
        let since = now - ACCESS_WINDOW_SECS;
        let window = minutes.iter().filter(|m| m.start + 60 > since);
        let (mut requests, mut errors, mut slowest) = (0u64, 0u64, None::<f64>);
        for minute in window {
            requests += minute.requests;
            errors += minute.server_errors;
            if let Some(ms) = minute.slowest_ms {
                slowest = Some(slowest.map_or(ms, |s| s.max(ms)));
            }
        }
        (requests > 0).then(|| (errors as f64 * 100.0 / requests as f64, slowest))
    }

    /// Failed SSH logins in the five minutes before `now`.
    pub fn failed_logins(&self, now: i64) -> Option<u64> {
        let now = Timestamp::from_unix_secs(now)?;
        Some(self.security.as_ref()?.failed_logins_5m(now))
    }

    pub fn recent(&self) -> LogsRecent {
        LogsRecent {
            recent: self.recent.iter().cloned().collect(),
            excerpts: self
                .excerpts
                .iter()
                .cloned()
                .chain(self.open.iter().map(|(lines, _)| lines.clone()))
                .collect(),
        }
    }

    fn keep(&mut self, line: &LogLine) {
        let mut kept = line.clone();
        if kept.message.len() > KEPT_MESSAGE_BYTES {
            let mut cut = KEPT_MESSAGE_BYTES;
            while !kept.message.is_char_boundary(cut) {
                cut -= 1;
            }
            kept.message.truncate(cut);
            kept.truncated = true;
        }
        if let Some((lines, after)) = &mut self.open {
            lines.push(kept.clone());
            *after -= 1;
            if *after == 0 {
                if let Some((lines, _)) = self.open.take() {
                    self.push_excerpt(lines);
                }
            }
        } else if matches!(kept.level, Level::Error | Level::Fatal) {
            let start = self.recent.len().saturating_sub(EXCERPT_CONTEXT);
            let mut lines: Vec<LogLine> = self.recent.range(start..).cloned().collect();
            lines.push(kept.clone());
            self.open = Some((lines, EXCERPT_CONTEXT));
        }
        if self.recent.len() >= RECENT_LINES {
            self.recent.pop_front();
        }
        self.recent.push_back(kept);
    }

    fn push_excerpt(&mut self, lines: Vec<LogLine>) {
        if self.excerpts.len() >= EXCERPTS {
            self.excerpts.pop_front();
        }
        self.excerpts.push_back(lines);
    }
}

/// Adds one request to the minute it was logged in, keeping the minutes of
/// the window and a little more.
fn add_request(minutes: &mut VecDeque<Minute>, time: Timestamp, status: u16, ms: Option<f64>) {
    let start = time.unix_secs_floor().div_euclid(60) * 60;
    let index = match minutes.iter().position(|m| m.start == start) {
        Some(index) => index,
        None => {
            minutes.push_back(Minute {
                start,
                requests: 0,
                server_errors: 0,
                slowest_ms: None,
            });
            minutes.make_contiguous().sort_by_key(|m| m.start);
            while minutes.len() > (ACCESS_WINDOW_SECS / 60 + 2) as usize {
                minutes.pop_front();
            }
            match minutes.iter().position(|m| m.start == start) {
                Some(index) => index,
                None => return,
            }
        }
    };
    let minute = &mut minutes[index];
    minute.requests += 1;
    minute.server_errors += u64::from((500..600).contains(&status));
    if let Some(ms) = ms.filter(|ms| ms.is_finite()) {
        minute.slowest_ms = Some(minute.slowest_ms.map_or(ms, |s| s.max(ms)));
    }
}
