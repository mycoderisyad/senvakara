//! `logs.search`: reads each source for the time range, bounded, and
//! filters the lines with `logquery` as they arrive. Journald sources are
//! read with `logquery::journal_command` (newest [`MAX_SOURCE_LINES`]
//! entries of the range); a container source through the Docker gate
//! (`since`, `until` and `tail` of the same bounds) when it answers, else
//! from the journal; a file source reads its last [`MAX_SOURCE_BYTES`]
//! (the current file only, not rotated ones). Nothing of the query reaches
//! a command line.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use senvakara_monitor_core::logline::{
    FileClock, LineReader, LineSplitter, LogLine, Origin, RawLine, Timestamp,
};
use senvakara_monitor_core::logquery::{
    journal_command, parse, search as filter, JournalSelector, Query, SearchLimits, Stop,
    TimeRange, MAX_SOURCE_BYTES, MAX_SOURCE_LINES,
};
use senvakara_monitor_core::protocol::{
    LogSource, LogsChunk, LogsSearchParams, SourceTarget, MAX_SEARCH_LINES,
};

use super::child::{Output, Running, Spawned};
use super::Followers;
use crate::gate::client::{self, logs_target, GateConnect};

/// Lines per CHUNK at most.
const CHUNK_LINES: usize = 200;
/// Rough JSON bytes per CHUNK at most, well under one frame.
const CHUNK_BYTES: usize = 256 * 1024;
/// Rough JSON bytes of a line besides its message.
const LINE_OVERHEAD: usize = 256;
/// Longest a source read may take.
const READ_DEADLINE: Duration = Duration::from_secs(30);
/// Bytes per file read.
const READ_BYTES: usize = 64 * 1024;

/// Why a search was refused before it started.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SearchError {
    #[error("the query: {0}")]
    BadQuery(String),
    #[error("from must be before to")]
    BadRange,
    #[error("no source {0}")]
    UnknownSource(String),
}

/// A checked search, ready to run.
#[derive(Debug)]
pub struct SearchPlan {
    query: Query,
    range: TimeRange,
    sources: Vec<LogSource>,
    max_lines: usize,
}

/// Checks `params` against the configured sources.
pub fn search(followers: &Followers, params: &LogsSearchParams) -> Result<SearchPlan, SearchError> {
    let query = parse(&params.query).map_err(|e| SearchError::BadQuery(e.to_string()))?;
    let range = Timestamp::from_unix_secs(params.from)
        .zip(Timestamp::from_unix_secs(params.to))
        .and_then(|(from, to)| TimeRange::new(from, to))
        .ok_or(SearchError::BadRange)?;
    let all = followers.sources();
    let sources = if params.sources.is_empty() {
        all
    } else {
        let mut picked = Vec::new();
        for id in &params.sources {
            let source = all
                .iter()
                .find(|s| &s.id == id)
                .ok_or_else(|| SearchError::UnknownSource(id.clone()))?;
            picked.push(source.clone());
        }
        picked
    };
    Ok(SearchPlan {
        query,
        range,
        sources,
        max_lines: params.max_lines.clamp(1, MAX_SEARCH_LINES) as usize,
    })
}

/// Lines found in one source, sent in chunks.
struct Batch<'a> {
    source: String,
    lines: Vec<LogLine>,
    bytes: usize,
    send: &'a mut dyn FnMut(LogsChunk) -> io::Result<()>,
}

impl Batch<'_> {
    fn add(&mut self, line: LogLine) -> io::Result<()> {
        self.bytes += line.message.len() + LINE_OVERHEAD;
        self.lines.push(line);
        if self.lines.len() >= CHUNK_LINES || self.bytes >= CHUNK_BYTES {
            self.flush(false)?;
        }
        Ok(())
    }

    fn flush(&mut self, truncated: bool) -> io::Result<()> {
        if self.lines.is_empty() && !truncated {
            return Ok(());
        }
        self.bytes = 0;
        (self.send)(LogsChunk {
            source: self.source.clone(),
            lines: std::mem::take(&mut self.lines),
            truncated,
        })
    }
}

/// One source being filtered.
struct Scan<'a> {
    plan: &'a SearchPlan,
    reader: LineReader,
    remaining: &'a mut usize,
    full: bool,
}

impl Scan<'_> {
    fn lines(&mut self, raw: Vec<RawLine>, batch: &mut Batch<'_>) -> io::Result<()> {
        if *self.remaining == 0 || raw.is_empty() {
            return Ok(());
        }
        let limits = SearchLimits {
            max_scanned: usize::MAX,
            max_results: *self.remaining,
        };
        let page = filter(
            raw,
            &mut self.reader,
            &self.plan.query,
            self.plan.range,
            limits,
            None,
        );
        *self.remaining -= page.lines.len();
        self.full |= page.stop == Stop::ResultLimit;
        for line in page.lines {
            batch.add(line)?;
        }
        Ok(())
    }
}

