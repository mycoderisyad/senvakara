//! The log filter language and its matching (MON-IMPL-17).
//!
//! Search runs at the source (MONITORING.md §5.1, §11): a [`SourceCommand`]
//! reads one source for a [`TimeRange`] with a cap on lines or bytes, and
//! [`Query::matches`] filters the lines. No filter text is pushed to the
//! source: the source only gets the unit, identifier, container or path, the
//! time range and the cap, each validated or quoted. `journalctl --grep`
//! needs a PCRE2 build, `--priority` sees only journald's priority (not the
//! level a message names), and `docker logs` has no filter at all; with the
//! read bounded, filtering everything here costs little and keeps caller
//! text off the remote command line.
//!
//! # The language
//!
//! A query is a list of terms separated by spaces; a line matches when every
//! term matches. It is our own small language, not LogQL.
//!
//! | Term | Matches when |
//! |---|---|
//! | `timeout` | the message contains the word, ignoring case |
//! | `"connection reset"` | the message contains the phrase, ignoring case |
//! | `/err(or)? \d+/` | the regular expression matches the message |
//! | `unit=nginx.service` | the label equals the value exactly |
//! | `unit!=nginx.service` | the label is missing or differs |
//! | `level=error` | the level is one of a comma list: `level=warn,error` |
//! | `level>=warning` | the level is at least this; `unknown` never is |
//! | `-word`, `-"phrase"`, `-/re/` | the term does not match |
//!
//! Labels: `host`, `app`, `component`, `source` (`journald`, `container` or
//! `file`), `unit`, `identifier`, `container`, `file` (the path) and
//! `stream` (`stdout` or `stderr`). Levels: `trace`, `debug`, `info`,
//! `warning`, `error`, `fatal`, `unknown`, and the spellings of
//! [`Level::from_name`]. Inside `"..."`, `\"` is a quote and `\\` a
//! backslash; inside `/.../`, `\/` is a slash and every other escape goes to
//! the regex as written. A bare word with `=` must be quoted to be searched
//! as text (`"status=500"`), so a mistyped label is an error and not a
//! silent text search.
//!
//! Examples:
//!
//! ```text
//! level>=warning timeout
//! source=container container=web -healthcheck "upstream timed out"
//! unit=ssh.service /Failed password for (invalid user )?\S+/
//! level=error,fatal -identifier=cron
//! ```
//!
//! UI filter chips map one to one onto [`Term`]s: build them with
//! [`Filter::label`], [`Filter::text`], [`Pattern::new`] and friends, join
//! them with [`Query::from_terms`], and put [`Query::to_text`] in the search
//! box; [`parse`] gives the same query back. A parse error carries the
//! column to point at.
//!
//! # Limits
//!
//! A query is at most [`MAX_QUERY_BYTES`] long with [`MAX_TERMS`] terms and
//! [`MAX_PATTERNS`] regular expressions. A pattern is at most
//! [`MAX_PATTERN_BYTES`] long and compiles under the regex crate's size,
//! lazy-DFA cache and nesting limits, so a hostile pattern fails to compile
//! instead of taking memory; matching itself is linear in the regex crate.

mod command;
mod histogram;
mod parse;
mod search;
mod text;

pub use command::{
    container_command, container_follow_command, file_command, file_follow_command,
    journal_command, journal_follow_command, render_remote, shell_quote, valid_container_name,
    valid_full_id, valid_identifier, valid_unit_name, CommandError, JournalSelector, SourceCommand,
    FILE_BLOCK_BYTES, MAX_SOURCE_BYTES, MAX_SOURCE_LINES,
};
pub use histogram::{count_over_time, Histogram, MAX_BUCKETS};
pub use parse::{parse, QueryError, QueryErrorKind};
pub use search::{search, SearchLimits, SearchPage, Stop};

use regex::{Regex, RegexBuilder};

use crate::logline::{Level, LogLine, SourceKind, Stream, Timestamp};

