//! Source maps for error events: parsing, lookup, debug ids, symbolication
//! of minified JavaScript frames, and the pure part of the upload contract
//! of the Sentry bundler plugins (MON-IMPL-50; MONITORING.md §7, "Source
//! maps"; ADR-047).
//!
//! A map and an upload are bytes sent by someone else, so every reader here
//! is bounded (the `MAX_*` constants here and in [`upload`]) and fails with
//! a typed error, never a panic.
//!
//! Sources: ECMA-426 (Source Map Format, 2024 edition and the current draft
//! at tc39.es/ecma426), the TC39 debug-id proposal, the Sentry developer
//! documentation on debug ids and `debug_meta` images, and the published
//! Sentry API reference of the chunk upload and artifact bundle assemble
//! endpoints. `@sentry/bundler-plugin-core` (MIT) was read for how it writes
//! debug ids into maps and frames. No error tracker's server code and no
//! `sentry-cli` code was read (MONITORING.md §11).
//!
//! Where this deviates from ECMA-426, and why:
//!
//! - A value the spec makes an *optional error* (a field below zero, an
//!   index past `sources` or `names`, a version other than 3, unsorted or
//!   overlapping sections) refuses the whole map here, because a map from a
//!   bundler never has one and a partly read hostile map is worse than the
//!   raw frames.
//! - Index map sections with `url`, and sections nested in sections, are
//!   refused: the spec's decoding algorithm has neither.
//! - `sourceRoot` is not put before a source that is already an absolute
//!   URL (`webpack://...`), and nothing is resolved against the map's URL,
//!   which a map found by debug id does not have.
//! - A position before the first segment of its generated line finds
//!   nothing, where the spec's `GetOriginalPositions` would take a segment
//!   of an earlier line ([`SourceMap::lookup`]).

mod capped;
mod debug_id;
mod lookup;
mod mappings;
mod parse;
mod symbolicate;
pub mod upload;
mod vlq;

pub use debug_id::{debug_id_from_minified, DebugId, DebugImage, DebugImages, MAX_IMAGES};
pub use lookup::{SourceContext, Token, CONTEXT_LINES, MAX_CONTEXT_LINE};
pub use symbolicate::{
    symbolicate_event, symbolicate_frames, MapStore, Original, Outcome, SymbolicatedEvent,
    SymbolicatedFrame,
};

use mappings::Mappings;

/// Bytes of a map, regular or index, checked before it is parsed.
pub const MAX_MAP_BYTES: usize = 32 * 1024 * 1024;
/// Segments of `mappings`, all sections together (20 bytes each decoded).
pub const MAX_MAPPINGS: usize = 2_000_000;
/// Generated lines, all sections together (4 bytes each decoded).
pub const MAX_LINES: usize = 1_000_000;
/// Entries of `sources`, of `sourcesContent` and of `ignoreList`, each, all
/// sections together.
pub const MAX_SOURCES: usize = 100_000;
/// Entries of `names`, all sections together.
pub const MAX_NAMES: usize = 500_000;
/// Sections of an index map.
pub const MAX_SECTIONS: usize = 1_000;

/// A parsed source map: a regular map, or an index map flattened into one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMap {
    debug_id: Option<DebugId>,
    file: Option<String>,
    /// Source names with `sourceRoot` applied; `None` for a `null` entry.
    sources: Vec<Option<String>>,
    /// Original text per source, as long as `sources`.
    contents: Vec<Option<String>>,
    /// Whether each source is in the ignore list, as long as `sources`.
    ignored: Vec<bool>,
    names: Vec<String>,
    mappings: Mappings,
}

impl SourceMap {
    /// The map's debug id, from `debugId` or the legacy `debug_id` key.
    pub fn debug_id(&self) -> Option<DebugId> {
        self.debug_id
    }

    /// The `file` field: the generated file the map is for.
    pub fn file(&self) -> Option<&str> {
        self.file.as_deref()
    }

    /// The sources, with `sourceRoot` applied; `None` for a `null` entry.
    pub fn sources(&self) -> &[Option<String>] {
        &self.sources
    }

    /// The `names` field.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Number of decoded segments.
    pub fn segment_count(&self) -> usize {
        self.mappings.len()
    }

    /// Whether source `index` is in `ignoreList` (or, without one, in
    /// `x_google_ignoreList`).
    pub fn is_ignored(&self, index: usize) -> bool {
        self.ignored.get(index).copied().unwrap_or(false)
    }
}

/// Why a source map was refused. Positions are the generated line and the
/// segment within it, from 0, inside the map or section that holds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SourceMapError {
    /// Over [`MAX_MAP_BYTES`].
    #[error("the source map is larger than the hub accepts")]
    TooLarge,
    /// Not UTF-8 JSON, nested deeper than 128, not an object, a field of
    /// the wrong type, or `sources` or `mappings` missing.
    #[error("the source map is not a JSON source map object")]
    NotSourceMap,
    /// `version` is not 3.
    #[error("the source map is not version 3")]
    Version,
    /// A list over its cap ([`MAX_SOURCES`], [`MAX_NAMES`],
    /// [`MAX_SECTIONS`]).
    #[error("a list in the source map is longer than the hub accepts")]
    TooManyEntries,
    /// Over [`MAX_MAPPINGS`].
    #[error("the source map has more mappings than the hub accepts")]
    TooManyMappings,
    /// Over [`MAX_LINES`].
    #[error("the source map has more generated lines than the hub accepts")]
    TooManyLines,
    /// A byte outside base64, a value cut short, or over 32 bits.
    #[error("bad VLQ value at line {line}, segment {segment}")]
    BadVlq {
        /// Generated line, from 0.
        line: u32,
        /// Segment within the line, from 0.
        segment: u32,
    },
    /// An empty segment, or one of 2, 3 or more than 5 fields.
    #[error("bad segment at line {line}, segment {segment}")]
    BadSegment {
        /// Generated line, from 0.
        line: u32,
        /// Segment within the line, from 0.
        segment: u32,
    },
    /// A column, line or index that runs below zero or past 32 bits.
    #[error("value out of range at line {line}, segment {segment}")]
    ValueOutOfRange {
        /// Generated line, from 0.
        line: u32,
        /// Segment within the line, from 0.
        segment: u32,
    },
    /// A source or name index past the end of `sources` or `names`.
    #[error("index out of range at line {line}, segment {segment}")]
    IndexOutOfRange {
        /// Generated line, from 0.
        line: u32,
        /// Segment within the line, from 0.
        segment: u32,
    },
    /// An `ignoreList` entry past the end of `sources`.
    #[error("the ignore list names a source that does not exist")]
    BadIgnoreList,
    /// A debug id that is not a UUID.
    #[error("the source map's debug id is not a UUID")]
    BadDebugId,
    /// `debugId` and `debug_id` name different ids.
    #[error("the source map names two different debug ids")]
    ConflictingDebugIds,
    /// An index map section with `url`, without `map`, or with a map that
    /// is itself an index map.
    #[error("index map section {section} is not an embedded regular map")]
    BadSection {
        /// Section, from 0.
        section: u32,
    },
    /// A section that starts before the previous one or before its last
    /// mapping.
    #[error("index map section {section} overlaps the one before it")]
    OverlappingSections {
        /// Section, from 0.
        section: u32,
    },
}

#[cfg(test)]
mod tests;
