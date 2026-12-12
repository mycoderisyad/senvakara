//! Just enough HTTP/1.1 for the intake listener (RFC 9112): one request
//! per connection, a strict head, `Content-Length` or chunked bodies read
//! up to a cap, and answers that always close the connection.
//!
//! Strict where leniency is how requests get smuggled past a proxy: no
//! folded headers, no space before the colon, no `Transfer-Encoding`
//! other than `chunked`, never both it and `Content-Length`, one
//! `Content-Length` only, no bare CR. Lines may end in CRLF or LF.

use std::fmt;
use std::io::{self, BufRead, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use senvakara_monitor_core::envelope::Answer;

/// Longest request line or header line, with its line end.
pub(crate) const MAX_LINE: usize = 8 * 1024;
/// Most header lines (trailers of a chunked body count too).
pub(crate) const MAX_HEADERS: usize = 64;
/// Most bytes of all header lines together.
pub(crate) const MAX_HEAD_BYTES: usize = 32 * 1024;
/// Most hex digits of a chunk size: 8 is 4 GiB, far past any cap.
const MAX_CHUNK_DIGITS: usize = 8;

/// Why a request was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HttpError {
    /// Malformed; the text is for tests and the log, never sent.
    Bad(&'static str),
    UriTooLong,
    HeadTooLarge,
    /// An `Expect` other than `100-continue`.
    Expectation,
    /// The peer went quiet past a time-out or the request deadline.
    TimedOut,
    /// The peer closed the connection or it failed.
    Gone,
}

impl HttpError {
    /// The status to answer with; `None` when there is no one to answer.
    pub(crate) fn status(self) -> Option<u16> {
        match self {
            HttpError::Bad(_) => Some(400),
            HttpError::UriTooLong => Some(414),
            HttpError::HeadTooLarge => Some(431),
            HttpError::Expectation => Some(417),
            HttpError::TimedOut => Some(408),
            HttpError::Gone => None,
        }
    }
}

fn io_error(error: &io::Error) -> HttpError {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => HttpError::TimedOut,
        _ => HttpError::Gone,
    }
}

/// Reads from the socket with a per-read time-out that never runs past
/// the request's deadline, so a client sending a byte at a time cannot
/// hold a worker longer than the deadline.
pub(crate) struct DeadlineReader<'a> {
    pub(crate) stream: &'a TcpStream,
    pub(crate) io_timeout: Duration,
    pub(crate) deadline: Instant,
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream
            .set_read_timeout(Some(left.min(self.io_timeout)))?;
        let mut stream = self.stream;
        stream.read(buf)
    }
}

/// How the body is framed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyKind {
    Empty,
    Length(u64),
    Chunked,
}

/// A request head. Header names are lowercase. Its `Debug` shows no
/// header value (an upload token rides in `authorization`) and no
/// heartbeat token (`/hb/<token>`).
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) target: String,
    headers: Vec<(String, String)>,
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let target = match self.target.strip_prefix("/hb/") {
            Some(_) => "/hb/<redacted>",
            None => self.target.as_str(),
        };
        let names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("target", &target)
            .field("headers", &names)
            .finish()
    }
}

impl Request {
    /// The value of the only header `name`; a repeated one is malformed.
    pub(crate) fn header<'a>(&'a self, name: &'a str) -> Result<Option<&'a str>, HttpError> {
        let mut found = self.headers_named(name);
        let first = found.next();
        if found.next().is_some() {
            return Err(HttpError::Bad("a header that may appear once is repeated"));
        }
        Ok(first)
    }

