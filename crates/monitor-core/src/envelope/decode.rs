//! Request bodies plain, gzip or deflate, inflated under a cap.
//!
//! The compressed size is checked before anything is read; the inflated size
//! is checked while inflating, in steps of 16 KiB, so a zip bomb stops at the
//! cap and the buffer never grows past it.

use std::io::Read;

use flate2::bufread::GzDecoder;
use flate2::read::{DeflateDecoder, ZlibDecoder};

use super::Reason;

/// The body encodings intake reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// No `Content-Encoding`, an empty one or `identity`.
    Identity,
    /// `gzip` or `x-gzip`; several gzip members in a row, at most
    /// [`MAX_GZIP_MEMBERS`], are read as one.
    Gzip,
    /// `deflate`: zlib-wrapped as the SDK documentation says, or raw deflate
    /// when the first two bytes are not a zlib header.
    Deflate,
}

impl Encoding {
    /// The encoding a `Content-Encoding` value names. Fails with
    /// [`Reason::UnsupportedEncoding`] for anything else, including `br`,
    /// `zstd` and lists such as `gzip, gzip`: no SDK in MON-SPIKE-06 sent
    /// those.
    pub fn from_header(value: Option<&str>) -> Result<Self, Reason> {
        let value = value.unwrap_or_default().trim();
        if value.is_empty() || value.eq_ignore_ascii_case("identity") {
            Ok(Self::Identity)
        } else if value.eq_ignore_ascii_case("gzip") || value.eq_ignore_ascii_case("x-gzip") {
            Ok(Self::Gzip)
        } else if value.eq_ignore_ascii_case("deflate") {
            Ok(Self::Deflate)
        } else {
            Err(Reason::UnsupportedEncoding)
        }
    }
}

/// Bytes inflated per step.
const STEP: usize = 16 * 1024;

/// Gzip members read from one body. An SDK sends one; each member restarts
/// the inflater, so a 1 MB body of 50 000 empty members took 0.24 s to read
/// in a release build, about a hundred times a normal body (MON-IMPL-52).
const MAX_GZIP_MEMBERS: usize = 16;

/// The body after decoding, at most `max_envelope` bytes. A plain body is
/// returned as it is.
///
/// Fails with [`Reason::BodyTooLarge`] when `body` is over `max_body`, with
/// [`Reason::EnvelopeTooLarge`] when the result would be over
/// `max_envelope`, and with [`Reason::BadCompression`] when the body does
/// not inflate or has more than [`MAX_GZIP_MEMBERS`] gzip members.
pub fn decode_body(
    body: &[u8],
    encoding: Encoding,
    max_body: usize,
    max_envelope: usize,
) -> Result<std::borrow::Cow<'_, [u8]>, Reason> {
    if body.len() > max_body {
        return Err(Reason::BodyTooLarge);
    }
    match encoding {
        Encoding::Identity if body.len() > max_envelope => Err(Reason::EnvelopeTooLarge),
        Encoding::Identity => Ok(std::borrow::Cow::Borrowed(body)),
        Encoding::Gzip => inflate(Members::new(body), max_envelope).map(Into::into),
        Encoding::Deflate if is_zlib(body) => {
            inflate(ZlibDecoder::new(body), max_envelope).map(Into::into)
        }
        Encoding::Deflate => inflate(DeflateDecoder::new(body), max_envelope).map(Into::into),
    }
}

/// Whether the body starts with a zlib header (RFC 1950: method 8 and a
/// header checksum that divides by 31).
fn is_zlib(body: &[u8]) -> bool {
    match body {
        [cmf, flg, ..] => cmf & 0x0f == 8 && (u16::from(*cmf) * 256 + u16::from(*flg)) % 31 == 0,
        _ => false,
    }
}

/// Gzip members one after the other, as one stream. Fails to read past
/// [`MAX_GZIP_MEMBERS`] members, and on bytes after a member that do not
/// start another.
struct Members<'a> {
    rest: &'a [u8],
    member: Option<GzDecoder<&'a [u8]>>,
    started: usize,
}

impl<'a> Members<'a> {
    fn new(body: &'a [u8]) -> Self {
        Members {
            rest: body,
            member: None,
            started: 0,
        }
    }
}

impl Read for Members<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if let Some(member) = &mut self.member {
                let read = member.read(buf)?;
                if read > 0 {
                    return Ok(read);
                }
                // The member ended with its trailer; the slice now starts
                // after it.
                if let Some(ended) = self.member.take() {
                    self.rest = ended.into_inner();
                }
            }
            if self.rest.is_empty() && self.started > 0 {
                return Ok(0);
            }
            if self.started == MAX_GZIP_MEMBERS {
                return Err(std::io::Error::other("too many gzip members"));
            }
            self.member = Some(GzDecoder::new(self.rest));
            self.started += 1;
        }
    }
}

