//! The wire format between the app and the helper on the child's stdin/stdout.
//!
//! Every message is one frame:
//!
//! ```text
//! u32 LE  length   number of bytes that follow (tag + payload), at least 1
//! u8      tag      message type
//! ...     payload  fields in the order listed below, no padding
//! ```
//!
//! Field encodings: `u8`, `u16 LE`, `u32 LE`; `bool` is one byte, 0 or 1 (any
//! other value is refused); `str` is `u16 LE` byte length followed by that
//! many bytes of UTF-8. A frame with bytes left over after its last field is
//! refused. Frames from the app are capped at [`MAX_INCOMING`] bytes.
//!
//! App to helper:
//!
//! | tag  | message    | payload |
//! |------|------------|---------|
//! | 0x01 | Probe      | str host, u16 port |
//! | 0x02 | Connect    | str host, u16 port, str user, str domain (empty = none), str pin, bool expect_nla, u16 width, u16 height |
//! | 0x03 | Password   | the password as raw UTF-8 bytes, the whole payload (no length prefix) |
//! | 0x10 | Key        | u32 keysym (X11), bool down |
//! | 0x11 | Pointer    | u16 x, u16 y, u8 mask (1 left, 2 middle, 4 right, 8 wheel up, 16 wheel down) |
//! | 0x12 | ReleaseAll | (empty) |
//! | 0x13 | CtrlAltDel | (empty) |
//! | 0x14 | Visible    | bool visible |
//! | 0x1F | Close      | (empty) |
//!
//! Helper to app:
//!
//! | tag  | message   | payload |
//! |------|-----------|---------|
//! | 0x81 | Cert      | str fingerprint, str subject, str issuer, str not_after, u8 security |
//! | 0x82 | Connected | u16 width, u16 height, u8 security |
//! | 0x83 | Frame     | u16 width, u16 height, then width * height * 4 bytes RGBA, rows top to bottom, alpha always 255 |
//! | 0x8F | Ended     | u8 code, str message |
//!
//! `security` is 1 for NLA (CredSSP) and 2 for TLS only. `code` is an
//! [`EndCode`]. The README describes the order of messages.

use std::fmt;
use std::io::{self, Read};

use zeroize::{Zeroize, Zeroizing};

/// Largest frame (tag + payload) accepted from the app.
pub const MAX_INCOMING: u32 = 16 * 1024;

/// Longest host name, in bytes.
const MAX_HOST: usize = 255;
/// Longest user or domain name, in bytes.
const MAX_NAME: usize = 256;
/// Longest password, in bytes.
const MAX_PASSWORD: usize = 1024;
/// Longest certificate text (subject, issuer) sent to the app, in bytes.
const MAX_CERT_TEXT: usize = 512;

const TAG_PROBE: u8 = 0x01;
const TAG_CONNECT: u8 = 0x02;
const TAG_PASSWORD: u8 = 0x03;
const TAG_KEY: u8 = 0x10;
const TAG_POINTER: u8 = 0x11;
const TAG_RELEASE_ALL: u8 = 0x12;
const TAG_CTRL_ALT_DEL: u8 = 0x13;
const TAG_VISIBLE: u8 = 0x14;
const TAG_CLOSE: u8 = 0x1F;

const TAG_CERT: u8 = 0x81;
const TAG_CONNECTED: u8 = 0x82;
const TAG_FRAME: u8 = 0x83;
const TAG_ENDED: u8 = 0x8F;

/// What the app asks for to open a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectRequest {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub domain: Option<String>,
    /// The trusted certificate fingerprint, `SHA256:AB:CD:...`.
    pub pin: String,
    /// The host was trusted while it offered NLA; TLS only now is a downgrade.
    pub expect_nla: bool,
    pub width: u16,
    pub height: u16,
}

/// A message from the app.
#[derive(PartialEq, Eq)]
pub enum Command {
    Probe { host: String, port: u16 },
    Connect(ConnectRequest),
    Password(Zeroizing<String>),
    Key { keysym: u32, down: bool },
    Pointer { x: u16, y: u16, mask: u8 },
    ReleaseAll,
    CtrlAltDel,
    Visible(bool),
    Close,
}

// Hand-written so a password can never reach a log or a test failure.
impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Probe { host, port } => write!(f, "Probe({host}:{port})"),
            Self::Connect(request) => write!(f, "Connect({}:{})", request.host, request.port),
            Self::Password(_) => f.write_str("Password([secret])"),
            Self::Key { keysym, down } => write!(f, "Key({keysym:#x}, {down})"),
            Self::Pointer { x, y, mask } => write!(f, "Pointer({x}, {y}, {mask:#x})"),
            Self::ReleaseAll => f.write_str("ReleaseAll"),
            Self::CtrlAltDel => f.write_str("CtrlAltDel"),
            Self::Visible(visible) => write!(f, "Visible({visible})"),
            Self::Close => f.write_str("Close"),
        }
    }
}