    pub(crate) fn headers_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.headers
            .iter()
            .filter(move |(found, _)| found == name)
            .map(|(_, value)| value.as_str())
    }

    /// How the body is framed.
    pub(crate) fn body_kind(&self) -> Result<BodyKind, HttpError> {
        let length = self.header("content-length")?;
        match self.header("transfer-encoding")? {
            Some(_) if length.is_some() => {
                Err(HttpError::Bad("both Transfer-Encoding and Content-Length"))
            }
            Some(coding) if coding.eq_ignore_ascii_case("chunked") => Ok(BodyKind::Chunked),
            Some(_) => Err(HttpError::Bad("a transfer coding other than chunked")),
            None => match length {
                None => Ok(BodyKind::Empty),
                Some(text) if !text.is_empty() && text.len() <= 19 => text
                    .bytes()
                    .all(|b| b.is_ascii_digit())
                    .then(|| text.parse().ok())
                    .flatten()
                    .map(BodyKind::Length)
                    .ok_or(HttpError::Bad("Content-Length is not a number")),
                Some(_) => Err(HttpError::Bad("Content-Length is not a number")),
            },
        }
    }

    /// Whether the client waits for `100 Continue` before the body.
    pub(crate) fn expects_continue(&self) -> Result<bool, HttpError> {
        match self.header("expect")? {
            None => Ok(false),
            Some(value) if value.eq_ignore_ascii_case("100-continue") => Ok(true),
            Some(_) => Err(HttpError::Expectation),
        }
    }

    /// The path without the query.
    pub(crate) fn path(&self) -> &str {
        self.target
            .split_once('?')
            .map_or(self.target.as_str(), |(path, _)| path)
    }
}

/// Reads one line of at most `max` bytes without its line end. A line
/// past `max` is `too_long`.
fn read_line(
    reader: &mut impl BufRead,
    max: usize,
    too_long: HttpError,
) -> Result<Vec<u8>, HttpError> {
    let mut line = Vec::new();
    loop {
        let buffer = reader.fill_buf().map_err(|error| io_error(&error))?;
        if buffer.is_empty() {
            return Err(HttpError::Gone);
        }
        let (taken, done) = match buffer.iter().position(|&b| b == b'\n') {
            Some(end) => (end + 1, true),
            None => (buffer.len(), false),
        };
        if line.len() + taken > max {
            return Err(too_long);
        }
        line.extend_from_slice(buffer.get(..taken).unwrap_or_default());
        reader.consume(taken);
        if done {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.contains(&b'\r') {
                return Err(HttpError::Bad("a bare CR in a line"));
            }
            return Ok(line);
        }
    }
}

fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

/// Reads the request line and the headers.
pub(crate) fn read_head(reader: &mut impl BufRead) -> Result<Request, HttpError> {
    let mut line = read_line(reader, MAX_LINE, HttpError::UriTooLong)?;
    if line.is_empty() {
        // RFC 9112 §2.2: one empty line before the request line is ignored.
        line = read_line(reader, MAX_LINE, HttpError::UriTooLong)?;
    }
    let text = std::str::from_utf8(&line).map_err(|_| HttpError::Bad("request line"))?;
    let mut parts = text.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(HttpError::Bad("request line"));
    };
    if method.is_empty() || method.len() > 16 || !method.bytes().all(is_tchar) {
        return Err(HttpError::Bad("method"));
    }
    if !target.starts_with('/') || !target.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(HttpError::Bad("target"));
    }
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(HttpError::Bad("version"));
    }
    let headers = read_fields(reader)?;
    Ok(Request {
        method: method.to_owned(),
        target: target.to_owned(),
        headers,
    })
}

/// Header lines up to the empty line: the head's, or a chunked body's
/// trailers.
fn read_fields(reader: &mut impl BufRead) -> Result<Vec<(String, String)>, HttpError> {
    let mut headers = Vec::new();
    let mut bytes = 0;
    loop {
        let line = read_line(reader, MAX_LINE, HttpError::HeadTooLarge)?;
        if line.is_empty() {
            return Ok(headers);
        }
        bytes += line.len() + 2;
        if bytes > MAX_HEAD_BYTES || headers.len() == MAX_HEADERS {
            return Err(HttpError::HeadTooLarge);
        }
        if line.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            return Err(HttpError::Bad("a folded header line"));
        }
        let colon = line
            .iter()
            .position(|&b| b == b':')
            .ok_or(HttpError::Bad("a header line without a colon"))?;
        let (name, value) = line.split_at(colon);
        if name.is_empty() || !name.iter().copied().all(is_tchar) {
            return Err(HttpError::Bad("a header name"));
        }
        let value = value.get(1..).unwrap_or_default();
        let value = value.trim_ascii();
        if value.iter().any(|&b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return Err(HttpError::Bad("a control character in a header value"));
        }
        let value = std::str::from_utf8(value).map_err(|_| HttpError::Bad("header value"))?;
        let name = String::from_utf8_lossy(name).to_ascii_lowercase();
        headers.push((name, value.to_owned()));
    }
}

