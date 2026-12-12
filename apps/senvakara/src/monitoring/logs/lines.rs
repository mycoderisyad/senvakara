//! The lines of the Logs tab: what one line shows, which lines are kept, and how many there
//! were over time.
//!
//! A log line is text from a host and is never trusted: it is shown as plain text on one row,
//! with control and direction characters taken out and its length capped. Nothing in it is
//! interpreted.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

use senvakara_app::monitoring::{HistogramView, Level, LogLine};

use crate::MonLogLine;

use super::super::chart::{moment_text, OffsetFn, Series};
use super::super::wording::{plain, NAME_CAP};

/// The longest text of a line in the list; the rest is in the detail under it.
pub(super) const LINE_CAP: usize = 600;
/// The longest text the detail of one line shows.
pub(super) const DETAIL_CAP: usize = 4_000;
/// The most lines a search and its continuations keep; the oldest go first.
pub(super) const KEEP_MAX: usize = 20_000;
/// The most lines a live tail keeps; the oldest go first.
pub(super) const TAIL_KEEP: usize = 5_000;
/// The pieces the count over time is cut into when the desktop counts the lines itself.
const BUCKETS: usize = 60;

/// Characters that move the cursor or turn the reading direction around: shown as a space, so
/// a line cannot hide or reorder what it says.
fn is_unsafe(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

/// Text of a line for one row: plain, on one line, at most `max` characters.
pub(super) fn shown(text: &str, max: usize) -> String {
    let safe: String = text
        .chars()
        .map(|c| if is_unsafe(c) { ' ' } else { c })
        .collect();
    plain(&safe, max)
}

/// The whole message for the detail: line breaks stay, everything else unsafe is a space, and
/// it ends in "..." after [`DETAIL_CAP`] characters.
pub(super) fn detail_text(message: &str) -> String {
    let mut out = String::new();
    for (count, c) in message.chars().enumerate() {
        if count == DETAIL_CAP {
            out.push_str("...");
            break;
        }
        out.push(match c {
            '\n' => '\n',
            c if is_unsafe(c) => ' ',
            c => c,
        });
    }
    out
}

/// The level as the list writes it; a line without one shows a dash.
pub(super) fn level_word(level: Level) -> &'static str {
    match level {
        Level::Trace => "TRACE",
        Level::Debug => "DEBUG",
        Level::Info => "INFO",
        Level::Warning => "WARN",
        Level::Error => "ERROR",
        Level::Fatal => "FATAL",
        Level::Unknown => "-",
    }
}

/// How the row is tinted, beside its word: "error", "warn", "" or "faint".
fn level_tone(level: Level) -> &'static str {
    match level {
        Level::Error | Level::Fatal => "error",
        Level::Warning => "warn",
        Level::Info => "",
        Level::Trace | Level::Debug | Level::Unknown => "faint",
    }
}

fn millis(line: &LogLine) -> i64 {
    line.time.unix_nanos().div_euclid(1_000_000)
}

/// One row of the list.
pub(super) fn row(line: &LogLine, offset: OffsetFn) -> MonLogLine {
    let cut = if line.truncated { " [cut]" } else { "" };
    MonLogLine {
        time: moment_text(millis(line), offset).into(),
        level: level_word(line.level).into(),
        tone: level_tone(line.level).into(),
        source: shown(&line.labels.component, NAME_CAP).into(),
        text: format!("{}{cut}", shown(&line.message, LINE_CAP)).into(),
    }
}

/// The line above the detail: when, how severe, and where the line comes from.
pub(super) fn detail_title(line: &LogLine, offset: OffsetFn) -> String {
    let labels = &line.labels;
    let mut parts = vec![
        format!(
            "{}{}",
            moment_text(millis(line), offset),
            if line.time_inferred {
                " (time of the line before)"
            } else {
                ""
            }
        ),
        level_word(line.level).to_string(),
        shown(&labels.host, NAME_CAP),
        shown(&labels.component, NAME_CAP),
    ];
    let named = [
        ("unit", &labels.unit),
        ("container", &labels.container),
        ("file", &labels.path),
    ];
    for (what, value) in named {
        if let Some(value) = value {
            parts.push(format!("{what} {}", shown(value, NAME_CAP)));
        }
    }
    parts.retain(|part| !part.is_empty() && part != "-");
    parts.join("  ·  ")
}

