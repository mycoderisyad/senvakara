//! The thread of one source: reads new lines, digests them and keeps the
//! position after the last one, under one lock so the committer always
//! takes counts and position that belong together.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use senvakara_monitor_core::logline::{
    FileClock, LineReader, LineSplitter, Origin, Position, Timestamp,
};
use senvakara_monitor_core::logquery::JournalSelector;
use senvakara_monitor_core::protocol::{SourceState, SourceStatus};
use serde::{Deserialize, Serialize};

use super::child::{Output, Running, Spawn};
use super::digest::Digest;
use super::file::{FilePosition, FileTail, LogFiles};
use super::journal::{follow_args, Start};
use crate::clock::Clock;
use crate::gate::GateConnect;

/// Bytes a file poll reads at most.
const POLL_BYTES: u64 = 1024 * 1024;
/// Between two polls of a file.
const FILE_POLL: Duration = Duration::from_secs(1);
/// A journal follower waits this long for output before it looks at the
/// stop flag again.
pub(super) const JOURNAL_WAIT: Duration = Duration::from_millis(500);
/// Before `journalctl` is started again after it ended or failed.
pub(super) const RESTART_AFTER: Duration = Duration::from_secs(30);
/// How far back the security follower reads at start: its window.
const SECURITY_LOOKBACK_SECS: i64 = 300;

/// A saved position, as JSON in the store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Saved {
    File(FilePosition),
    Cursor(String),
    /// A container read through the Docker gate: the time of the last
    /// counted line (Unix nanoseconds) and how many lines of that time were
    /// counted, which a re-attach at that time skips again.
    Time {
        at: i64,
        seen: u32,
    },
}

/// What a source reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    File {
        path: String,
    },
    Journal {
        selector: JournalSelector,
    },
    /// A container: through the Docker gate when there is one, else its
    /// journal, where quiet means another log driver.
    Container {
        selector: JournalSelector,
    },
    /// SSH and sudo entries; starts five minutes back, saves no position.
    Security {
        selector: JournalSelector,
    },
}

/// The state a source shares with the committer and the requests.
#[derive(Debug)]
pub struct Shared {
    pub state: SourceState,
    pub detail: String,
    pub digest: Digest,
    /// Position after the last digested line, and whether the store has
    /// it yet.
    pub position: Option<Saved>,
    pub position_dirty: bool,
    pub saved_at: Option<i64>,
}

impl Shared {
    pub fn new(digest: Digest, saved: Option<Saved>) -> Self {
        Self {
            state: SourceState::Starting,
            detail: String::new(),
            digest,
            position: saved,
            position_dirty: false,
            saved_at: None,
        }
    }

    pub fn status(&self, id: &str) -> SourceStatus {
        SourceStatus {
            id: id.to_string(),
            state: self.state,
            detail: self.detail.clone(),
            lines: self.digest.lines,
            saved_at: self.saved_at,
        }
    }

    pub(super) fn set(&mut self, state: SourceState, detail: impl Into<String>) {
        self.state = state;
        self.detail = detail.into();
    }
}

/// Everything a worker thread needs.
pub struct Worker {
    pub target: Target,
    pub origin: Origin,
    pub shared: Arc<Mutex<Shared>>,
    pub stop: Arc<AtomicBool>,
    pub files: Arc<dyn LogFiles>,
    pub spawn: Arc<dyn Spawn>,
    pub clock: Arc<dyn Clock>,
    pub gate: Option<Arc<dyn GateConnect>>,
}

/// How a read of `journalctl` output ended.
enum Read {
    Ended,
    Deadline,
    Stopped,
}

impl Worker {
    /// Runs until the stop flag is set.
    pub fn run(self) {
        match self.target.clone() {
            Target::File { path } => self.follow_file(&path),
            Target::Journal { selector } => self.follow_journal(&selector, false, false),
            Target::Container { selector } => match self.gate.clone() {
                Some(gate) => self.follow_container(&selector, gate.as_ref()),
                None => self.follow_journal(&selector, true, false),
            },
            Target::Security { selector } => self.follow_journal(&selector, false, true),
        }
    }

    pub(super) fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Sleeps up to `total`, waking early when stopped. Returns whether
    /// the worker should go on.
    pub(super) fn pause(&self, total: Duration) -> bool {
        let step = Duration::from_millis(100);
        let mut slept = Duration::ZERO;
        while slept < total {
            if self.stopped() {
                return false;
            }
            std::thread::sleep(step);
            slept += step;
        }
        !self.stopped()
    }

