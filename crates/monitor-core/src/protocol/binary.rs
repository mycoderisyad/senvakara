//! Little-endian fields of the binary handshake and control payloads.
//!
//! A text field is a `u16` little-endian byte length followed by UTF-8.
//! Bytes after the last known field are ignored, so a later build may append
//! a field without a new protocol version.

/// A binary payload that does not hold what its frame kind promises.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PayloadError {
    #[error("the payload ends before its {0}")]
    Truncated(&'static str),
    #[error("the {0} is not UTF-8")]
    NotUtf8(&'static str),
    #[error("the payload does not start with the agent magic")]
    NoMagic,
    #[error("the payload is not the expected JSON: {0}")]
    Json(String),
}

/// Reads fields from a payload front to back.
pub(super) struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(super) fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub(super) fn bytes(
        &mut self,
        len: usize,
        what: &'static str,
    ) -> Result<&'a [u8], PayloadError> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|end| *end <= self.buf.len())
            .ok_or(PayloadError::Truncated(what))?;
        let out = &self.buf[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    pub(super) fn magic(&mut self) -> Result<(), PayloadError> {
        match self.bytes(super::MAGIC.len(), "magic") {
            Ok(bytes) if bytes == super::MAGIC => Ok(()),
            _ => Err(PayloadError::NoMagic),
        }
    }

    pub(super) fn u8(&mut self, what: &'static str) -> Result<u8, PayloadError> {
        Ok(self.bytes(1, what)?[0])
    }

    pub(super) fn u16(&mut self, what: &'static str) -> Result<u16, PayloadError> {
        let b = self.bytes(2, what)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    pub(super) fn u64(&mut self, what: &'static str) -> Result<u64, PayloadError> {
        let b = self.bytes(8, what)?;
        let mut out = [0u8; 8];
        out.copy_from_slice(b);
        Ok(u64::from_le_bytes(out))
    }

    pub(super) fn text(&mut self, what: &'static str) -> Result<String, PayloadError> {
        let len = self.u16(what)? as usize;
        let raw = self.bytes(len, what)?;
        String::from_utf8(raw.to_vec()).map_err(|_| PayloadError::NotUtf8(what))
    }
}

pub(super) fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub(super) fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Writes a text field, cut to the 65,535 bytes a `u16` length can hold,
/// at a character boundary.
pub(super) fn put_text(out: &mut Vec<u8>, text: &str) {
    let mut end = text.len().min(u16::MAX as usize);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    put_u16(out, end as u16);
    out.extend_from_slice(&text.as_bytes()[..end]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trips_and_long_text_is_cut_at_a_character_boundary() {
        let mut out = Vec::new();
        put_text(&mut out, "agent 1.0");
        let mut reader = Reader::new(&out);
        assert_eq!(reader.text("name").unwrap(), "agent 1.0");

        let long = "é".repeat(40_000);
        let mut out = Vec::new();
        put_text(&mut out, &long);
        let text = Reader::new(&out).text("name").unwrap();
        assert_eq!(text.len(), 65_534);
        assert!(long.starts_with(&text));
    }

    #[test]
    fn a_short_payload_is_reported_as_truncated() {
        let mut reader = Reader::new(&[5, 0, b'a']);
        assert_eq!(reader.text("name"), Err(PayloadError::Truncated("name")));
        assert_eq!(
            Reader::new(&[1]).u16("v"),
            Err(PayloadError::Truncated("v"))
        );
        assert_eq!(Reader::new(b"SVK").magic(), Err(PayloadError::NoMagic));
    }

    #[test]
    fn text_that_is_not_utf8_is_refused() {
        let mut reader = Reader::new(&[2, 0, 0xff, 0xfe]);
        assert_eq!(reader.text("name"), Err(PayloadError::NotUtf8("name")));
    }
}
