//! ERROR, END, CANCEL, PING and PONG.
//!
//! Payloads, little-endian:
//!
//! ```text
//! ERROR   u16 code, text message
//! END     u8 status (0 complete, 1 cancelled, 2 failed), text message
//! CANCEL  empty; the id names the request to stop
//! PING    u64 nonce, id 0
//! PONG    the nonce of the PING, id 0
//! ```

use super::binary::{put_text, put_u16, put_u64, PayloadError, Reader};
use super::{Frame, Kind, CONNECTION_ID};

/// Why a request or the connection failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// A frame broke the protocol (wrong first frame, a second HELLO, a
    /// kind the agent does not accept). Sent with id 0; the connection ends.
    Protocol,
    /// The request id is already in flight on this connection.
    DuplicateId,
    /// Too many requests in flight, or too many connections.
    Busy,
    /// The method is not known to this agent.
    UnknownMethod,
    /// The parameters are missing or of the wrong shape.
    BadParams,
    /// The named series or object does not exist.
    NotFound,
    /// A write request without the right per-host secret.
    Unauthorized,
    /// The agent failed while answering.
    Internal,
    /// A code from a later version.
    Other(u16),
}

impl ErrorCode {
    pub fn code(self) -> u16 {
        match self {
            ErrorCode::Protocol => 1,
            ErrorCode::DuplicateId => 2,
            ErrorCode::Busy => 3,
            ErrorCode::UnknownMethod => 4,
            ErrorCode::BadParams => 5,
            ErrorCode::NotFound => 6,
            ErrorCode::Unauthorized => 7,
            ErrorCode::Internal => 8,
            ErrorCode::Other(code) => code,
        }
    }

    pub fn from_code(code: u16) -> Self {
        match code {
            1 => ErrorCode::Protocol,
            2 => ErrorCode::DuplicateId,
            3 => ErrorCode::Busy,
            4 => ErrorCode::UnknownMethod,
            5 => ErrorCode::BadParams,
            6 => ErrorCode::NotFound,
            7 => ErrorCode::Unauthorized,
            8 => ErrorCode::Internal,
            other => ErrorCode::Other(other),
        }
    }
}

/// The payload of an ERROR frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorReply {
    pub code: ErrorCode,
    /// Plain text for a log or a details line; never shown as markup.
    pub message: String,
}

impl ErrorReply {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn to_frame(&self, id: u32) -> Frame {
        let mut out = Vec::new();
        put_u16(&mut out, self.code.code());
        put_text(&mut out, &self.message);
        Frame::new(Kind::Error, id, out)
    }

    pub fn decode(payload: &[u8]) -> Result<Self, PayloadError> {
        let mut reader = Reader::new(payload);
        Ok(Self {
            code: ErrorCode::from_code(reader.u16("error code")?),
            message: reader.text("error message")?,
        })
    }
}

/// How a streamed answer ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndStatus {
    Complete,
    Cancelled,
    Failed,
    /// A status from a later version.
    Other(u8),
}

impl EndStatus {
    pub fn byte(self) -> u8 {
        match self {
            EndStatus::Complete => 0,
            EndStatus::Cancelled => 1,
            EndStatus::Failed => 2,
            EndStatus::Other(byte) => byte,
        }
    }

    pub fn from_byte(byte: u8) -> Self {
        match byte {
            0 => EndStatus::Complete,
            1 => EndStatus::Cancelled,
            2 => EndStatus::Failed,
            other => EndStatus::Other(other),
        }
    }
}

/// The payload of an END frame, the last frame of a streamed answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct End {
    pub status: EndStatus,
    pub message: String,
}

impl End {
    pub fn new(status: EndStatus, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub fn to_frame(&self, id: u32) -> Frame {
        let mut out = vec![self.status.byte()];
        put_text(&mut out, &self.message);
        Frame::new(Kind::End, id, out)
    }

    pub fn decode(payload: &[u8]) -> Result<Self, PayloadError> {
        let mut reader = Reader::new(payload);
        Ok(Self {
            status: EndStatus::from_byte(reader.u8("end status")?),
            message: reader.text("end message")?,
        })
    }
}

/// Asks the agent to stop the request `id`. A CANCEL for a request that has
/// already ended is ignored.
pub fn cancel_frame(id: u32) -> Frame {
    Frame::new(Kind::Cancel, id, Vec::new())
}

/// A liveness check; the agent echoes `nonce` in a PONG.
pub fn ping_frame(nonce: u64) -> Frame {
    let mut out = Vec::new();
    put_u64(&mut out, nonce);
    Frame::new(Kind::Ping, CONNECTION_ID, out)
}

pub fn pong_frame(nonce: u64) -> Frame {
    let mut out = Vec::new();
    put_u64(&mut out, nonce);
    Frame::new(Kind::Pong, CONNECTION_ID, out)
}

/// The nonce of a PING or PONG payload.
pub fn decode_nonce(payload: &[u8]) -> Result<u64, PayloadError> {
    Reader::new(payload).u64("nonce")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_and_end_round_trip_and_keep_unknown_codes() {
        for code in [
            ErrorCode::Busy,
            ErrorCode::Unauthorized,
            ErrorCode::Other(900),
        ] {
            let reply = ErrorReply::new(code, "no");
            let frame = reply.to_frame(4);
            assert_eq!((frame.kind, frame.id), (Kind::Error, 4));
            assert_eq!(ErrorReply::decode(&frame.payload), Ok(reply));
        }
        assert_eq!(ErrorCode::from_code(2), ErrorCode::DuplicateId);

        let end = End::new(EndStatus::Cancelled, "cancelled");
        let frame = end.to_frame(9);
        assert_eq!(frame.payload[0], 1);
        assert_eq!(End::decode(&frame.payload), Ok(end));
        assert_eq!(EndStatus::from_byte(7), EndStatus::Other(7));
    }

    #[test]
    fn ping_and_pong_carry_the_same_nonce_on_the_connection_id() {
        let ping = ping_frame(0xDEAD_BEEF);
        let pong = pong_frame(decode_nonce(&ping.payload).unwrap());
        assert_eq!((pong.kind, pong.id), (Kind::Pong, CONNECTION_ID));
        assert_eq!(decode_nonce(&pong.payload), Ok(0xDEAD_BEEF));
        assert_eq!(
            decode_nonce(&[1, 2, 3]),
            Err(PayloadError::Truncated("nonce"))
        );
    }
}