/// What makes two reads of the same line equal: a continued search reads some sources again.
fn identity(line: &LogLine) -> u64 {
    let mut hasher = DefaultHasher::new();
    let labels = &line.labels;
    line.time.unix_nanos().hash(&mut hasher);
    labels.host.hash(&mut hasher);
    labels.component.hash(&mut hasher);
    labels.kind.name().hash(&mut hasher);
    labels.unit.hash(&mut hasher);
    labels.container.hash(&mut hasher);
    labels.path.hash(&mut hasher);
    line.message.hash(&mut hasher);
    hasher.finish()
}

/// What taking in lines did to the list.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Added {
    Nothing,
    /// This many lines were added at the end; the rows before them are as they were.
    Appended(usize),
    /// Lines went in between or were dropped: every row is to be written again.
    Rewritten,
}

/// The lines on screen, oldest first.
#[derive(Default)]
pub(super) struct Kept {
    lines: Vec<LogLine>,
    seen: HashSet<u64>,
}

impl Kept {
    pub(super) fn clear(&mut self) {
        self.lines.clear();
        self.seen.clear();
    }

    pub(super) fn lines(&self) -> &[LogLine] {
        &self.lines
    }

    /// Take in a page of a search. A line already kept is not kept twice, the list stays in
    /// the order of time, and beyond [`KEEP_MAX`] the oldest lines go.
    pub(super) fn merge(&mut self, page: Vec<LogLine>) -> Added {
        let before = self.lines.len();
        let mut in_order = true;
        for line in page {
            if !self.seen.insert(identity(&line)) {
                continue;
            }
            let last = self.lines.last().map(|line| line.time);
            in_order &= last.is_none_or(|last| line.time >= last);
            self.lines.push(line);
        }
        let added = self.lines.len() - before;
        if added == 0 {
            return Added::Nothing;
        }
        if !in_order {
            self.lines.sort_by_key(|line| line.time);
        }
        let over = self.lines.len().saturating_sub(KEEP_MAX);
        if over > 0 {
            self.lines.drain(..over);
        }
        if in_order && over == 0 {
            Added::Appended(added)
        } else {
            Added::Rewritten
        }
    }

    /// Take in lines of a live tail at the end, as they came. Returns how many of the oldest
    /// lines were dropped to stay within [`TAIL_KEEP`].
    pub(super) fn follow(&mut self, lines: Vec<LogLine>) -> usize {
        self.lines.extend(lines);
        let over = self.lines.len().saturating_sub(TAIL_KEEP);
        self.lines.drain(..over);
        over
    }
}

/// Lines per piece of the time range and per level, in the order of [`Level::ALL`].
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Counts {
    start_ms: i64,
    bucket_ms: i64,
    buckets: Vec<[u64; 7]>,
}

impl Counts {
    /// What the search counted at the source: every match, also those it did not send.
    pub(super) fn of_histogram(histogram: &HistogramView) -> Counts {
        let buckets = histogram
            .counts
            .iter()
            .map(|bucket| {
                let mut row = [0; 7];
                for (level, count) in histogram.levels.iter().zip(bucket) {
                    row[level.index()] += count;
                }
                row
            })
            .collect();
        Counts {
            start_ms: histogram.start.unix_nanos().div_euclid(1_000_000),
            bucket_ms: (histogram.bucket_nanos / 1_000_000).max(1),
            buckets,
        }
    }

    /// The lines on screen between `start_ms` and `end_ms`, counted here.
    pub(super) fn of_lines(lines: &[LogLine], start_ms: i64, end_ms: i64) -> Counts {
        let bucket_ms = ((end_ms - start_ms) / BUCKETS as i64).max(1);
        let mut buckets = vec![[0; 7]; BUCKETS];
        for line in lines {
            let index = (millis(line) - start_ms).div_euclid(bucket_ms);
            if let Some(bucket) = usize::try_from(index)
                .ok()
                .and_then(|index| buckets.get_mut(index))
            {
                bucket[line.level.index()] += 1;
            }
        }
        Counts {
            start_ms,
            bucket_ms,
            buckets,
        }
    }

    /// One line of the chart per level that has a count, each with its own colour.
    pub(super) fn series(&self) -> Vec<Series> {
        Level::ALL
            .iter()
            .filter(|level| self.buckets.iter().any(|bucket| bucket[level.index()] > 0))
            .map(|level| Series {
                label: match level {
                    Level::Unknown => "No level".to_string(),
                    level => {
                        let name = level.name();
                        format!("{}{}", name[..1].to_uppercase(), &name[1..])
                    }
                },
                colour: level.index(),
                interval_ms: self.bucket_ms,
                points: self
                    .buckets
                    .iter()
                    .enumerate()
                    .map(|(index, bucket)| {
                        (
                            self.start_ms + index as i64 * self.bucket_ms,
                            bucket[level.index()] as f64,
                        )
                    })
                    .collect(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
