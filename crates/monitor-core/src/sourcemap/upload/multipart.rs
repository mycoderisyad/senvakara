//! Chunk upload bodies: `multipart/form-data` (RFC 7578, with the framing of
//! RFC 2046 §5.1.1), one part per chunk. The Sentry API reference: the
//! field is `file`, repeated per chunk, and each part is named after the
//! SHA-1 of its uncompressed content. The hub offers no chunk compression,
//! so the content is hashed as it arrives and a part that does not hash to
//! its name is refused.
//!
//! Bounded and linear: the body is capped before parsing, a part's headers
//! are searched in a fixed window, and the delimiter search is linear
//! because the delimiter's first byte (`\r`) occurs nowhere else in it.

use super::{
    sha1_hex, sha1_of, UploadError, MAX_CHUNKS_PER_REQUEST, MAX_CHUNK_SIZE, MAX_REQUEST_SIZE,
};

/// Characters of a boundary, RFC 2046 §5.1.1.
const MAX_BOUNDARY: usize = 70;
/// Bytes of one part's header block.
const MAX_PART_HEADERS: usize = 4096;
/// Header lines of one part.
const MAX_HEADER_LINES: usize = 16;
/// The form field of a chunk.
const FIELD: &str = "file";

/// One uploaded chunk whose content matched its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk<'a> {
    /// SHA-1 of the content, lowercase hex.
    pub checksum: String,
    /// The content, borrowed from the request body.
    pub bytes: &'a [u8],
}

/// The boundary of a `multipart/form-data` content type: 1 to 70 of the
/// characters RFC 2046 allows, quoted or not, not ending in a space.
///
/// Fails with [`UploadError::NotMultipart`] for another media type or a
/// missing or invalid boundary.
pub fn boundary(content_type: &str) -> Result<&str, UploadError> {
    let mut params = content_type.split(';');
    let media = params.next().unwrap_or_default().trim();
    if !media.eq_ignore_ascii_case("multipart/form-data") {
        return Err(UploadError::NotMultipart);
    }
    let value = params
        .filter_map(|param| param.split_once('='))
        .find(|(key, _)| key.trim().eq_ignore_ascii_case("boundary"))
        .map(|(_, value)| value.trim())
        .ok_or(UploadError::NotMultipart)?;
    let value = value
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(value);
    let allowed = |c: char| c.is_ascii_alphanumeric() || "'()+_,-./:=? ".contains(c);
    let valid = (1..=MAX_BOUNDARY).contains(&value.len())
        && value.chars().all(allowed)
        && !value.ends_with(' ');
    valid.then_some(value).ok_or(UploadError::NotMultipart)
}

/// The chunks of a chunk upload request with content type `content_type`.
///
/// Fails when the body is over [`MAX_REQUEST_SIZE`], the content type is
/// not multipart with a boundary, the framing is broken or ends early,
/// there are more than [`MAX_CHUNKS_PER_REQUEST`] parts, a part is over
/// [`MAX_CHUNK_SIZE`], is not a `file` part named by a SHA-1, or does not
/// hash to its name. One bad part refuses the request: nothing of it is
/// stored.
pub fn parse_chunk_upload<'a>(
    content_type: &str,
    body: &'a [u8],
) -> Result<Vec<Chunk<'a>>, UploadError> {
    if body.len() > MAX_REQUEST_SIZE {
        return Err(UploadError::TooLarge);
    }
    let boundary = boundary(content_type)?;
    let delimiter = format!("\r\n--{boundary}");
    let first = delimiter.get(2..).unwrap_or_default();
    let mut pos = if body.starts_with(first.as_bytes()) {
        first.len()
    } else {
        find(body, delimiter.as_bytes(), 0).ok_or(UploadError::BadMultipart)? + delimiter.len()
    };
    let mut chunks = Vec::new();
    loop {
        let rest = body.get(pos..).ok_or(UploadError::BadMultipart)?;
        if rest.starts_with(b"--") {
            return Ok(chunks);
        }
        // Transport padding may follow a delimiter before its line break.
        pos += rest
            .iter()
            .take_while(|&&b| b == b' ' || b == b'\t')
            .count();
        if !body
            .get(pos..)
            .is_some_and(|rest| rest.starts_with(b"\r\n"))
        {
            return Err(UploadError::BadMultipart);
        }
        if chunks.len() == MAX_CHUNKS_PER_REQUEST {
            return Err(UploadError::TooManyChunks);
        }
        // The header block runs from after this line break to an empty
        // line; searching from the line break finds an empty block too.
        let window = body
            .get(pos..body.len().min(pos + 2 + MAX_PART_HEADERS + 4))
            .ok_or(UploadError::BadMultipart)?;
        let end = find(window, b"\r\n\r\n", 0).ok_or(UploadError::BadMultipart)?;
        let headers = window.get(2.min(end)..end).unwrap_or_default();
        let checksum = part_name(headers)?;
        let start = pos + end + 4;
        let stop = find(body, delimiter.as_bytes(), start).ok_or(UploadError::BadMultipart)?;
        if stop - start > MAX_CHUNK_SIZE {
            return Err(UploadError::ChunkTooLarge);
        }
        let bytes = body.get(start..stop).ok_or(UploadError::BadMultipart)?;
        if sha1_of(&[bytes]) != checksum {
            return Err(UploadError::ChunkChecksumMismatch);
        }
        chunks.push(Chunk { checksum, bytes });
        pos = stop + delimiter.len();
    }
}

