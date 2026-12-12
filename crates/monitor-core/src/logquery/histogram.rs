//! Count over time: matched lines per level in fixed time buckets, for the
//! bar above the log list.

use super::TimeRange;
use crate::logline::{Level, LogLine, Timestamp};

/// Most buckets in one histogram; a bar wider than this has no more pixels
/// to give them.
pub const MAX_BUCKETS: usize = 1_000;

/// Counts per level in equal buckets over a time range. A bucket with no
/// line holds zeros, so gaps show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Histogram {
    range: TimeRange,
    width: i64,
    counts: Vec<[u64; Level::ALL.len()]>,
}

impl Histogram {
    /// `buckets` is clamped to 1 to [`MAX_BUCKETS`]. Each bucket is the
    /// range divided by the count, rounded up to a whole nanosecond, so the
    /// last one may reach past the end of the range.
    pub fn new(range: TimeRange, buckets: usize) -> Histogram {
        let buckets = buckets.clamp(1, MAX_BUCKETS);
        // The fields of a range are public, so a caller may pass an empty
        // one; it then gets buckets one nanosecond wide.
        let span = (i128::from(range.end.unix_nanos()) - i128::from(range.start.unix_nanos()))
            .max(1)
            .unsigned_abs();
        let width = span.div_ceil(buckets as u128).min(i64::MAX as u128);
        Histogram {
            range,
            width: width as i64,
            counts: vec![[0; Level::ALL.len()]; buckets],
        }
    }

    /// Counts one line; a line outside the range is ignored.
    pub fn add(&mut self, line: &LogLine) {
        if !self.range.contains(line.time) {
            return;
        }
        let offset = i128::from(line.time.unix_nanos()) - i128::from(self.range.start.unix_nanos());
        let index = (offset / i128::from(self.width)) as usize;
        let last = self.counts.len() - 1;
        self.counts[index.min(last)][line.level.index()] += 1;
    }

    /// Width of one bucket in nanoseconds.
    pub fn bucket_width_nanos(&self) -> i64 {
        self.width
    }

    /// Start of bucket `index`.
    pub fn bucket_start(&self, index: usize) -> Timestamp {
        let offset = i128::from(self.width) * index as i128;
        let start = i128::from(self.range.start.unix_nanos()) + offset;
        Timestamp::from_unix_nanos(start.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
    }

    /// Counts per bucket, indexed by [`Level::index`].
    pub fn counts(&self) -> &[[u64; Level::ALL.len()]] {
        &self.counts
    }

    /// Sum of all buckets for one level.
    pub fn total(&self, level: Level) -> u64 {
        self.counts.iter().map(|bucket| bucket[level.index()]).sum()
    }
}

/// Buckets the lines into a new [`Histogram`].
pub fn count_over_time<'a>(
    lines: impl IntoIterator<Item = &'a LogLine>,
    range: TimeRange,
    buckets: usize,
) -> Histogram {
    let mut histogram = Histogram::new(range, buckets);
    for line in lines {
        histogram.add(line);
    }
    histogram
}
