//! The decoded `mappings` field: one compact record per segment, grouped by
//! generated line (ECMA-426 §9.2).
//!
//! A segment costs 20 bytes and a generated line 4, so the decoded form of a
//! map is of the same order as its text: a segment takes at least two
//! characters of `mappings` and usually five to eight.

use super::vlq::{self, VlqError};
use super::{SourceMapError, MAX_LINES, MAX_MAPPINGS};

/// Marks a field a segment does not have.
pub(super) const NONE: u32 = u32::MAX;

/// One segment, with every field absolute. Original fields are [`NONE`] in a
/// one-field segment (generated code with no original), and `name` is
/// [`NONE`] in a four-field one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Segment {
    pub(super) column: u32,
    pub(super) source: u32,
    pub(super) line: u32,
    pub(super) original_column: u32,
    pub(super) name: u32,
}

/// Every segment in generated order, sorted by column within each line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Mappings {
    segments: Vec<Segment>,
    /// Index of the first segment of each line, plus the total at the end.
    line_starts: Vec<u32>,
}

impl Mappings {
    /// The segments of generated line `line` (from 0), empty past the end.
    pub(super) fn line(&self, line: u32) -> &[Segment] {
        let at = |n: usize| self.line_starts.get(n).map(|&i| i as usize);
        let index = line as usize;
        match (at(index), at(index + 1)) {
            (Some(start), Some(end)) => self.segments.get(start..end).unwrap_or_default(),
            _ => &[],
        }
    }

    /// Number of segments.
    pub(super) fn len(&self) -> usize {
        self.segments.len()
    }

    /// Number of generated lines, counting empty ones.
    pub(super) fn lines(&self) -> u32 {
        self.line_starts.len().saturating_sub(1) as u32
    }

    /// The last segment and its line, `None` when there is none.
    pub(super) fn last(&self) -> Option<(u32, Segment)> {
        let segment = *self.segments.last()?;
        let total = self.segments.len() as u32;
        // The last line whose start lies before the end holds it.
        let line = self.line_starts.iter().rposition(|&start| start < total)?;
        Some((line as u32, segment))
    }

    /// Adds `segment` on generated line `line`, which must not be below the
    /// line of the previous push; lines in between are left empty.
    pub(super) fn push(&mut self, line: u32, segment: Segment) -> Result<(), SourceMapError> {
        if self.segments.len() >= MAX_MAPPINGS {
            return Err(SourceMapError::TooManyMappings);
        }
        self.open_line(line)?;
        self.segments.push(segment);
        self.close();
        Ok(())
    }

    /// Makes sure lines up to `line` exist.
    pub(super) fn open_line(&mut self, line: u32) -> Result<(), SourceMapError> {
        if line as usize >= MAX_LINES {
            return Err(SourceMapError::TooManyLines);
        }
        if self.line_starts.is_empty() {
            self.line_starts.push(0);
        }
        let total = self.segments.len() as u32;
        while self.lines() <= line {
            self.line_starts.push(total);
        }
        Ok(())
    }

    /// Moves the end marker to the current total.
    fn close(&mut self) {
        if let Some(end) = self.line_starts.last_mut() {
            *end = self.segments.len() as u32;
        }
    }

    /// Sorts the segments of the last line by column. Generators emit them
    /// sorted; a map that does not is still read the same way.
    fn sort_last_line(&mut self) {
        let start = self
            .line_starts
            .len()
            .checked_sub(2)
            .and_then(|i| self.line_starts.get(i))
            .map_or(0, |&i| i as usize);
        if let Some(line) = self.segments.get_mut(start..) {
            if !line.is_sorted_by_key(|s| s.column) {
                line.sort_by_key(|s| s.column);
            }
        }
    }
}

/// Running values of the relative fields (ECMA-426 §9.2.1): the generated
/// column restarts on each line, the others run on across lines.
#[derive(Default)]
struct State {
    column: i64,
    source: i64,
    line: i64,
    original_column: i64,
    name: i64,
}