/// Reads the body, keeping at most `cap + 1` bytes: one byte more than the
/// cap says the body is too large without reading the rest of it.
pub(crate) fn read_body(
    reader: &mut impl BufRead,
    kind: BodyKind,
    cap: usize,
) -> Result<Vec<u8>, HttpError> {
    let keep = cap.saturating_add(1);
    let mut body = Vec::new();
    match kind {
        BodyKind::Empty => {}
        BodyKind::Length(length) => {
            let wanted = usize::try_from(length).unwrap_or(usize::MAX).min(keep);
            read_exact_into(reader, wanted, &mut body)?;
        }
        BodyKind::Chunked => loop {
            let line = read_line(reader, MAX_LINE, HttpError::Bad("a chunk size line"))?;
            let size = line
                .split(|&b| b == b';')
                .next()
                .unwrap_or_default()
                .trim_ascii();
            if size.is_empty()
                || size.len() > MAX_CHUNK_DIGITS
                || !size.iter().all(u8::is_ascii_hexdigit)
            {
                return Err(HttpError::Bad("a chunk size"));
            }
            let size = std::str::from_utf8(size)
                .ok()
                .and_then(|hex| usize::from_str_radix(hex, 16).ok())
                .ok_or(HttpError::Bad("a chunk size"))?;
            if size == 0 {
                read_fields(reader)?;
                break;
            }
            let room = keep - body.len();
            read_exact_into(reader, size.min(room), &mut body)?;
            if body.len() == keep {
                break;
            }
            let end = read_line(reader, 2, HttpError::Bad("a chunk end"))?;
            if !end.is_empty() {
                return Err(HttpError::Bad("a chunk end"));
            }
        },
    }
    Ok(body)
}

fn read_exact_into(
    reader: &mut impl BufRead,
    wanted: usize,
    body: &mut Vec<u8>,
) -> Result<(), HttpError> {
    let start = body.len();
    body.resize(start + wanted, 0);
    let target = body.get_mut(start..).unwrap_or_default();
    reader
        .read_exact(target)
        .map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => HttpError::Gone,
            _ => io_error(&error),
        })
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Content Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        417 => "Expectation Failed",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

/// Headers this module writes itself and never copies from an answer.
const OWN_HEADERS: [&str; 3] = ["content-length", "connection", "transfer-encoding"];

/// Writes `answer` and asks the client to close. `head_only` leaves the
/// body out (a HEAD request).
pub(crate) fn write_answer(
    out: &mut impl Write,
    answer: &Answer,
    head_only: bool,
) -> io::Result<()> {
    let mut text = format!(
        "HTTP/1.1 {} {}\r\n",
        answer.status,
        reason_phrase(answer.status)
    );
    for (name, value) in &answer.headers {
        let own = OWN_HEADERS.iter().any(|own| name.eq_ignore_ascii_case(own));
        if own || value.contains(['\r', '\n']) {
            continue;
        }
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        answer.body.len()
    ));
    if !head_only {
        text.push_str(&answer.body);
    }
    out.write_all(text.as_bytes())?;
    out.flush()
}

/// Tells a client that waits for it to send the body.
pub(crate) fn write_continue(out: &mut impl Write) -> io::Result<()> {
    out.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    out.flush()
}

