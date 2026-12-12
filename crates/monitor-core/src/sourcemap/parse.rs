//! Reading a source map from JSON: regular maps and index maps, flattened
//! into one [`SourceMap`] (ECMA-426 §9 and §10).

use serde::de::IgnoredAny;
use serde::Deserialize;

use super::capped::{is_over_cap, CappedVec};
use super::debug_id::DebugId;
use super::mappings::{self, Mappings, NONE};
use super::{SourceMap, SourceMapError, MAX_MAP_BYTES, MAX_NAMES, MAX_SECTIONS, MAX_SOURCES};

/// A map as sent; unknown fields are skipped without being kept.
#[derive(Deserialize)]
struct RawMap {
    version: Option<u64>,
    file: Option<String>,
    #[serde(rename = "sourceRoot")]
    source_root: Option<String>,
    sources: Option<CappedVec<Option<String>, MAX_SOURCES>>,
    #[serde(rename = "sourcesContent")]
    sources_content: Option<CappedVec<Option<String>, MAX_SOURCES>>,
    names: Option<CappedVec<String, MAX_NAMES>>,
    mappings: Option<String>,
    #[serde(rename = "ignoreList")]
    ignore_list: Option<CappedVec<u32, MAX_SOURCES>>,
    #[serde(rename = "x_google_ignoreList")]
    google_ignore_list: Option<CappedVec<u32, MAX_SOURCES>>,
    /// The key of the debug-id proposal.
    #[serde(rename = "debugId")]
    debug_id: Option<String>,
    /// The key the Sentry tools also write, for older readers.
    #[serde(rename = "debug_id")]
    legacy_debug_id: Option<String>,
    sections: Option<CappedVec<RawSection, MAX_SECTIONS>>,
}

