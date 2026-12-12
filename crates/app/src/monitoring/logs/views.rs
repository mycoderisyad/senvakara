//! What the log calls take and give to the desktop.

use senvakara_monitor_core::logline::{Level, LogLine, Position, Timestamp};
use serde::{Deserialize, Serialize};

/// Which components to read the logs of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum LogScope {
    App { app_id: String },
    Component { component_id: String },
}

/// A log file the user named for a component (MON-IMPL-17), passed with a
/// call. The files stored with `App::monitoring_add_named_file` are read
/// as well.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedFile {
    pub component_id: String,
    pub path: String,
}

/// How one source is read.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum SourceSpec {
    /// journald by systemd unit.
    Unit {
        unit: String,
    },
    /// journald by full container id (Docker's journald log driver).
    JournalContainerId {
        id: String,
    },
    /// journald by container name, for a Compose container found in the
    /// journal without Docker access.
    JournalContainerName {
        name: String,
    },
    /// `docker logs` by container name or full id.
    Docker {
        container: String,
    },
    File {
        path: String,
    },
}

impl SourceSpec {
    /// A stable key, unique on a host.
    pub fn key(&self) -> String {
        match self {
            SourceSpec::Unit { unit } => format!("unit:{unit}"),
            SourceSpec::JournalContainerId { id } => format!("journal-id:{id}"),
            SourceSpec::JournalContainerName { name } => format!("journal-name:{name}"),
            SourceSpec::Docker { container } => format!("docker:{container}"),
            SourceSpec::File { path } => format!("file:{path}"),
        }
    }
}

/// Why a source cannot be read, never by prompting or with sudo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "reason")]
pub enum NotReadable {
    /// The host would need the user (a password, a passphrase, a key to
    /// trust); it was skipped and nothing was asked.
    NeedsUser {
        message: String,
    },
    NeedsDockerAccess,
    NeedsJournalGroup {
        group: Option<String>,
    },
    Denied {
        owner: Option<String>,
        group: Option<String>,
        mode: Option<u32>,
    },
    NotFound,
    NoJournal,
    NotInstalled {
        program: String,
    },
    /// A bare process: nothing says where it logs.
    NoKnownLog,
    /// The stored locator or a named path did not pass the checks.
    Refused {
        message: String,
    },
    /// The container is gone or Docker failed.
    Gone,
    Failed {
        message: String,
    },
}

impl NotReadable {
    /// A sentence for the UI.
    pub fn sentence(&self) -> String {
        match self {
            NotReadable::NeedsUser { message } => format!("Skipped, nothing was asked: {message}"),
            NotReadable::NeedsDockerAccess => {
                "Not readable: needs the Docker gate or the docker group".into()
            }
            NotReadable::NeedsJournalGroup { group } => format!(
                "Not readable: the journal needs group {} (or adm)",
                group.as_deref().unwrap_or("systemd-journal")
            ),
            NotReadable::Denied { owner, group, mode } => {
                let group_reads = mode.is_some_and(|m| m & 0o040 != 0);
                match (group, group_reads) {
                    (Some(group), true) => format!("Not readable: needs group {group}"),
                    _ => format!(
                        "Not readable: only {} can read it, and Monitoring never uses sudo",
                        owner.as_deref().unwrap_or("its owner")
                    ),
                }
            }
            NotReadable::NotFound => "Not found on the host".into(),
            NotReadable::NoJournal => "The host keeps no journal files".into(),
            NotReadable::NotInstalled { program } => format!("{program} is not installed"),
            NotReadable::NoKnownLog => {
                "A bare process has no log Monitoring can find: name its file".into()
            }
            NotReadable::Refused { message } => format!("Refused before any read: {message}"),
            NotReadable::Gone => "The container is gone or Docker could not read it".into(),
            NotReadable::Failed { message } => format!("The read failed: {message}"),
        }
    }
}

/// One log source of a component, and whether it can be read now.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LogSourceView {
    pub host_id: String,
    pub app: String,
    pub component_id: String,
    pub component: String,
    pub spec: SourceSpec,
    /// What the UI shows, such as `journal nginx.service`.
    pub label: String,
    /// The file size when the probe read it.
    pub size: Option<u64>,
    pub not_readable: Option<NotReadable>,
    /// The sentence of `not_readable`.
    pub reason: Option<String>,
}