/// The SHA-1 a part is named by: its `Content-Disposition` must be
/// `form-data` with `name="file"` and a `filename` of 40 hex digits.
fn part_name(headers: &[u8]) -> Result<String, UploadError> {
    let text = std::str::from_utf8(headers).map_err(|_| UploadError::BadMultipart)?;
    let lines: Vec<&str> = text.split("\r\n").collect();
    if lines.len() > MAX_HEADER_LINES {
        return Err(UploadError::BadMultipart);
    }
    let disposition = lines
        .iter()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-disposition"))
        .map(|(_, value)| value)
        .ok_or(UploadError::BadChunkName)?;
    let mut params = disposition.split(';').map(str::trim);
    if !params
        .next()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("form-data"))
    {
        return Err(UploadError::BadChunkName);
    }
    let mut name = None;
    let mut filename = None;
    for param in params {
        let Some((key, value)) = param.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|inner| inner.strip_suffix('"'))
            .unwrap_or(value);
        match key.trim().to_ascii_lowercase().as_str() {
            "name" => name = Some(value),
            "filename" => filename = Some(value),
            _ => {}
        }
    }
    if name != Some(FIELD) {
        return Err(UploadError::BadChunkName);
    }
    filename.and_then(sha1_hex).ok_or(UploadError::BadChunkName)
}

/// Index of the first `needle` in `haystack` at or after `from`. Linear
/// when the needle's first byte occurs only at its start.
fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let first = *needle.first()?;
    let mut at = from;
    loop {
        let rest = haystack.get(at..)?;
        at += rest.iter().position(|&b| b == first)?;
        if haystack.get(at..)?.starts_with(needle) {
            return Some(at);
        }
        at += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_boundary_is_read_quoted_or_bare_and_checked() {
        assert_eq!(boundary("multipart/form-data; boundary=abc"), Ok("abc"));
        assert_eq!(
            boundary("Multipart/Form-Data;charset=utf-8; BOUNDARY=\"a b\""),
            Ok("a b")
        );
        for bad in [
            "multipart/mixed; boundary=abc",
            "multipart/form-data",
            "multipart/form-data; boundary=",
            "multipart/form-data; boundary=\"ends \"",
            "multipart/form-data; boundary=a\rb",
        ] {
            assert_eq!(boundary(bad), Err(UploadError::NotMultipart), "{bad:?}");
        }
        let long = format!("multipart/form-data; boundary={}", "x".repeat(71));
        assert_eq!(boundary(&long), Err(UploadError::NotMultipart));
    }

    #[test]
    fn find_skips_false_starts() {
        assert_eq!(find(b"\r\n-\r\n--b", b"\r\n--b", 0), Some(3));
        assert_eq!(find(b"\r\n--", b"\r\n--b", 0), None);
    }
}
