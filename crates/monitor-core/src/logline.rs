//! Log lines of journald, containers and files as one typed record (MON-IMPL-17).
//!
//! Every source becomes a [`LogLine`]: a UTC [`Timestamp`] in nanoseconds,
//! [`Labels`] saying where the line comes from, a normalised [`Level`], the
//! message, and the [`Position`] to resume from. Logs stay where they are
//! (MONITORING.md §5.1): these parsers read what `journalctl`, `docker logs`
//! or a bounded file read printed, and nothing here does I/O or reads a
//! clock. The caller passes the read time and the host's UTC offset in a
//! [`FileClock`].
//!
//! Formats, from the systemd and Docker documentation:
//!
//! - journald: `journalctl --output=json`, one object per line. A field is
//!   a string, an array of byte values when it is not valid UTF-8, an array
//!   of values when the field repeats, or `null` when it is over 4096 bytes.
//!   `__REALTIME_TIMESTAMP` is microseconds as a decimal string.
//! - Containers: `docker logs --timestamps` puts an RFC 3339 timestamp with
//!   nanoseconds and a space before each line; the stream is known from the
//!   pipe the line came on.
//! - Files: a leading timestamp in one of the forms of
//!   [`leading_timestamp`], else the time of the line before, else the read
//!   time, marked as inferred.
//!
//! Hostile input is expected: a raw line is cut at [`MAX_RAW_LINE_BYTES`]
//! by [`LineSplitter`], a message at [`MAX_MESSAGE_BYTES`], invalid UTF-8
//! becomes U+FFFD, and no input makes a parser panic.

mod level;
mod parse;
mod reader;
mod time;

pub use level::{detect_level, Level};
pub use parse::{parse_container_line, parse_file_line, parse_journal_json, LineError};
pub use reader::{LineReader, LineSplitter, RawLine};
pub use time::{leading_timestamp, FileClock, Timestamp};

use serde::{Deserialize, Serialize};

/// Longest message kept, in bytes of UTF-8. Longer messages are cut at a
/// character boundary and marked [`LogLine::truncated`]. 16 KiB holds a
/// long stack-trace line; the desktop draws no more than that anyway.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024;

/// Longest raw line kept by [`LineSplitter`], in bytes. A journald JSON
/// object carries the message plus metadata, and journald replaces fields
/// over 4096 bytes with `null`, so 64 KiB is far above a real record. The
/// rest of a longer line is dropped, never buffered.
pub const MAX_RAW_LINE_BYTES: usize = 64 * 1024;

/// One log line, whatever its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    pub time: Timestamp,
    /// The source gave no time for this line: it is the time of the line
    /// before or the read time.
    pub time_inferred: bool,
    pub labels: Labels,
    pub level: Level,
    pub message: String,
    /// The message was cut at [`MAX_MESSAGE_BYTES`], or journald left it
    /// out as too large.
    pub truncated: bool,
    pub position: Position,
}

/// Where a line comes from. `host`, `app` and `component` are the names
/// the user gave; the rest is read from the source.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Labels {
    pub host: String,
    pub app: String,
    pub component: String,
    pub kind: SourceKind,
    /// systemd unit (`_SYSTEMD_UNIT`).
    pub unit: Option<String>,
    /// syslog identifier (`SYSLOG_IDENTIFIER`), such as `sshd` or `sudo`.
    pub identifier: Option<String>,
    pub container: Option<String>,
    pub path: Option<String>,
    pub stream: Option<Stream>,
}

/// The names the user gave to the source of a read, copied onto each line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Origin {
    pub host: String,
    pub app: String,
    pub component: String,
}

impl Origin {
    fn labels(&self, kind: SourceKind) -> Labels {
        Labels {
            host: self.host.clone(),
            app: self.app.clone(),
            component: self.component.clone(),
            kind,
            ..Labels::default()
        }
    }
}

/// Kind of log source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    #[default]
    Journald,
    Container,
    File,
}

impl SourceKind {
    /// The name used in the filter language (`source=journald`).
    pub fn name(self) -> &'static str {
        match self {
            SourceKind::Journald => "journald",
            SourceKind::Container => "container",
            SourceKind::File => "file",
        }
    }

    pub fn from_name(name: &str) -> Option<SourceKind> {
        [
            SourceKind::Journald,
            SourceKind::Container,
            SourceKind::File,
        ]
        .into_iter()
        .find(|kind| kind.name() == name)
    }
}

/// Output stream of a container line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    Stdout,
    Stderr,
}

impl Stream {
    pub fn name(self) -> &'static str {
        match self {
            Stream::Stdout => "stdout",
            Stream::Stderr => "stderr",
        }
    }

    pub fn from_name(name: &str) -> Option<Stream> {
        [Stream::Stdout, Stream::Stderr]
            .into_iter()
            .find(|stream| stream.name() == name)
    }
}

/// Where to resume reading after a line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Position {
    /// journald cursor, for `--after-cursor`.
    Cursor(String),
    /// Byte offset in a file just after the line and its newline.
    Offset(u64),
    /// Container logs have no cursor: resume with `--since` at this time
    /// and skip lines already seen at that same time.
    Time(Timestamp),
}

#[cfg(test)]
mod tests;
