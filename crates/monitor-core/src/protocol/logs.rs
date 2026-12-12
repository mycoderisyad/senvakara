//! Payloads of the log requests (MON-IMPL-36): the desktop configures the
//! log sources an agent follows, reads their state, searches them at the
//! source and looks at the last lines read. Lines travel only in answers
//! to a search or that look; the agent stores none.

use serde::{Deserialize, Serialize};

use super::WriteAuth;
use crate::logline::LogLine;

/// Most sources one agent follows.
pub const MAX_SOURCES: usize = 32;

/// Longest source id, in bytes.
pub const MAX_SOURCE_ID: usize = 64;

/// Most lines one `logs.search` answers.
pub const MAX_SEARCH_LINES: u32 = 5_000;

/// Default of [`LogsSearchParams::max_lines`].
pub const DEFAULT_SEARCH_LINES: u32 = 500;

/// A log source the desktop names, with the labels its lines carry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogSource {
    /// `[a-z0-9_-]`, 1 to [`MAX_SOURCE_ID`] bytes; names the source's
    /// series (`source:<id>/log.errors`).
    pub id: String,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub component: String,
    pub target: SourceTarget,
}

/// What a source reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceTarget {
    /// The journal of one unit, or of one or more syslog identifiers.
    Journald {
        #[serde(default)]
        unit: Option<String>,
        #[serde(default)]
        identifiers: Vec<String>,
    },
    /// A container's lines: through the read-only Docker gate when it is
    /// there, else its entries in the journal (the `journald` log driver).
    Container { name: String },
    /// A file followed by inode and offset. With `access`, its lines are
    /// read as an nginx or Caddy access log too.
    File {
        path: String,
        #[serde(default)]
        access: bool,
    },
}

impl LogSource {
    /// Whether the id may name a series and a position.
    pub fn id_is_valid(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= MAX_SOURCE_ID
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    }
}

/// Params of `sources.put`: every source the agent follows. Refused when
/// `version` is older than the stored set's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcesPutParams {
    pub auth: WriteAuth,
    pub version: u64,
    pub sources: Vec<LogSource>,
}

/// Answer to `sources.put`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcesPutAnswer {
    pub version: u64,
    pub sources: u32,
}

/// Answer to `sources.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcesGetAnswer {
    pub version: u64,
    pub sources: Vec<SourceStatus>,
}

/// How a followed source is doing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceStatus {
    pub id: String,
    pub state: SourceState,
    /// One plain sentence for a details line.
    pub detail: String,
    /// Lines read since the agent started.
    pub lines: u64,
    /// Unix time the position was last saved.
    pub saved_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    Starting,
    Following,
    /// The file does not exist (yet).
    Missing,
    /// The agent's user may not read it.
    NeedsRoot,
    /// No journal entry of this container and no Docker gate to read it
    /// through: it logs through another driver, and the gate is not
    /// installed or not reachable.
    NeedsDockerGate,
    Failed,
}

/// Params of `logs.search`: lines of `sources` (all when empty) with
/// `from <= time < to` (Unix seconds) that match `query`, the filter
/// language of `logquery`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogsSearchParams {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub sources: Vec<String>,
    pub from: i64,
    pub to: i64,
    /// Matching lines to send, at most [`MAX_SEARCH_LINES`].
    #[serde(default = "default_search_lines")]
    pub max_lines: u32,
}

fn default_search_lines() -> u32 {
    DEFAULT_SEARCH_LINES
}

/// One CHUNK of `logs.search`: matching lines of one source, in the
/// order the source gave them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogsChunk {
    pub source: String,
    pub lines: Vec<LogLine>,
    /// The source was not read to its end: a cap was reached.
    #[serde(default)]
    pub truncated: bool,
}

/// Params of `logs.recent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogsRecentParams {
    pub source: String,
}

/// Answer to `logs.recent`: the last lines read and the lines kept around
/// the latest errors of a source, for sources that rotate fast.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogsRecent {
    pub recent: Vec<LogLine>,
    pub excerpts: Vec<Vec<LogLine>>,
}