    fn follow_file(&self, path: &str) {
        let saved = match &self.shared.lock().unwrap().position {
            Some(Saved::File(position)) => Some(*position),
            _ => None,
        };
        let mut tail = FileTail::new(path, saved);
        loop {
            if self.stopped() {
                return;
            }
            // Times without a zone are read as UTC: the agent has no time
            // zone database.
            let clock = FileClock {
                read_time: Timestamp::from_unix_secs(self.clock.now())
                    .unwrap_or(Timestamp::from_unix_nanos(0)),
                utc_offset_secs: 0,
            };
            let mut reader = LineReader::file(self.origin.clone(), path, clock, 0, false);
            {
                let mut guard = self.shared.lock().unwrap();
                let shared = &mut *guard;
                let result = tail.poll(self.files.as_ref(), POLL_BYTES, &mut |raw| {
                    if let Ok(line) = reader.read(&raw) {
                        shared.digest.observe(&line, &raw.bytes);
                    }
                });
                match result {
                    Ok(notes) => {
                        let detail = if notes.lost {
                            "the saved file was rotated away; lines between are not counted"
                        } else {
                            ""
                        };
                        if shared.state != SourceState::Following || notes.lost {
                            shared.set(SourceState::Following, detail);
                        }
                        let position = tail.position().map(Saved::File);
                        if position.is_some() && position != shared.position {
                            shared.position = position;
                            shared.position_dirty = true;
                        }
                    }
                    Err(error) => {
                        let state = match error.kind() {
                            std::io::ErrorKind::NotFound => SourceState::Missing,
                            std::io::ErrorKind::PermissionDenied => SourceState::NeedsRoot,
                            _ => SourceState::Failed,
                        };
                        shared.set(state, format!("{path}: {error}"));
                    }
                }
            }
            if !self.pause(FILE_POLL) {
                return;
            }
        }
    }

    fn follow_journal(&self, selector: &JournalSelector, container: bool, security: bool) {
        let mut cursor = self.saved_cursor();
        loop {
            if !self.journal_round(selector, container, security, &mut cursor, None) {
                return;
            }
            if !self.pause(RESTART_AFTER) {
                return;
            }
        }
    }

    pub(super) fn saved_cursor(&self) -> Option<String> {
        match &self.shared.lock().unwrap().position {
            Some(Saved::Cursor(cursor)) => Some(cursor.clone()),
            _ => None,
        }
    }

    /// Runs `journalctl` once, until it ends or `until`. Returns false when
    /// the worker stopped.
    pub(super) fn journal_round(
        &self,
        selector: &JournalSelector,
        container: bool,
        security: bool,
        cursor: &mut Option<String>,
        until: Option<Instant>,
    ) -> bool {
        let start = match (&*cursor, security) {
            (_, true) => Start::Since(self.clock.now() - SECURITY_LOOKBACK_SECS),
            (Some(cursor), false) => Start::After(cursor),
            (None, false) => Start::New,
        };
        let running = follow_args(selector, start)
            .map_err(|error| error.to_string())
            .and_then(|args| {
                Running::start(self.spawn.as_ref(), "journalctl", &args)
                    .map_err(|error| format!("journalctl could not start: {error}"))
            });
        match running {
            Ok(running) => {
                {
                    let mut shared = self.shared.lock().unwrap();
                    if container && shared.digest.lines == 0 {
                        shared.set(
                            SourceState::NeedsDockerGate,
                            "no journal entry of this container yet; one that logs \
                             through another driver needs the Docker gate",
                        );
                    } else {
                        shared.set(SourceState::Following, "");
                    }
                }
                match self.read_journal(&running, cursor, security, until) {
                    Read::Stopped => return false,
                    Read::Deadline => {}
                    Read::Ended => self
                        .shared
                        .lock()
                        .unwrap()
                        .set(SourceState::Failed, "journalctl ended"),
                }
            }
            Err(message) => self
                .shared
                .lock()
                .unwrap()
                .set(SourceState::Failed, message),
        }
        true
    }

    /// Reads entries until journalctl ends, `until` passes or the worker
    /// stops.
    fn read_journal(
        &self,
        running: &Running,
        cursor: &mut Option<String>,
        security: bool,
        until: Option<Instant>,
    ) -> Read {
        let mut reader = LineReader::journal(self.origin.clone());
        let mut splitter = LineSplitter::new();
        loop {
            if self.stopped() {
                return Read::Stopped;
            }
            if until.is_some_and(|until| Instant::now() >= until) {
                return Read::Deadline;
            }
            let bytes = match running.next(JOURNAL_WAIT) {
                Output::Bytes(bytes) => bytes,
                Output::Quiet => continue,
                Output::Ended => return Read::Ended,
            };
            let mut shared = self.shared.lock().unwrap();
            for raw in splitter.push(&bytes) {
                let Ok(line) = reader.read(&raw) else {
                    continue;
                };
                if let Position::Cursor(at) = &line.position {
                    *cursor = Some(at.clone());
                }
                shared.digest.observe(&line, &raw.bytes);
            }
            if shared.state == SourceState::NeedsDockerGate && shared.digest.lines > 0 {
                shared.set(SourceState::Following, "");
            }
            if !security {
                let position = cursor.clone().map(Saved::Cursor);
                if position != shared.position {
                    shared.position = position;
                    shared.position_dirty = true;
                }
            }
        }
    }
}
