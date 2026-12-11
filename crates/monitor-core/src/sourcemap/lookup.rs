//! From a generated position to the original one, and the original source
//! lines around it.

use super::mappings::NONE;
use super::SourceMap;

/// Lines of context kept before and after the original line, as many as
/// the event normaliser keeps for frames the SDK sends.
pub const CONTEXT_LINES: usize = 5;
/// Bytes of one context line; longer lines are cut on a character boundary.
pub const MAX_CONTEXT_LINE: usize = 1024;

/// An original position. Line and column count from 0, as in the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token<'a> {
    /// Index into [`SourceMap::sources`].
    pub source_index: usize,
    /// The source name with `sourceRoot` applied; `None` for a `null` entry.
    pub source: Option<&'a str>,
    /// Original line, from 0.
    pub line: u32,
    /// Original column, from 0.
    pub column: u32,
    /// The name the segment carries, if any.
    pub name: Option<&'a str>,
}

/// Original source lines around a position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceContext {
    /// Up to [`CONTEXT_LINES`] lines before, the nearest last.
    pub pre: Vec<String>,
    /// The line itself.
    pub line: String,
    /// Up to [`CONTEXT_LINES`] lines after.
    pub post: Vec<String>,
}

impl SourceMap {
    /// The original position of generated `line` and `column`, both from 0
    /// (a Sentry frame's `lineno - 1` and `colno - 1`). Columns are UTF-16
    /// code units, as in JavaScript stack traces and in maps.
    ///
    /// The rule for a column between two segments: the segment with the
    /// greatest column not after it on the same generated line (the
    /// greatest lower bound), because a segment covers the generated code
    /// from its column up to the next segment. `None` when the line has no
    /// segment at or before the column, or that segment has no original
    /// position (a one-field segment: generated code with no source).
    pub fn lookup(&self, line: u32, column: u32) -> Option<Token<'_>> {
        let segments = self.mappings.line(line);
        let after = segments.partition_point(|segment| segment.column <= column);
        let segment = segments.get(after.checked_sub(1)?)?;
        if segment.source == NONE {
            return None;
        }
        let source_index = segment.source as usize;
        Some(Token {
            source_index,
            source: self.sources.get(source_index)?.as_deref(),
            line: segment.line,
            column: segment.original_column,
            name: match segment.name {
                NONE => None,
                index => self.names.get(index as usize).map(String::as_str),
            },
        })
    }

    /// The original text of source `index`, when `sourcesContent` has it.
    pub fn source_content(&self, index: usize) -> Option<&str> {
        self.contents.get(index)?.as_deref()
    }

    /// The original line `line` (from 0) of source `index`, with up to
    /// [`CONTEXT_LINES`] lines on each side, from `sourcesContent`. `None`
    /// when the map has no content for the source or the line is past its
    /// end. Lines end at `\n`; a `\r` before it is dropped.
    pub fn source_context(&self, index: usize, line: u32) -> Option<SourceContext> {
        let content = self.source_content(index)?;
        // A final line break ends the last line; it does not start one.
        let content = content.strip_suffix('\n').unwrap_or(content);
        let line = line as usize;
        let first = line.saturating_sub(CONTEXT_LINES);
        let mut lines = content.split('\n').skip(first).map(clean);
        let pre: Vec<String> = lines.by_ref().take(line - first).collect();
        if pre.len() < line - first {
            return None;
        }
        let own = lines.next()?;
        let post = lines.take(CONTEXT_LINES).collect();
        Some(SourceContext {
            pre,
            line: own,
            post,
        })
    }
}

/// A context line without its `\r`, cut to [`MAX_CONTEXT_LINE`] bytes.
fn clean(line: &str) -> String {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let mut end = MAX_CONTEXT_LINE.min(line.len());
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line.get(..end).unwrap_or_default().to_owned()
}
