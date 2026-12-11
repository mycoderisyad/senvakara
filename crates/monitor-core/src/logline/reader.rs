//! Splitting command output into capped lines, and reading them as one
//! source.

use super::{
    parse_container_line, parse_file_line, parse_journal_json, FileClock, LineError, LogLine,
    Origin, Stream, Timestamp, MAX_RAW_LINE_BYTES,
};

/// One line as read, without its newline.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawLine {
    /// At most the splitter's limit of bytes.
    pub bytes: Vec<u8>,
    /// Bytes the line took in the source, its newline included, so file
    /// offsets stay exact when the line was cut.
    pub len: u64,
    /// The line was longer than the limit and its end was dropped.
    pub cut: bool,
}

/// Splits chunks of output into lines of at most [`MAX_RAW_LINE_BYTES`].
/// The rest of a longer line is dropped as it arrives, so memory stays
/// bounded whatever the source sends.
#[derive(Debug)]
pub struct LineSplitter {
    current: RawLine,
    max: usize,
    skip: u64,
}

impl Default for LineSplitter {
    fn default() -> Self {
        LineSplitter::new()
    }
}

impl LineSplitter {
    pub fn new() -> LineSplitter {
        LineSplitter::with_max(MAX_RAW_LINE_BYTES)
    }

    pub fn with_max(max: usize) -> LineSplitter {
        LineSplitter {
            current: RawLine::default(),
            max,
            skip: 0,
        }
    }

    /// Drops the next `bytes` bytes of input, such as the
    /// [`discard_prefix`](crate::logquery::SourceCommand::discard_prefix)
    /// of a block-aligned file read.
    pub fn skip(&mut self, bytes: u64) {
        self.skip = self.skip.saturating_add(bytes);
    }

    /// Takes the next chunk and returns the lines it completed.
    pub fn push(&mut self, mut chunk: &[u8]) -> Vec<RawLine> {
        let skipped = usize::try_from(self.skip).map_or(chunk.len(), |s| s.min(chunk.len()));
        self.skip -= skipped as u64;
        chunk = &chunk[skipped..];
        let mut lines = Vec::new();
        while !chunk.is_empty() {
            let newline = chunk.iter().position(|b| *b == b'\n');
            let piece = &chunk[..newline.unwrap_or(chunk.len())];
            let room = self.max.saturating_sub(self.current.bytes.len());
            self.current
                .bytes
                .extend_from_slice(&piece[..piece.len().min(room)]);
            self.current.cut |= piece.len() > room;
            self.current.len += piece.len() as u64;
            match newline {
                Some(at) => {
                    self.current.len += 1;
                    lines.push(std::mem::take(&mut self.current));
                    chunk = &chunk[at + 1..];
                }
                None => chunk = &[],
            }
        }
        lines
    }

    /// The last line when the output did not end with a newline. For a file
    /// that is still being written, the caller may leave it for the next
    /// read instead of reading it now.
    pub fn finish(self) -> Option<RawLine> {
        (self.current.len > 0).then_some(self.current)
    }
}

/// Reads the raw lines of one source read into [`LogLine`]s, keeping what a
/// source needs between lines (a file's offset and last timestamp).
#[derive(Debug, Clone)]
pub struct LineReader {
    origin: Origin,
    source: Source,
}

#[derive(Debug, Clone)]
enum Source {
    Journal,
    Container {
        name: String,
        stream: Option<Stream>,
    },
    File {
        path: String,
        clock: FileClock,
        offset: u64,
        previous: Option<Timestamp>,
        skip_first: bool,
    },
}

impl LineReader {
    /// Output of `journalctl --output=json`.
    pub fn journal(origin: Origin) -> LineReader {
        LineReader {
            origin,
            source: Source::Journal,
        }
    }

    /// Output of `docker logs --timestamps` for one container and, when the
    /// pipes were kept apart, one stream.
    pub fn container(origin: Origin, name: &str, stream: Option<Stream>) -> LineReader {
        LineReader {
            origin,
            source: Source::Container {
                name: name.to_string(),
                stream,
            },
        }
    }

    /// Bytes of a file read from `start_offset`. When the read did not start
    /// at a line start (a window at the end of the file), the first line is
    /// a fragment and is skipped.
    pub fn file(
        origin: Origin,
        path: &str,
        clock: FileClock,
        start_offset: u64,
        starts_mid_line: bool,
    ) -> LineReader {
        LineReader {
            origin,
            source: Source::File {
                path: path.to_string(),
                clock,
                offset: start_offset,
                previous: None,
                skip_first: starts_mid_line,
            },
        }
    }

    /// Reads the next raw line. Fails for a line the source's parser
    /// refuses, a journald line that was cut, or the fragment a file read
    /// started in.
    pub fn read(&mut self, raw: &RawLine) -> Result<LogLine, LineError> {
        match &mut self.source {
            Source::Journal if raw.cut => Err(LineError::Cut),
            Source::Journal => parse_journal_json(&raw.bytes, &self.origin),
            Source::Container { name, stream } => {
                parse_container_line(&raw.bytes, name, *stream, &self.origin)
            }
            Source::File {
                path,
                clock,
                offset,
                previous,
                skip_first,
            } => {
                *offset = offset.saturating_add(raw.len);
                if std::mem::take(skip_first) {
                    return Err(LineError::PartialLine);
                }
                let mut line =
                    parse_file_line(&raw.bytes, path, clock, *previous, *offset, &self.origin);
                line.truncated |= raw.cut;
                *previous = Some(line.time);
                Ok(line)
            }
        }
    }
}
