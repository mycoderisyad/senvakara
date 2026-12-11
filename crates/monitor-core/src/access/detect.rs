//! Telling the format from the first lines, and reading chunks of a log
//! into an aggregate.

use super::json::parse_json;
use super::text::parse_nginx_text;
use super::{AccessAggregate, AccessEntry, AccessFormat, AccessLineError};
use crate::logline::{LineSplitter, RawLine, Timestamp};

/// Lines, blank ones aside, that [`detect_format`] and [`AccessReader`]
/// look at.
pub const DETECT_LINES: usize = 20;

const KNOWN: [AccessFormat; 4] = [
    AccessFormat::NginxCombined,
    AccessFormat::NginxTimed,
    AccessFormat::NginxJson,
    AccessFormat::CaddyJson,
];

/// The format of a log from its first lines (up to [`DETECT_LINES`] that
/// are not blank): the format most of them read in, and at least half of
/// them. A log with both nginx text forms (switched on midway) is
/// [`AccessFormat::NginxTimed`]. Otherwise [`AccessFormat::Unknown`].
pub fn detect_format<'a>(lines: impl IntoIterator<Item = &'a [u8]>) -> AccessFormat {
    let mut tally = Tally::default();
    for line in lines {
        if tally.looked == DETECT_LINES {
            break;
        }
        tally.add(line);
    }
    tally.verdict()
}

/// Parses one line in `format`. With [`AccessFormat::Unknown`] every
/// parser is tried. The JSON parsers read both JSON shapes, and the text
/// parser both nginx text forms; the entry says which it was.
pub fn parse_line(format: AccessFormat, raw: &[u8]) -> Result<AccessEntry, AccessLineError> {
    match format {
        AccessFormat::NginxCombined | AccessFormat::NginxTimed => parse_nginx_text(raw),
        AccessFormat::NginxJson | AccessFormat::CaddyJson => parse_json(raw),
        AccessFormat::Unknown => match raw.iter().find(|b| !b.is_ascii_whitespace()) {
            None => Err(AccessLineError::NotAccess),
            Some(b'{') => parse_json(raw),
            Some(_) => parse_nginx_text(raw)
                .map_err(|_| AccessLineError::Unreadable(AccessFormat::Unknown)),
        },
    }
}

#[derive(Debug, Clone, Default)]
struct Tally {
    looked: usize,
    read: [usize; KNOWN.len()],
}

impl Tally {
    fn add(&mut self, line: &[u8]) {
        match parse_line(AccessFormat::Unknown, line) {
            Err(AccessLineError::NotAccess) => {}
            Err(AccessLineError::Unreadable(_)) => self.looked += 1,
            Ok(entry) => {
                self.looked += 1;
                if let Some(at) = KNOWN.iter().position(|format| *format == entry.format) {
                    self.read[at] += 1;
                }
            }
        }
    }

    fn verdict(&self) -> AccessFormat {
        let [combined, timed, nginx_json, caddy] = self.read;
        let candidates = [
            (AccessFormat::NginxTimed, combined + timed),
            (AccessFormat::NginxJson, nginx_json),
            (AccessFormat::CaddyJson, caddy),
        ];
        let Some((format, read)) = candidates.into_iter().max_by_key(|(_, read)| *read) else {
            return AccessFormat::Unknown;
        };
        if read == 0 || read * 2 < self.looked {
            return AccessFormat::Unknown;
        }
        match format {
            AccessFormat::NginxTimed if timed == 0 => AccessFormat::NginxCombined,
            format => format,
        }
    }
}

/// Reads a log chunk by chunk into an [`AccessAggregate`]: the agent feeds
/// what it reads of a file it follows, the desktop a bounded read over SSH.
/// Lines are cut at the [`LineSplitter`] limit. With the format not known
/// yet, every parser is tried on each line, and the format is decided
/// after the first [`DETECT_LINES`] lines that are not blank.
#[derive(Debug)]
pub struct AccessReader {
    format: AccessFormat,
    splitter: LineSplitter,
    tally: Option<Tally>,
    skip_first: bool,
    earliest: Option<Timestamp>,
}

impl AccessReader {
    /// A reader for `format`, or one that finds it with
    /// [`AccessFormat::Unknown`].
    pub fn new(format: AccessFormat) -> AccessReader {
        AccessReader {
            format,
            splitter: LineSplitter::new(),
            tally: (format == AccessFormat::Unknown).then(Tally::default),
            skip_first: false,
            earliest: None,
        }
    }

    /// For a read that did not start at a line start (a window at the end
    /// of a file): the first line is a fragment and is dropped uncounted.
    pub fn starting_mid_line(mut self) -> AccessReader {
        self.skip_first = true;
        self
    }

    /// The format in use; [`AccessFormat::Unknown`] until decided, and
    /// after that when no format fits.
    pub fn format(&self) -> AccessFormat {
        self.format
    }

    /// The earliest time of the entries read so far, inside the range of
    /// the aggregate or not. A reader of a file window compares it with the
    /// start of the range to tell whether older lines are left unread (in
    /// the part before the window, or in the rotated file before it).
    pub fn earliest(&self) -> Option<Timestamp> {
        self.earliest
    }

    /// Reads the lines a chunk completes into `aggregate`.
    pub fn push(&mut self, chunk: &[u8], aggregate: &mut AccessAggregate) {
        for line in self.splitter.push(chunk) {
            self.read(&line, aggregate);
        }
    }

    /// Reads the last line when the input did not end with a newline. For
    /// a file still being written, leave it for the next read instead.
    pub fn finish(mut self, aggregate: &mut AccessAggregate) -> AccessFormat {
        let splitter = std::mem::take(&mut self.splitter);
        if let Some(line) = splitter.finish() {
            self.read(&line, aggregate);
        }
        self.decide();
        self.format
    }

    fn read(&mut self, line: &RawLine, aggregate: &mut AccessAggregate) {
        if std::mem::take(&mut self.skip_first) {
            return;
        }
        if let Some(tally) = &mut self.tally {
            tally.add(&line.bytes);
            if tally.looked == DETECT_LINES {
                self.decide();
            }
        }
        match parse_line(self.format, &line.bytes) {
            Ok(entry) => {
                if self.earliest.is_none_or(|time| entry.time < time) {
                    self.earliest = Some(entry.time);
                }
                aggregate.add(&entry);
            }
            Err(AccessLineError::NotAccess) => {}
            Err(AccessLineError::Unreadable(_)) => aggregate.add_unreadable(),
        }
    }

    fn decide(&mut self) {
        if let Some(tally) = self.tally.take() {
            self.format = tally.verdict();
        }
    }
}
