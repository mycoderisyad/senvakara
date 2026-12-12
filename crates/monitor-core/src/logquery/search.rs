//! A bounded search over raw lines, in chunks the caller can stop between.

use super::{Histogram, Query, TimeRange};
use crate::logline::{LineReader, LogLine, Position, RawLine};

/// Caps of one call of [`search`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchLimits {
    /// Raw lines read before the call returns.
    pub max_scanned: usize,
    /// Matching lines kept before the call returns.
    pub max_results: usize,
}

/// Why a call of [`search`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The input ran out.
    EndOfInput,
    /// [`SearchLimits::max_scanned`] lines were read.
    ScanLimit,
    /// [`SearchLimits::max_results`] lines matched.
    ResultLimit,
}

/// What one call of [`search`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPage {
    /// Matching lines in input order.
    pub lines: Vec<LogLine>,
    /// Raw lines taken from the input, unreadable ones included. The next
    /// call continues with the input's next line.
    pub scanned: usize,
    /// Raw lines no parser could read.
    pub unreadable: usize,
    pub stop: Stop,
    /// Position of the last line read, to re-read the source from there.
    pub resume: Option<Position>,
}

impl SearchPage {
    /// Whether input may be left: a limit ended the call.
    pub fn truncated(&self) -> bool {
        self.stop != Stop::EndOfInput
    }
}

/// Reads raw lines until the input ends or a limit is reached, keeping
/// lines inside `range` that match `query`. Each match also goes into
/// `histogram`, when given.
///
/// Pure and bounded: it never takes more than `max_scanned` lines from
/// `raw`. To make a large search cancellable, pass `raw.by_ref()` with a
/// chunk-sized limit, check for cancel between calls, and keep the same
/// `reader` and `histogram` from call to call.
pub fn search(
    raw: impl IntoIterator<Item = RawLine>,
    reader: &mut LineReader,
    query: &Query,
    range: TimeRange,
    limits: SearchLimits,
    mut histogram: Option<&mut Histogram>,
) -> SearchPage {
    let mut page = SearchPage {
        lines: Vec::new(),
        scanned: 0,
        unreadable: 0,
        stop: Stop::EndOfInput,
        resume: None,
    };
    if limits.max_results == 0 {
        page.stop = Stop::ResultLimit;
        return page;
    }
    let mut raw = raw.into_iter();
    loop {
        if page.scanned >= limits.max_scanned {
            page.stop = Stop::ScanLimit;
            break;
        }
        let Some(next) = raw.next() else {
            break;
        };
        page.scanned += 1;
        let line = match reader.read(&next) {
            Ok(line) => line,
            Err(_) => {
                page.unreadable += 1;
                continue;
            }
        };
        page.resume = Some(line.position.clone());
        if !range.contains(line.time) || !query.matches(&line) {
            continue;
        }
        if let Some(histogram) = histogram.as_deref_mut() {
            histogram.add(&line);
        }
        page.lines.push(line);
        if page.lines.len() >= limits.max_results {
            page.stop = Stop::ResultLimit;
            break;
        }
    }
    page
}