/// How the session is secured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Security {
    /// TLS plus Network Level Authentication (CredSSP).
    Nla = 1,
    /// TLS only, with the logon inside the session.
    Tls = 2,
}

/// Why a probe or a session ended. The numbers are the wire values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndCode {
    /// The app closed the session (Close or stdin closed).
    Closed = 0,
    NotTrusted = 1,
    CertChanged = 2,
    Downgrade = 3,
    LegacySecurityOnly = 4,
    AuthFailed = 5,
    Unreachable = 6,
    Timeout = 7,
    TooLarge = 8,
    Redirect = 9,
    ServerClosed = 10,
    Protocol = 11,
}

impl EndCode {
    /// The fixed sentence sent with the code. It never carries server text or
    /// anything the user typed.
    pub fn message(self) -> &'static str {
        match self {
            Self::Closed => "The session was closed.",
            Self::NotTrusted => "The host certificate is not trusted yet.",
            Self::CertChanged => {
                "The host presented a different certificate than the trusted one."
            }
            Self::Downgrade => {
                "The host was trusted with NLA but now offers only weaker security, so the connection was refused."
            }
            Self::LegacySecurityOnly => {
                "The host offers only Standard RDP Security, which is not encrypted with TLS."
            }
            Self::AuthFailed => "The host refused the user name or password.",
            Self::Unreachable => "The host could not be reached.",
            Self::Timeout => "The host did not answer in time.",
            Self::TooLarge => "The host asked for a desktop larger than the helper allows.",
            Self::Redirect => "The host asked to redirect the connection, which is not supported.",
            Self::ServerClosed => "The host ended the session.",
            Self::Protocol => "The host sent something the helper does not accept.",
        }
    }
}

/// The certificate a probe found, for the app to show and pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertInfo {
    pub fingerprint: String,
    pub subject: String,
    pub issuer: String,
    pub not_after: String,
    pub security: Security,
}

/// A frame from the app that cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcError {
    Io(io::ErrorKind),
    /// The length field was 0.
    Empty,
    /// The length field was over [`MAX_INCOMING`].
    TooLarge,
    /// Stdin ended in the middle of a frame.
    Truncated,
    UnknownTag(u8),
    /// A field was missing, out of range, not UTF-8, or bytes were left over.
    Malformed,
}

impl fmt::Display for IpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Io(_) => "stdin read failed",
            Self::Empty => "empty frame",
            Self::TooLarge => "frame too large",
            Self::Truncated => "truncated frame",
            Self::UnknownTag(_) => "unknown message",
            Self::Malformed => "malformed message",
        })
    }
}

/// A frame's tag and payload.
pub type Frame = (u8, Zeroizing<Vec<u8>>);

/// Reads one frame. `Ok(None)` means stdin closed cleanly between frames.
/// The payload buffer is wiped when dropped, because it may hold the password.
pub fn read_frame(input: &mut impl Read) -> Result<Option<Frame>, IpcError> {
    let mut length = [0u8; 4];
    let mut filled = 0;
    while filled < length.len() {
        match input.read(&mut length[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => return Err(IpcError::Truncated),
            Ok(n) => filled += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(IpcError::Io(error.kind())),
        }
    }
    let length = u32::from_le_bytes(length);
    if length == 0 {
        return Err(IpcError::Empty);
    }
    if length > MAX_INCOMING {
        return Err(IpcError::TooLarge);
    }
    let mut body = Zeroizing::new(vec![0u8; length as usize]);
    input
        .read_exact(&mut body)
        .map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => IpcError::Truncated,
            kind => IpcError::Io(kind),
        })?;
    let tag = body[0];
    let payload = Zeroizing::new(body[1..].to_vec());
    Ok(Some((tag, payload)))
}