/// A search over the logs of `scope` (MON-IMPL-17).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogSearch {
    pub scope: LogScope,
    /// Query text (MONITORING.md §5.3).
    pub query: String,
    /// Unix seconds, `[start, end)`.
    pub start: i64,
    pub end: i64,
    /// Lines kept in all, newest first; 1 to [`super::MAX_RESULTS`].
    pub max_results: usize,
    /// Journal entries or container lines asked of each source; default
    /// [`super::search::SEARCH_LINE_CAP`], at most `MAX_SOURCE_LINES`.
    pub line_cap: Option<usize>,
    /// Bytes read of each source, and the window of a file; default and
    /// most `MAX_SOURCE_BYTES` (16 MiB).
    pub byte_cap: Option<u64>,
    pub named_files: Vec<NamedFile>,
    /// Where to go on, from an earlier search's [`SourceOutcome`].
    pub resume: Vec<ResumeFrom>,
}

/// One source to continue, by host and key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeFrom {
    pub host_id: String,
    pub key: String,
    pub resume: Resume,
}

/// Where a truncated source can continue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Resume {
    /// Older lines of the range were not read: search again up to here.
    OlderThan { end: Timestamp },
    /// The file's bytes before this offset were not read: read the window
    /// that ends here.
    BeforeOffset { offset: u64 },
    /// Reading stopped after this line: continue from it.
    After { position: Position },
}

/// Why a source stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cut {
    /// The reader's line cap or the file window was reached: older lines
    /// are left.
    Older,
    /// [`senvakara_monitor_core::logquery::MAX_SOURCE_BYTES`] were read.
    Bytes,
    /// The time budget of one source ran out.
    Time,
}

/// A query that does not parse, with the column for the UI (1-based
/// characters, as the parser counts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QueryProblem {
    pub column: usize,
    pub message: String,
    pub hint: Option<String>,
}

/// How one source of a search ended.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceOutcome {
    pub host_id: String,
    pub key: String,
    pub label: String,
    pub scanned: usize,
    pub matched: usize,
    pub unreadable: usize,
    pub cut: Option<Cut>,
    pub resume: Option<Resume>,
    pub not_readable: Option<NotReadable>,
    pub reason: Option<String>,
    pub cancelled: bool,
    /// The remote reader was seen to end: by itself, or killed and its
    /// channel closed. False when a stop could not confirm it.
    pub reader_closed: bool,
}

/// Matches per bucket of the range, by level ([`Level::ALL`] order).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HistogramView {
    pub start: Timestamp,
    pub bucket_nanos: i64,
    pub levels: Vec<Level>,
    pub counts: Vec<Vec<u64>>,
}

/// What a search sends, in this order: progress while sources are read,
/// then the merged lines in pages, the histogram, and `Done` last.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum SearchEvent {
    Source {
        outcome: SourceOutcome,
    },
    /// Matching lines, oldest first, at most [`super::PAGE_LINES`].
    Page {
        lines: Vec<LogLine>,
    },
    Histogram {
        histogram: HistogramView,
    },
    Done {
        /// Matching lines beyond `max_results` that were left out.
        left_out: usize,
        truncated: bool,
        cancelled: bool,
    },
}

/// A live tail of `scope` (MON-IMPL-18).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogTail {
    pub scope: LogScope,
    /// Optional query; the desktop may also filter itself.
    pub query: Option<String>,
    pub named_files: Vec<NamedFile>,
}

/// What a tail sends until it ends; `Ended` is always last.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum TailEvent {
    Source {
        host_id: String,
        key: String,
        label: String,
        state: TailState,
    },
    Lines {
        lines: Vec<LogLine>,
    },
    /// Lines that did not fit the queue and were dropped.
    Dropped {
        count: u64,
    },
    Ended {
        /// Every remote reader was confirmed ended.
        all_closed: bool,
    },
}

/// The state of one followed source.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum TailState {
    Following,
    /// The reader ended (a restarted container); it is followed again in
    /// `after_ms`.
    Reattaching {
        after_ms: u64,
    },
    NotReadable {
        not_readable: NotReadable,
        reason: String,
    },
    Stopped,
}

/// A running search or tail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LogRunId(pub u64);