impl SearchPlan {
    /// Searches every source, sending chunks. Returns false when the
    /// search was cancelled; fails when a chunk cannot be sent.
    pub fn run(
        &self,
        followers: &Followers,
        now: i64,
        cancel: &AtomicBool,
        send: &mut dyn FnMut(LogsChunk) -> io::Result<()>,
    ) -> io::Result<bool> {
        let mut remaining = self.max_lines;
        for source in &self.sources {
            if remaining == 0 {
                break;
            }
            if cancel.load(Ordering::SeqCst) {
                return Ok(false);
            }
            let origin = Origin {
                host: String::new(),
                app: source.app.clone(),
                component: source.component.clone(),
            };
            let mut batch = Batch {
                source: source.id.clone(),
                lines: Vec::new(),
                bytes: 0,
                send: &mut *send,
            };
            let selector = match &source.target {
                SourceTarget::Journald {
                    unit: Some(unit), ..
                } => Some(JournalSelector::Unit(unit.clone())),
                SourceTarget::Journald { identifiers, .. } => {
                    Some(JournalSelector::Identifiers(identifiers.clone()))
                }
                SourceTarget::Container { name } => Some(JournalSelector::Container(name.clone())),
                SourceTarget::File { .. } => None,
            };
            let outcome = match (&selector, &source.target) {
                (Some(selector), target) => {
                    let gated = match (target, followers.gate()) {
                        (SourceTarget::Container { name }, Some(gate)) => self
                            .through_gate(gate, name)
                            .map(|running| (running, name.as_str())),
                        _ => None,
                    };
                    let (running, reader) = match gated {
                        Some((running, name)) => {
                            (Some(running), LineReader::container(origin, name, None))
                        }
                        None => (
                            self.journal(followers, selector),
                            LineReader::journal(origin),
                        ),
                    };
                    let mut scan = Scan {
                        plan: self,
                        reader,
                        remaining: &mut remaining,
                        full: false,
                    };
                    match running {
                        Some(running) => self
                            .drain(&running, &mut scan, cancel, &mut batch)
                            .map(|cut| cut.map(|cut| cut || scan.full)),
                        None => Ok(Some(false)),
                    }
                }
                (None, SourceTarget::File { path, .. }) => self.file(
                    followers,
                    path,
                    origin,
                    now,
                    &mut remaining,
                    cancel,
                    &mut batch,
                ),
                (None, _) => Ok(Some(false)),
            };
            match outcome? {
                Some(truncated) => batch.flush(truncated)?,
                None => return Ok(false),
            }
        }
        Ok(true)
    }

    /// Starts reading a journal selector; `None` when it cannot.
    fn journal(&self, followers: &Followers, selector: &JournalSelector) -> Option<Running> {
        let command = journal_command(selector, self.range, MAX_SOURCE_LINES, None).ok()?;
        Running::start(followers.spawner(), &command.program, &command.args).ok()
    }

    /// Starts reading a container's log of the range through the Docker
    /// gate; `None` when the gate does not answer with it.
    fn through_gate(&self, gate: &dyn GateConnect, name: &str) -> Option<Running> {
        let mut target = logs_target(name, Some(self.range.start), Some(self.range.end), false);
        target.push_str(&format!("&tail={MAX_SOURCE_LINES}"));
        let answer = client::get(gate, &target, Some(READ_DEADLINE)).ok()?;
        let (output, stop) = answer.into_log_text();
        Running::read(Spawned { output, stop }).ok()
    }

    /// Filters what `running` gives. `Some(truncated)` when done, `None`
    /// when cancelled.
    fn drain(
        &self,
        running: &Running,
        scan: &mut Scan<'_>,
        cancel: &AtomicBool,
        batch: &mut Batch<'_>,
    ) -> io::Result<Option<bool>> {
        let started = Instant::now();
        let mut splitter = LineSplitter::new();
        let (mut bytes, mut lines) = (0u64, 0usize);
        let mut cut = false;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Ok(None);
            }
            if started.elapsed() > READ_DEADLINE || bytes > MAX_SOURCE_BYTES || scan.full {
                cut = true;
                break;
            }
            match running.next(Duration::from_millis(200)) {
                Output::Bytes(chunk) => {
                    bytes += chunk.len() as u64;
                    let raw = splitter.push(&chunk);
                    lines += raw.len();
                    scan.lines(raw, batch)?;
                }
                Output::Quiet => {}
                Output::Ended => break,
            }
        }
        if !cut {
            let last: Vec<RawLine> = splitter.finish().into_iter().collect();
            lines += last.len();
            scan.lines(last, batch)?;
        }
        Ok(Some(cut || lines >= MAX_SOURCE_LINES || scan.full))
    }

    /// Reads the last part of a file. `Some(truncated)` when done, `None`
    /// when cancelled.
    #[allow(clippy::too_many_arguments)]
    fn file(
        &self,
        followers: &Followers,
        path: &str,
        origin: Origin,
        now: i64,
        remaining: &mut usize,
        cancel: &AtomicBool,
        batch: &mut Batch<'_>,
    ) -> io::Result<Option<bool>> {
        let Ok(file) = followers.files().open(path) else {
            return Ok(Some(false));
        };
        let len = file.size().unwrap_or(0);
        let start = len.saturating_sub(MAX_SOURCE_BYTES);
        let clock = FileClock {
            read_time: Timestamp::from_unix_secs(now).unwrap_or(Timestamp::from_unix_nanos(0)),
            utc_offset_secs: 0,
        };
        let reader = LineReader::file(origin, path, clock, start, start > 0);
        let mut scan = Scan {
            plan: self,
            reader,
            remaining,
            full: false,
        };
        let mut splitter = LineSplitter::new();
        let mut buf = vec![0u8; READ_BYTES];
        let mut offset = start;
        while offset < len && !scan.full {
            if cancel.load(Ordering::SeqCst) {
                return Ok(None);
            }
            let want = ((len - offset) as usize).min(READ_BYTES);
            let read = file.read_at(offset, &mut buf[..want])?;
            if read == 0 {
                break;
            }
            offset += read as u64;
            let raw = splitter.push(&buf[..read]);
            scan.lines(raw, batch)?;
        }
        if !scan.full {
            let last: Vec<RawLine> = splitter.finish().into_iter().collect();
            scan.lines(last, batch)?;
        }
        Ok(Some(start > 0 || scan.full))
    }
}
