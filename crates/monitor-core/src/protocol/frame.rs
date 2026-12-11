//! Frame layout and the incremental decoder.
//!
//! ```text
//! u32 LE  length    bytes that follow (kind + id + payload), 5 ..= 1 MiB
//! u8      kind
//! u32 LE  id        request id; 0 = the connection itself
//! ...     payload   per kind
//! ```

use super::{MAX_FRAME_LEN, MIN_FRAME_LEN};

/// What a frame carries. Desktop to agent kinds are below `0x80`, agent to
/// desktop kinds above.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Hello,
    Request,
    Cancel,
    Ping,
    Welcome,
    Response,
    Chunk,
    End,
    Error,
    Pong,
    Mismatch,
}

impl Kind {
    /// The kind byte on the wire.
    pub fn byte(self) -> u8 {
        match self {
            Kind::Hello => 0x01,
            Kind::Request => 0x02,
            Kind::Cancel => 0x03,
            Kind::Ping => 0x04,
            Kind::Welcome => 0x81,
            Kind::Response => 0x82,
            Kind::Chunk => 0x83,
            Kind::End => 0x84,
            Kind::Error => 0x85,
            Kind::Pong => 0x86,
            Kind::Mismatch => 0x8E,
        }
    }

    /// The kind of a wire byte, or `None` for a byte no version defines.
    pub fn from_byte(byte: u8) -> Option<Kind> {
        Some(match byte {
            0x01 => Kind::Hello,
            0x02 => Kind::Request,
            0x03 => Kind::Cancel,
            0x04 => Kind::Ping,
            0x81 => Kind::Welcome,
            0x82 => Kind::Response,
            0x83 => Kind::Chunk,
            0x84 => Kind::End,
            0x85 => Kind::Error,
            0x86 => Kind::Pong,
            0x8E => Kind::Mismatch,
            _ => return None,
        })
    }

    /// Whether the desktop sends this kind (the agent sends the others).
    pub fn is_from_desktop(self) -> bool {
        self.byte() < 0x80
    }
}

/// One frame: a kind, the request id it belongs to and its payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub id: u32,
    pub payload: Vec<u8>,
}

/// A frame that cannot be read or written. Every case ends the connection,
/// because the byte stream cannot be brought back into step.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error(
        "frame length {0} is outside 5..=1048576: the peer is not an agent \
         or the stream is out of step"
    )]
    BadLength(u32),
    #[error("unknown frame kind 0x{0:02x}")]
    UnknownKind(u8),
    #[error("a frame body of {0} bytes is larger than the 1 MiB limit")]
    TooLarge(usize),
    #[error("the stream ended inside a frame ({0} bytes left over)")]
    Truncated(usize),
}

impl Frame {
    pub fn new(kind: Kind, id: u32, payload: Vec<u8>) -> Self {
        Self { kind, id, payload }
    }

    /// The frame as bytes for the wire.
    ///
    /// Fails with [`FrameError::TooLarge`] when the payload does not fit in
    /// one frame; large answers must be streamed as CHUNK frames.
    pub fn encode(&self) -> Result<Vec<u8>, FrameError> {
        let body = self.payload.len() + MIN_FRAME_LEN as usize;
        if body > MAX_FRAME_LEN as usize {
            return Err(FrameError::TooLarge(body));
        }
        let mut out = Vec::with_capacity(4 + body);
        out.extend_from_slice(&(body as u32).to_le_bytes());
        out.push(self.kind.byte());
        out.extend_from_slice(&self.id.to_le_bytes());
        out.extend_from_slice(&self.payload);
        Ok(out)
    }
}

/// Turns bytes as they arrive into whole frames.
///
/// Push what was read, then call [`Decoder::next_frame`] until it returns
/// `Ok(None)`. A length outside the allowed range is refused as soon as its
/// four bytes are in, before anything is allocated for the frame, so the
/// banner of a forced command ends the conversation instead of a 1.6 GB
/// allocation. After an error the decoder stays failed.
#[derive(Debug, Default)]
pub struct Decoder {
    buf: Vec<u8>,
    start: usize,
    failed: Option<FrameError>,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds bytes read from the peer. Ignored once the decoder has failed.
    pub fn push(&mut self, bytes: &[u8]) {
        if self.failed.is_some() {
            return;
        }
        // Drop consumed bytes before growing, so the buffer holds at most
        // one partial frame plus what was just pushed.
        if self.start > 0 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    /// The next whole frame, `Ok(None)` when more bytes are needed.
    ///
    /// Fails on a length outside `5..=1 MiB` or an unknown kind byte; the
    /// connection must then be closed.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, FrameError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        match self.parse() {
            Ok(frame) => Ok(frame),
            Err(error) => {
                self.failed = Some(error.clone());
                self.buf = Vec::new();
                self.start = 0;
                Err(error)
            }
        }
    }

    /// Bytes received that do not form a whole frame yet.
    pub fn buffered(&self) -> usize {
        self.buf.len() - self.start
    }

    /// Call when the peer closed the stream: fails when it stopped inside a
    /// frame.
    pub fn finish(&self) -> Result<(), FrameError> {
        match self.buffered() {
            0 => Ok(()),
            left => Err(FrameError::Truncated(left)),
        }
    }

    fn parse(&mut self) -> Result<Option<Frame>, FrameError> {
        let avail = &self.buf[self.start..];
        if avail.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_le_bytes([avail[0], avail[1], avail[2], avail[3]]);
        if !(MIN_FRAME_LEN..=MAX_FRAME_LEN).contains(&len) {
            return Err(FrameError::BadLength(len));
        }
        if avail.len() < 5 {
            return Ok(None);
        }
        let kind = Kind::from_byte(avail[4]).ok_or(FrameError::UnknownKind(avail[4]))?;
        let total = 4 + len as usize;
        if avail.len() < total {
            return Ok(None);
        }
        let id = u32::from_le_bytes([avail[5], avail[6], avail[7], avail[8]]);
        let payload = avail[9..total].to_vec();
        self.start += total;
        Ok(Some(Frame::new(kind, id, payload)))
    }
}

#[cfg(test)]
mod tests;