fn inflate(mut reader: impl Read, cap: usize) -> Result<Vec<u8>, Reason> {
    let mut out = Vec::new();
    let mut step = vec![0u8; STEP];
    loop {
        let read = match reader.read(&mut step) {
            Ok(0) => return Ok(out),
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(Reason::BadCompression),
        };
        if out.len() + read > cap {
            return Err(Reason::EnvelopeTooLarge);
        }
        // Grow by at most what is still allowed, so capacity stays under cap.
        if out.capacity() - out.len() < read {
            let room = cap - out.len();
            out.reserve_exact(out.capacity().max(STEP).min(room));
        }
        out.extend_from_slice(step.get(..read).unwrap_or_default());
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
    use flate2::Compression;

    use super::*;

    const TEXT: &[u8] = b"{}\n{\"type\":\"session\"}\n{}\n";

    #[test]
    fn gzip_and_both_deflate_forms_inflate() {
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(TEXT).unwrap();
        let gzip = gzip.finish().unwrap();
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
        zlib.write_all(TEXT).unwrap();
        let zlib = zlib.finish().unwrap();
        let mut raw = DeflateEncoder::new(Vec::new(), Compression::default());
        raw.write_all(TEXT).unwrap();
        let raw = raw.finish().unwrap();
        assert_eq!(
            &*decode_body(&gzip, Encoding::Gzip, 1000, 1000).unwrap(),
            TEXT
        );
        assert_eq!(
            &*decode_body(&zlib, Encoding::Deflate, 1000, 1000).unwrap(),
            TEXT
        );
        assert_eq!(
            &*decode_body(&raw, Encoding::Deflate, 1000, 1000).unwrap(),
            TEXT
        );
    }

    #[test]
    fn a_body_that_is_not_gzip_is_refused() {
        assert_eq!(
            decode_body(b"plain text", Encoding::Gzip, 1000, 1000),
            Err(Reason::BadCompression)
        );
    }

    #[test]
    fn unknown_encodings_are_refused_and_identity_is_the_default() {
        assert_eq!(Encoding::from_header(None), Ok(Encoding::Identity));
        assert_eq!(Encoding::from_header(Some(" GZIP ")), Ok(Encoding::Gzip));
        for value in ["br", "zstd", "gzip, gzip", "compress"] {
            assert_eq!(
                Encoding::from_header(Some(value)),
                Err(Reason::UnsupportedEncoding)
            );
        }
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn gzip_members_in_a_row_are_read_as_one_up_to_the_member_cap() {
        let members = gzip(b"ab").repeat(MAX_GZIP_MEMBERS);
        assert_eq!(
            &*decode_body(&members, Encoding::Gzip, 1000, 1000).unwrap(),
            b"ab".repeat(MAX_GZIP_MEMBERS)
        );
        let one_more = gzip(b"").repeat(MAX_GZIP_MEMBERS + 1);
        assert_eq!(
            decode_body(&one_more, Encoding::Gzip, 1000, 1000),
            Err(Reason::BadCompression)
        );
        let mut trailing = gzip(TEXT);
        trailing.extend_from_slice(b"\0\0");
        assert_eq!(
            decode_body(&trailing, Encoding::Gzip, 1000, 1000),
            Err(Reason::BadCompression)
        );
        assert_eq!(
            decode_body(b"", Encoding::Gzip, 1000, 1000),
            Err(Reason::BadCompression)
        );
    }

    #[test]
    fn a_body_of_fifty_thousand_empty_gzip_members_is_refused_at_once() {
        // MON-IMPL-52: each member restarts the inflater, so this 1 MB
        // body took 3.3 s in a debug build and 0.24 s in a release one.
        let members = gzip(b"").repeat(50_000);
        let started = std::time::Instant::now();
        assert_eq!(
            decode_body(&members, Encoding::Gzip, members.len(), 1 << 21),
            Err(Reason::BadCompression)
        );
        assert!(started.elapsed() < std::time::Duration::from_millis(500));
    }

    #[test]
    fn caps_apply_before_and_after_inflating() {
        assert_eq!(
            decode_body(TEXT, Encoding::Identity, 4, 1000),
            Err(Reason::BodyTooLarge)
        );
        assert_eq!(
            decode_body(TEXT, Encoding::Identity, 1000, 4),
            Err(Reason::EnvelopeTooLarge)
        );
    }
}