#[derive(Deserialize)]
struct RawSection {
    offset: Option<RawOffset>,
    map: Option<RawMap>,
    url: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct RawOffset {
    line: u32,
    column: u32,
}

impl SourceMap {
    /// Parses a regular or an index map.
    ///
    /// Fails with a [`SourceMapError`] on anything over a cap, on JSON that
    /// is not a version 3 map, on a malformed or out-of-range `mappings`
    /// entry, on a bad debug id and on a bad section; never panics.
    pub fn parse(bytes: &[u8]) -> Result<Self, SourceMapError> {
        if bytes.len() > MAX_MAP_BYTES {
            return Err(SourceMapError::TooLarge);
        }
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let mut raw: RawMap = serde_json::from_slice(bytes).map_err(|error| {
            if is_over_cap(&error) {
                SourceMapError::TooManyEntries
            } else {
                SourceMapError::NotSourceMap
            }
        })?;
        match raw.sections.take() {
            Some(sections) => index(raw, sections.0),
            None => regular(raw),
        }
    }
}

fn check_version(version: Option<u64>) -> Result<(), SourceMapError> {
    (version == Some(3))
        .then_some(())
        .ok_or(SourceMapError::Version)
}

fn debug_id(raw: &RawMap) -> Result<Option<DebugId>, SourceMapError> {
    let read = |text: &Option<String>| {
        text.as_deref()
            .map(|text| DebugId::parse(text).ok_or(SourceMapError::BadDebugId))
            .transpose()
    };
    match (read(&raw.debug_id)?, read(&raw.legacy_debug_id)?) {
        (Some(new), Some(old)) if new != old => Err(SourceMapError::ConflictingDebugIds),
        (new, old) => Ok(new.or(old)),
    }
}

fn regular(raw: RawMap) -> Result<SourceMap, SourceMapError> {
    check_version(raw.version)?;
    let debug_id = debug_id(&raw)?;
    let (Some(sources), Some(text)) = (raw.sources, raw.mappings) else {
        return Err(SourceMapError::NotSourceMap);
    };
    let root = raw.source_root.as_deref();
    let sources: Vec<Option<String>> = sources
        .0
        .into_iter()
        .map(|source| source.map(|source| with_root(root, source)))
        .collect();
    let mut contents = raw.sources_content.map(|list| list.0).unwrap_or_default();
    contents.resize(sources.len(), None);
    let mut ignored = vec![false; sources.len()];
    let ignore_list = raw.ignore_list.or(raw.google_ignore_list);
    for index in ignore_list.map(|list| list.0).unwrap_or_default() {
        let slot = ignored
            .get_mut(index as usize)
            .ok_or(SourceMapError::BadIgnoreList)?;
        *slot = true;
    }
    let names = raw.names.map(|list| list.0).unwrap_or_default();
    let mappings = mappings::decode(&text, sources.len(), names.len())?;
    Ok(SourceMap {
        debug_id,
        file: raw.file,
        sources,
        contents,
        ignored,
        names,
        mappings,
    })
}

fn index(raw: RawMap, sections: Vec<RawSection>) -> Result<SourceMap, SourceMapError> {
    check_version(raw.version)?;
    if raw.sources.is_some() || raw.mappings.is_some() {
        return Err(SourceMapError::NotSourceMap);
    }
    let mut out = SourceMap {
        debug_id: debug_id(&raw)?,
        file: raw.file,
        sources: Vec::new(),
        contents: Vec::new(),
        ignored: Vec::new(),
        names: Vec::new(),
        mappings: Mappings::default(),
    };
    let mut previous: Option<(u32, u32)> = None;
    for (number, section) in (0u32..).zip(sections) {
        let bad = SourceMapError::BadSection { section: number };
        if section.url.is_some() {
            return Err(bad);
        }
        let (Some(offset), Some(map)) = (section.offset, section.map) else {
            return Err(bad);
        };
        if map.sections.is_some() {
            return Err(bad);
        }
        let start = (offset.line, offset.column);
        let after_last = out
            .mappings
            .last()
            .is_none_or(|(line, segment)| (line, segment.column) < start);
        if previous.is_some_and(|before| start < before) || !after_last {
            return Err(SourceMapError::OverlappingSections { section: number });
        }
        append(&mut out, regular(map)?, start)?;
        previous = Some(start);
    }
    Ok(out)
}

/// Adds the section map `part`, whose generated code starts at `start`.
/// ECMA-426 §10: the line offset moves every mapping, the column offset only
/// those on the section's first line.
fn append(out: &mut SourceMap, part: SourceMap, start: (u32, u32)) -> Result<(), SourceMapError> {
    let (line_offset, column_offset) = start;
    let source_base = out.sources.len();
    let name_base = out.names.len();
    if source_base + part.sources.len() > MAX_SOURCES || name_base + part.names.len() > MAX_NAMES {
        return Err(SourceMapError::TooManyEntries);
    }
    for line in 0..part.mappings.lines() {
        let target = line_offset
            .checked_add(line)
            .ok_or(SourceMapError::TooManyLines)?;
        for (number, segment) in (0u32..).zip(part.mappings.line(line)) {
            let mut moved = *segment;
            if line == 0 {
                moved.column = segment
                    .column
                    .checked_add(column_offset)
                    .filter(|&column| column != NONE)
                    .ok_or(SourceMapError::ValueOutOfRange {
                        line,
                        segment: number,
                    })?;
            }
            // Both bases are under their caps, far below `NONE`.
            if moved.source != NONE {
                moved.source += source_base as u32;
            }
            if moved.name != NONE {
                moved.name += name_base as u32;
            }
            out.mappings.push(target, moved)?;
        }
    }
    out.sources.extend(part.sources);
    out.contents.extend(part.contents);
    out.ignored.extend(part.ignored);
    out.names.extend(part.names);
    Ok(())
}

/// `source` with `root` before it, joined by one `/`; unchanged when there
/// is no root or the source is already an absolute URL.
fn with_root(root: Option<&str>, source: String) -> String {
    match root {
        Some(root) if !root.is_empty() && !has_scheme(&source) => {
            if root.ends_with('/') {
                format!("{root}{source}")
            } else {
                format!("{root}/{source}")
            }
        }
        _ => source,
    }
}

/// Whether `text` starts with a URL scheme such as `webpack:` or `https:`.
fn has_scheme(text: &str) -> bool {
    text.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}