/// Decodes `text` for a map with `sources` sources and `names` names.
///
/// Fails on a byte outside the alphabet, a value cut short or over 32 bits,
/// an empty segment or one of 2, 3 or more than 5 fields, a field that runs
/// below zero or past `u32`, an index past `sources` or `names`, and on more
/// than [`MAX_MAPPINGS`] segments or [`MAX_LINES`] lines.
pub(super) fn decode(text: &str, sources: usize, names: usize) -> Result<Mappings, SourceMapError> {
    let bytes = text.as_bytes();
    let mut out = Mappings::default();
    let mut state = State::default();
    let mut line: u32 = 0;
    let mut segment: u32 = 0;
    let mut pos = 0;
    out.open_line(0)?;
    loop {
        match bytes.get(pos) {
            None => break,
            Some(b';') => {
                out.sort_last_line();
                pos += 1;
                line = line.checked_add(1).ok_or(SourceMapError::TooManyLines)?;
                out.open_line(line)?;
                state.column = 0;
                segment = 0;
                continue;
            }
            Some(b',') => return Err(bad_segment(line, segment)),
            Some(_) => {}
        }
        let mut fields = [0i64; 5];
        let mut count = 0;
        while !matches!(bytes.get(pos), None | Some(b',' | b';')) {
            let slot = fields
                .get_mut(count)
                .ok_or_else(|| bad_segment(line, segment))?;
            *slot = vlq::decode(bytes, &mut pos).map_err(|_: VlqError| bad_vlq(line, segment))?;
            count += 1;
        }
        let decoded = apply(&mut state, &fields, count, sources, names)
            .map_err(|kind| kind(line, segment))?;
        out.push(line, decoded)?;
        segment += 1;
        if bytes.get(pos) == Some(&b',') {
            pos += 1;
            if matches!(bytes.get(pos), None | Some(b',' | b';')) {
                return Err(bad_segment(line, segment));
            }
        }
    }
    out.sort_last_line();
    Ok(out)
}

fn bad_segment(line: u32, segment: u32) -> SourceMapError {
    SourceMapError::BadSegment { line, segment }
}

fn bad_vlq(line: u32, segment: u32) -> SourceMapError {
    SourceMapError::BadVlq { line, segment }
}

fn out_of_range(line: u32, segment: u32) -> SourceMapError {
    SourceMapError::ValueOutOfRange { line, segment }
}

fn index_out_of_range(line: u32, segment: u32) -> SourceMapError {
    SourceMapError::IndexOutOfRange { line, segment }
}

type ErrorAt = fn(u32, u32) -> SourceMapError;

/// Adds the relative `fields` to `state` and returns the absolute segment.
fn apply(
    state: &mut State,
    fields: &[i64; 5],
    count: usize,
    sources: usize,
    names: usize,
) -> Result<Segment, ErrorAt> {
    let [column, source, line, original_column, name] = *fields;
    if !matches!(count, 1 | 4 | 5) {
        return Err(bad_segment);
    }
    state.column += column;
    let mut segment = Segment {
        column: absolute(state.column)?,
        source: NONE,
        line: NONE,
        original_column: NONE,
        name: NONE,
    };
    if count == 1 {
        return Ok(segment);
    }
    state.source += source;
    state.line += line;
    state.original_column += original_column;
    segment.source = absolute(state.source)?;
    segment.line = absolute(state.line)?;
    segment.original_column = absolute(state.original_column)?;
    if segment.source as usize >= sources {
        return Err(index_out_of_range);
    }
    if count == 5 {
        state.name += name;
        segment.name = absolute(state.name)?;
        if segment.name as usize >= names {
            return Err(index_out_of_range);
        }
    }
    Ok(segment)
}

/// `value` as a field: from 0 to just below [`NONE`].
fn absolute(value: i64) -> Result<u32, ErrorAt> {
    u32::try_from(value)
        .ok()
        .filter(|&v| v != NONE)
        .ok_or(out_of_range as ErrorAt)
}