/// An answer with a plain-text body and nothing taken from the request.
pub(crate) fn plain(status: u16, body: &str) -> Answer {
    Answer {
        status,
        headers: if body.is_empty() {
            Vec::new()
        } else {
            vec![("Content-Type", "text/plain; charset=utf-8".to_owned())]
        },
        body: body.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn head(text: &str) -> Result<Request, HttpError> {
        read_head(&mut Cursor::new(text.as_bytes().to_vec()))
    }

    #[test]
    fn a_plain_head_is_read_with_lowercase_names() {
        let request = head("POST /hb/x?a=1 HTTP/1.1\r\nHost: h\r\nX-A:  v \r\n\r\n").unwrap();
        assert_eq!((request.method.as_str(), request.path()), ("POST", "/hb/x"));
        assert_eq!(request.header("x-a"), Ok(Some("v")));
        assert_eq!(request.body_kind(), Ok(BodyKind::Empty));
    }

    #[test]
    fn debug_output_hides_heartbeat_tokens_and_header_values() {
        let token = "0123456789abcdef0123456789abcdef";
        let upload = "svk_upload_feedfacefeedfacefeedface";
        let text = format!(
            "POST /hb/{token} HTTP/1.1\r\nAuthorization: Bearer {upload}\r\nHost: h\r\n\r\n"
        );
        let printed = format!("{:?}", head(&text).unwrap());
        assert!(!printed.contains(token), "{printed}");
        assert!(!printed.contains(upload), "{printed}");
        assert!(printed.contains("/hb/<redacted>") && printed.contains("authorization"));
        let envelope = head("POST /api/3/envelope/ HTTP/1.1\r\n\r\n").unwrap();
        assert!(format!("{envelope:?}").contains("/api/3/envelope/"));
    }

    #[test]
    fn smuggling_shapes_are_refused() {
        for text in [
            "GET / HTTP/1.1\r\nA: b\r\n c\r\n\r\n",
            "GET / HTTP/1.1\r\nA : b\r\n\r\n",
            "GET / HTTP/1.1\r\nA: b\rc\r\n\r\n",
            "GET http://x/ HTTP/1.1\r\n\r\n",
            "GET / HTTP/2.0\r\n\r\n",
            "GET  / HTTP/1.1\r\n\r\n",
        ] {
            assert!(matches!(head(text), Err(HttpError::Bad(_))), "{text:?}");
        }
        for text in [
            "POST / HTTP/1.1\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n",
            "POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n",
            "POST / HTTP/1.1\r\nContent-Length: +1\r\n\r\n",
            "POST / HTTP/1.1\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
        ] {
            let request = head(text).unwrap();
            assert!(
                matches!(request.body_kind(), Err(HttpError::Bad(_))),
                "{text:?}"
            );
        }
    }

    #[test]
    fn long_lines_and_many_headers_are_refused_by_size() {
        let long = format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(MAX_LINE));
        assert_eq!(head(&long), Err(HttpError::UriTooLong));
        let many = format!(
            "GET / HTTP/1.1\r\n{}\r\n",
            "A: b\r\n".repeat(MAX_HEADERS + 1)
        );
        assert_eq!(head(&many), Err(HttpError::HeadTooLarge));
        let big = format!(
            "GET / HTTP/1.1\r\n{}\r\n",
            format!("A: {}\r\n", "b".repeat(MAX_LINE - 10)).repeat(5)
        );
        assert_eq!(head(&big), Err(HttpError::HeadTooLarge));
    }

    #[test]
    fn chunked_bodies_are_joined_and_cut_one_byte_past_the_cap() {
        let mut chunked =
            Cursor::new(b"5;x=y\r\nhello\r\n6\r\n world\r\n0\r\nT: v\r\n\r\n".to_vec());
        let body = read_body(&mut chunked, BodyKind::Chunked, 100).unwrap();
        assert_eq!(body, b"hello world");
        let mut chunked = Cursor::new(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n".to_vec());
        assert_eq!(
            read_body(&mut chunked, BodyKind::Chunked, 7).unwrap(),
            b"hello wo"
        );
        let mut sized = Cursor::new(b"hello world".to_vec());
        assert_eq!(
            read_body(&mut sized, BodyKind::Length(11), 4).unwrap(),
            b"hello"
        );
        let mut bad = Cursor::new(b"zz\r\n".to_vec());
        assert!(read_body(&mut bad, BodyKind::Chunked, 10).is_err());
        let mut short = Cursor::new(b"hel".to_vec());
        assert_eq!(
            read_body(&mut short, BodyKind::Length(5), 10),
            Err(HttpError::Gone)
        );
    }

    #[test]
    fn answers_always_close_and_never_copy_framing_headers() {
        let mut answer = plain(200, "ok");
        answer.headers.push(("Connection", "keep-alive".to_owned()));
        answer
            .headers
            .push(("X-Bad", "a\r\nInjected: 1".to_owned()));
        let mut out = Vec::new();
        write_answer(&mut out, &answer, false).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(text.contains("Connection: close\r\n"));
        assert!(!text.contains("keep-alive") && !text.contains("Injected"));
        assert!(text.ends_with("Content-Length: 2\r\nConnection: close\r\n\r\nok"));
    }
}