/// Longest query text, in bytes.
pub const MAX_QUERY_BYTES: usize = 1024;
/// Most terms in one query.
pub const MAX_TERMS: usize = 32;
/// Most regular expressions in one query.
pub const MAX_PATTERNS: usize = 4;
/// Longest regular expression, in bytes.
pub const MAX_PATTERN_BYTES: usize = 256;
/// Compiled size limit of one regular expression (the crate's default is
/// 10 MiB). `\w` alone, Unicode-aware, compiles to a few hundred KiB.
const PATTERN_SIZE_LIMIT: usize = 1024 * 1024;
/// Lazy-DFA cache per regular expression (the crate's default is 2 MiB).
const PATTERN_DFA_LIMIT: usize = 1024 * 1024;
/// Nesting depth of a regular expression's syntax tree.
const PATTERN_NEST_LIMIT: u32 = 32;

/// A half-open time range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeRange {
    pub start: Timestamp,
    pub end: Timestamp,
}

impl TimeRange {
    /// `None` unless `start` is before `end`.
    pub fn new(start: Timestamp, end: Timestamp) -> Option<TimeRange> {
        (start < end).then_some(TimeRange { start, end })
    }

    pub fn contains(&self, time: Timestamp) -> bool {
        self.start <= time && time < self.end
    }
}

/// A parsed query: every term must match.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Query {
    terms: Vec<Term>,
}

/// One filter, maybe negated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    pub negated: bool,
    pub filter: Filter,
}

/// What a term tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filter {
    Label(Label, String),
    Text(Needle),
    Regex(Pattern),
    Levels(LevelSet),
    MinLevel(Level),
}

/// A label a term can test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Label {
    Host,
    App,
    Component,
    Source,
    Unit,
    Identifier,
    Container,
    File,
    Stream,
}

/// Case-insensitive text to look for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Needle {
    text: String,
    folded: String,
}

/// A compiled regular expression with its source text.
#[derive(Debug, Clone)]
pub struct Pattern {
    source: String,
    regex: Regex,
}

/// A set of levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LevelSet(u8);

impl Query {
    /// Joins terms built by the UI. Fails when the count limits are passed.
    pub fn from_terms(terms: Vec<Term>) -> Result<Query, QueryErrorKind> {
        if terms.len() > MAX_TERMS {
            return Err(QueryErrorKind::TooManyTerms { max: MAX_TERMS });
        }
        let patterns = terms
            .iter()
            .filter(|t| matches!(t.filter, Filter::Regex(_)))
            .count();
        if patterns > MAX_PATTERNS {
            return Err(QueryErrorKind::TooManyPatterns { max: MAX_PATTERNS });
        }
        Ok(Query { terms })
    }

    pub fn terms(&self) -> &[Term] {
        &self.terms
    }

    /// Whether the line passes every term. An empty query passes all.
    pub fn matches(&self, line: &LogLine) -> bool {
        let mut folded = None;
        self.terms
            .iter()
            .all(|term| term.matches(line, &mut folded) != term.negated)
    }

    /// The query as text that [`parse`] reads back to an equal query.
    pub fn to_text(&self) -> String {
        let words: Vec<String> = self.terms.iter().map(Term::to_text).collect();
        words.join(" ")
    }
}

impl Term {
    pub fn new(filter: Filter) -> Term {
        Term {
            negated: false,
            filter,
        }
    }

    pub fn not(filter: Filter) -> Term {
        Term {
            negated: true,
            filter,
        }
    }

    /// Whether the filter matches, before negation. The folded message is
    /// made once per line, by the first text term that needs it.
    fn matches(&self, line: &LogLine, folded: &mut Option<String>) -> bool {
        match &self.filter {
            Filter::Label(label, value) => label.value_of(line) == Some(value.as_str()),
            Filter::Text(needle) => folded
                .get_or_insert_with(|| line.message.to_lowercase())
                .contains(&needle.folded),
            Filter::Regex(pattern) => pattern.regex.is_match(&line.message),
            Filter::Levels(set) => set.contains(line.level),
            Filter::MinLevel(min) => match (line.level.rank(), min.rank()) {
                (Some(have), Some(want)) => have >= want,
                _ => false,
            },
        }
    }
}

