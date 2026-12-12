//! Reading the client's request head, strictly. The gate forwards none of
//! it; it only needs the method and the target, and refuses any head that a
//! proxy and Docker could read in two ways (request smuggling): a body by
//! `Content-Length` or `Transfer-Encoding`, folded or malformed lines, bare
//! CR or LF, a protocol upgrade.

use std::fmt;

/// Longest head accepted, request line and headers together.
pub const MAX_HEAD: usize = 8 * 1024;

/// Most header lines accepted.
pub const MAX_HEADERS: usize = 32;

/// The parts of a head the gate uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub method: String,
    pub target: String,
}

/// Why a head was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadError {
    TooLong,
    /// The bytes do not end with the blank line after the headers.
    Unterminated,
    /// Bytes follow the head: a body or a second request.
    Trailing,
    Malformed(&'static str),
    /// A header the gate never accepts.
    Forbidden(&'static str),
}

impl fmt::Display for HeadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => write!(f, "the request head is longer than {MAX_HEAD} bytes"),
            Self::Unterminated => f.write_str("the request head did not end"),
            Self::Trailing => f.write_str("a request body or a second request is not accepted"),
            Self::Malformed(why) => write!(f, "malformed request head: {why}"),
            Self::Forbidden(name) => write!(f, "the header {name} is not accepted"),
        }
    }
}

/// Where the head ends (just past the blank line), if it has ended.
pub(crate) fn head_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|at| at + 4)
}

/// Parses exactly one request head: `bytes` must end with the blank line
/// and hold nothing after it.
pub fn parse_head(bytes: &[u8]) -> Result<Head, HeadError> {
    if bytes.len() > MAX_HEAD {
        return Err(HeadError::TooLong);
    }
    let end = head_end(bytes).ok_or(HeadError::Unterminated)?;
    if end != bytes.len() {
        return Err(HeadError::Trailing);
    }
    let text =
        std::str::from_utf8(&bytes[..end - 4]).map_err(|_| HeadError::Malformed("not ASCII"))?;
    if !text.is_ascii() {
        return Err(HeadError::Malformed("not ASCII"));
    }
    let mut lines = text.split("\r\n");
    let request = lines.next().unwrap_or_default();
    if request.contains(['\r', '\n']) {
        return Err(HeadError::Malformed("a bare CR or LF"));
    }
    let parts: Vec<&str> = request.split(' ').collect();
    let [method, target, version] = parts.as_slice() else {
        return Err(HeadError::Malformed(
            "the request line is not METHOD TARGET VERSION",
        ));
    };
    if method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(HeadError::Malformed("the method is not a plain word"));
    }
    if !matches!(*version, "HTTP/1.1" | "HTTP/1.0") {
        return Err(HeadError::Malformed("the version is not HTTP/1.1"));
    }
    let mut count = 0;
    let mut host = false;
    for line in lines {
        count += 1;
        if count > MAX_HEADERS {
            return Err(HeadError::Malformed("too many header lines"));
        }
        check_header(line, &mut host)?;
    }
    Ok(Head {
        method: method.to_string(),
        target: target.to_string(),
    })
}

fn check_header(line: &str, host: &mut bool) -> Result<(), HeadError> {
    if line.starts_with([' ', '\t']) {
        return Err(HeadError::Malformed("a folded header line"));
    }
    if line.contains(['\r', '\n']) {
        return Err(HeadError::Malformed("a bare CR or LF"));
    }
    let Some((name, value)) = line.split_once(':') else {
        return Err(HeadError::Malformed("a header line without a colon"));
    };
    let name_ok = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !name_ok {
        return Err(HeadError::Malformed("a header name with odd characters"));
    }
    if !value
        .bytes()
        .all(|b| b == b'\t' || (b' '..=b'~').contains(&b))
    {
        return Err(HeadError::Malformed(
            "a header value with control characters",
        ));
    }
    let value = value.trim_matches([' ', '\t']).to_ascii_lowercase();
    match name.to_ascii_lowercase().as_str() {
        "content-length" => Err(HeadError::Forbidden("Content-Length")),
        "transfer-encoding" => Err(HeadError::Forbidden("Transfer-Encoding")),
        "upgrade" => Err(HeadError::Forbidden("Upgrade")),
        "expect" => Err(HeadError::Forbidden("Expect")),
        "te" => Err(HeadError::Forbidden("TE")),
        "connection" if !matches!(value.as_str(), "close" | "keep-alive") => {
            Err(HeadError::Forbidden("Connection other than close"))
        }
        "host" if std::mem::replace(host, true) => Err(HeadError::Forbidden("a second Host")),
        _ => Ok(()),
    }
}