/// Decodes the payload of a frame from the app.
pub fn decode_command(tag: u8, mut payload: Zeroizing<Vec<u8>>) -> Result<Command, IpcError> {
    if tag == TAG_PASSWORD {
        if payload.len() > MAX_PASSWORD {
            return Err(IpcError::Malformed);
        }
        return match String::from_utf8(std::mem::take(&mut *payload)) {
            Ok(text) => Ok(Command::Password(Zeroizing::new(text))),
            Err(error) => {
                error.into_bytes().zeroize();
                Err(IpcError::Malformed)
            }
        };
    }
    let mut fields = Fields { rest: &payload };
    let command = match tag {
        TAG_PROBE => Command::Probe {
            host: fields.host()?,
            port: fields.port()?,
        },
        TAG_CONNECT => {
            let host = fields.host()?;
            let port = fields.port()?;
            let user = fields.text(MAX_NAME)?;
            let domain = fields.text(MAX_NAME)?;
            let pin = fields.text(MAX_NAME)?;
            let expect_nla = fields.flag()?;
            let width = fields.u16()?;
            let height = fields.u16()?;
            if user.is_empty() || !crate::tls::is_fingerprint(&pin) {
                return Err(IpcError::Malformed);
            }
            Command::Connect(ConnectRequest {
                host,
                port,
                user,
                domain: (!domain.is_empty()).then_some(domain),
                pin,
                expect_nla,
                width,
                height,
            })
        }
        TAG_KEY => Command::Key {
            keysym: fields.u32()?,
            down: fields.flag()?,
        },
        TAG_POINTER => Command::Pointer {
            x: fields.u16()?,
            y: fields.u16()?,
            mask: fields.u8()?,
        },
        TAG_RELEASE_ALL => Command::ReleaseAll,
        TAG_CTRL_ALT_DEL => Command::CtrlAltDel,
        TAG_VISIBLE => Command::Visible(fields.flag()?),
        TAG_CLOSE => Command::Close,
        other => return Err(IpcError::UnknownTag(other)),
    };
    if !fields.rest.is_empty() {
        return Err(IpcError::Malformed);
    }
    Ok(command)
}

/// The `Cert` message.
pub fn cert_message(cert: &CertInfo) -> Vec<u8> {
    let mut out = Vec::new();
    put_str(&mut out, &cert.fingerprint);
    put_str(&mut out, &plain_text(&cert.subject));
    put_str(&mut out, &plain_text(&cert.issuer));
    put_str(&mut out, &plain_text(&cert.not_after));
    out.push(cert.security as u8);
    framed(TAG_CERT, out)
}

/// The `Connected` message.
pub fn connected_message(width: u16, height: u16, security: Security) -> Vec<u8> {
    let mut out = Vec::with_capacity(5);
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.push(security as u8);
    framed(TAG_CONNECTED, out)
}

/// The `Ended` message with the code's fixed sentence.
pub fn ended_message(code: EndCode) -> Vec<u8> {
    let mut out = vec![code as u8];
    put_str(&mut out, code.message());
    framed(TAG_ENDED, out)
}

/// The `Frame` message from a whole RGBA image of `width` x `height`, with the
/// alpha of every pixel forced to 255. `None` when `rgba` has the wrong size.
pub fn frame_message(width: u16, height: u16, rgba: &[u8]) -> Option<Vec<u8>> {
    let pixels = usize::from(width) * usize::from(height);
    if rgba.len() != pixels * 4 {
        return None;
    }
    let body = 1 + 4 + rgba.len();
    let mut out = Vec::with_capacity(4 + body);
    out.extend_from_slice(&u32::try_from(body).ok()?.to_le_bytes());
    out.push(TAG_FRAME);
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    for pixel in rgba.as_chunks::<4>().0 {
        out.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
    }
    Some(out)
}

fn framed(tag: u8, payload: Vec<u8>) -> Vec<u8> {
    let length = u32::try_from(payload.len() + 1).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(payload.len() + 5);
    out.extend_from_slice(&length.to_le_bytes());
    out.push(tag);
    out.extend_from_slice(&payload);
    out
}

fn put_str(out: &mut Vec<u8>, text: &str) {
    let bytes = text.as_bytes();
    let length = bytes.len().min(usize::from(u16::MAX));
    out.extend_from_slice(&(length as u16).to_le_bytes());
    out.extend_from_slice(&bytes[..length]);
}

/// Server-controlled certificate text without control characters, cut to
/// [`MAX_CERT_TEXT`] bytes on a character boundary.
fn plain_text(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > MAX_CERT_TEXT {
            break;
        }
        out.push(c);
    }
    out
}

/// Cursor over a payload.
struct Fields<'a> {
    rest: &'a [u8],
}

impl Fields<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], IpcError> {
        if self.rest.len() < n {
            return Err(IpcError::Malformed);
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, IpcError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, IpcError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, IpcError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn flag(&mut self) -> Result<bool, IpcError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(IpcError::Malformed),
        }
    }

    fn text(&mut self, max: usize) -> Result<String, IpcError> {
        let length = usize::from(self.u16()?);
        if length > max {
            return Err(IpcError::Malformed);
        }
        let text = std::str::from_utf8(self.take(length)?).map_err(|_| IpcError::Malformed)?;
        if text.chars().any(char::is_control) {
            return Err(IpcError::Malformed);
        }
        Ok(text.to_owned())
    }

    fn host(&mut self) -> Result<String, IpcError> {
        let host = self.text(MAX_HOST)?;
        if host.is_empty() || host.contains(char::is_whitespace) {
            return Err(IpcError::Malformed);
        }
        Ok(host)
    }

    fn port(&mut self) -> Result<u16, IpcError> {
        match self.u16()? {
            0 => Err(IpcError::Malformed),
            port => Ok(port),
        }
    }
}

#[cfg(test)]
mod tests;