impl Filter {
    /// A label term. Fails for a `source` or `stream` value that does not
    /// exist and for an empty value.
    pub fn label(label: Label, value: &str) -> Result<Filter, QueryErrorKind> {
        let known = match label {
            Label::Source => SourceKind::from_name(value).is_some(),
            Label::Stream => Stream::from_name(value).is_some(),
            _ => !value.is_empty(),
        };
        if !known {
            return Err(QueryErrorKind::BadValue {
                label: label.name(),
                value: value.to_string(),
            });
        }
        Ok(Filter::Label(label, value.to_string()))
    }

    /// A text term. Fails for empty text.
    pub fn text(text: &str) -> Result<Filter, QueryErrorKind> {
        if text.is_empty() {
            return Err(QueryErrorKind::EmptyText);
        }
        Ok(Filter::Text(Needle {
            text: text.to_string(),
            folded: text.to_lowercase(),
        }))
    }
}

impl Label {
    const ALL: [Label; 9] = [
        Label::Host,
        Label::App,
        Label::Component,
        Label::Source,
        Label::Unit,
        Label::Identifier,
        Label::Container,
        Label::File,
        Label::Stream,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Label::Host => "host",
            Label::App => "app",
            Label::Component => "component",
            Label::Source => "source",
            Label::Unit => "unit",
            Label::Identifier => "identifier",
            Label::Container => "container",
            Label::File => "file",
            Label::Stream => "stream",
        }
    }

    pub fn from_name(name: &str) -> Option<Label> {
        Label::ALL.into_iter().find(|label| label.name() == name)
    }

    fn value_of(self, line: &LogLine) -> Option<&str> {
        let labels = &line.labels;
        match self {
            Label::Host => Some(&labels.host),
            Label::App => Some(&labels.app),
            Label::Component => Some(&labels.component),
            Label::Source => Some(labels.kind.name()),
            Label::Unit => labels.unit.as_deref(),
            Label::Identifier => labels.identifier.as_deref(),
            Label::Container => labels.container.as_deref(),
            Label::File => labels.path.as_deref(),
            Label::Stream => labels.stream.map(Stream::name),
        }
    }
}

impl Needle {
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl Pattern {
    /// Compiles a pattern under the limits of this module. Fails with the
    /// regex crate's reason, shortened to one line.
    pub fn new(source: &str) -> Result<Pattern, QueryErrorKind> {
        if source.is_empty() {
            return Err(QueryErrorKind::EmptyPattern);
        }
        if source.len() > MAX_PATTERN_BYTES {
            return Err(QueryErrorKind::PatternTooLong {
                max: MAX_PATTERN_BYTES,
            });
        }
        let regex = RegexBuilder::new(source)
            .size_limit(PATTERN_SIZE_LIMIT)
            .dfa_size_limit(PATTERN_DFA_LIMIT)
            .nest_limit(PATTERN_NEST_LIMIT)
            .build()
            .map_err(|error| QueryErrorKind::BadPattern(short_regex_error(&error)))?;
        Ok(Pattern {
            source: source.to_string(),
            regex,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.source
    }
}

impl PartialEq for Pattern {
    fn eq(&self, other: &Pattern) -> bool {
        self.source == other.source
    }
}

impl Eq for Pattern {}

impl LevelSet {
    pub fn from_levels(levels: impl IntoIterator<Item = Level>) -> LevelSet {
        LevelSet(
            levels
                .into_iter()
                .fold(0, |bits, level| bits | 1 << level.index()),
        )
    }

    pub fn contains(self, level: Level) -> bool {
        self.0 & 1 << level.index() != 0
    }

    pub fn levels(self) -> impl Iterator<Item = Level> {
        Level::ALL.into_iter().filter(move |l| self.contains(*l))
    }
}

fn short_regex_error(error: &regex::Error) -> String {
    match error {
        regex::Error::CompiledTooBig(_) => "the pattern compiles too large".to_string(),
        other => other
            .to_string()
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map(|line| line.trim().trim_start_matches("error: ").to_string())
            .unwrap_or_else(|| "the pattern is not valid".to_string()),
    }
}

#[cfg(test)]
mod tests;
