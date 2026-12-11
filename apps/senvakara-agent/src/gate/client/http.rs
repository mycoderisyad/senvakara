//! The answer the gate streams back from Docker: a response head read
//! with a cap, and a body reader for `Content-Length`, chunked and
//! read-to-close bodies. Docker sends its streams (logs, events) chunked.

use std::io::{self, BufRead, Read};

/// Longest response head accepted.
pub(super) const MAX_HEAD: usize = 16 * 1024;

/// Longest chunk-size line or trailer line accepted.
const MAX_CHUNK_LINE: usize = 256;

/// Most trailer lines after the last chunk.
const MAX_TRAILERS: usize = 32;

/// A parsed response head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Head {
    pub(super) status: u16,
    /// Header names in lowercase, values trimmed.
    pub(super) headers: Vec<(String, String)>,
}

impl Head {
    pub(super) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// How the body is delimited.
    pub(super) fn framing(&self) -> io::Result<Framing> {
        let chunked = self
            .header("transfer-encoding")
            .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
        if chunked {
            return Ok(Framing::Chunked);
        }
        match self.header("content-length") {
            Some(length) => length
                .parse::<u64>()
                .map(Framing::Length)
                .map_err(|_| bad("the Content-Length is not a number")),
            None => Ok(Framing::Close),
        }
    }
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

/// Parses a response head (status line and headers, without the blank
/// line's bytes mattering).
pub(super) fn parse_head(bytes: &[u8]) -> io::Result<Head> {
    let text = std::str::from_utf8(bytes).map_err(|_| bad("the head is not UTF-8"))?;
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let mut words = status_line.splitn(3, ' ');
    let version = words.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") {
        return Err(bad("the answer is not HTTP/1.x"));
    }
    let status = words
        .next()
        .filter(|code| code.len() == 3)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| bad("the status line has no status code"))?;
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| bad("a header line has no colon"))?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    Ok(Head { status, headers })
}

/// How a body ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Framing {
    Length(u64),
    Chunked,
    Close,
}

/// A response body read as plain bytes.
pub(super) struct Body<R: BufRead> {
    inner: R,
    framing: Framing,
    /// Bytes left of a `Content-Length` body or of the current chunk.
    left: u64,
    /// A chunk was read before, so its CRLF comes before the next size.
    after_chunk: bool,
    done: bool,
}

impl<R: BufRead> Body<R> {
    pub(super) fn new(inner: R, framing: Framing) -> Self {
        let left = match framing {
            Framing::Length(length) => length,
            _ => 0,
        };
        Self {
            inner,
            framing,
            left,
            after_chunk: false,
            done: framing == Framing::Length(0),
        }
    }

    /// Reads one line of at most [`MAX_CHUNK_LINE`] bytes, without CRLF.
    fn line(&mut self) -> io::Result<String> {
        let mut line = Vec::new();
        loop {
            let available = self.inner.fill_buf()?;
            if available.is_empty() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            match available.iter().position(|b| *b == b'\n') {
                Some(at) => {
                    line.extend_from_slice(&available[..at]);
                    self.inner.consume(at + 1);
                    break;
                }
                None => {
                    let take = available.len();
                    line.extend_from_slice(available);
                    self.inner.consume(take);
                }
            }
            if line.len() > MAX_CHUNK_LINE {
                return Err(bad("a chunk line is too long"));
            }
        }
        if line.len() > MAX_CHUNK_LINE {
            return Err(bad("a chunk line is too long"));
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        String::from_utf8(line).map_err(|_| bad("a chunk line is not text"))
    }

    /// Moves to the next chunk; false at the end of the body.
    fn next_chunk(&mut self) -> io::Result<bool> {
        if self.after_chunk && !self.line()?.is_empty() {
            return Err(bad("a chunk is longer than its size"));
        }
        let line = self.line()?;
        let size = line.split(';').next().unwrap_or_default().trim();
        if size.is_empty() || size.len() > 16 {
            return Err(bad("a chunk size is malformed"));
        }
        let size = u64::from_str_radix(size, 16).map_err(|_| bad("a chunk size is malformed"))?;
        if size == 0 {
            for _ in 0..MAX_TRAILERS {
                if self.line()?.is_empty() {
                    return Ok(false);
                }
            }
            return Err(bad("too many trailer lines"));
        }
        self.left = size;
        self.after_chunk = true;
        Ok(true)
    }
}

impl<R: BufRead> Read for Body<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        match self.framing {
            Framing::Close => self.inner.read(buf),
            Framing::Length(_) | Framing::Chunked => {
                if self.left == 0 && (self.framing != Framing::Chunked || !self.next_chunk()?) {
                    self.done = true;
                    return Ok(0);
                }
                let want = buf
                    .len()
                    .min(usize::try_from(self.left).unwrap_or(usize::MAX));
                let read = self.inner.read(&mut buf[..want])?;
                if read == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                self.left -= read as u64;
                if self.left == 0 && matches!(self.framing, Framing::Length(_)) {
                    self.done = true;
                }
                Ok(read)
            }
        }
    }
}

/// Reads at most `cap` bytes of `body`; `None` when it is longer.
pub(super) fn read_capped(body: &mut impl Read, cap: usize) -> io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    body.take(cap as u64 + 1).read_to_end(&mut out)?;
    Ok((out.len() <= cap).then_some(out))
}
