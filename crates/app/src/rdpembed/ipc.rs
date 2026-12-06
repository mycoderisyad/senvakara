//! The app's side of the helper's wire format. `rdp-helper/src/ipc.rs` is
//! the contract; every tag, field and limit here mirrors it.
//!
//! A message is `u32 LE length` (tag + payload, at least 1), a `u8` tag and
//! the payload; `str` is a `u16 LE` byte length and UTF-8, `bool` one byte 0
//! or 1. The app encodes Probe, Connect + Password and the input messages;
//! it decodes Cert, Connected, Frame and Ended. The helper's output is
//! untrusted: a Frame is capped from its declared size before any pixel
//! buffer is allocated, other messages are capped at [`MAX_CONTROL`] bytes,
//! and anything malformed is refused.

use super::{CertInfo, RdpEnd, RdpFrame};
use senvakara_storage::{is_rdp_fingerprint, RdpSecurity};
use std::fmt;
use std::io::{self, Read};
use zeroize::Zeroizing;

/// Longest desktop side the helper decodes (`rdp-helper/src/limits.rs`).
pub(super) const MAX_SIDE: u16 = 8192;
/// Most desktop pixels the helper decodes (`rdp-helper/src/limits.rs`).
pub(super) const MAX_PIXELS: u32 = 16_777_216;

/// Longest host name the helper takes, in bytes.
const MAX_HOST: usize = 255;
/// Longest user or domain name the helper takes, in bytes.
const MAX_NAME: usize = 256;
/// Longest password the helper takes, in bytes.
pub(super) const MAX_PASSWORD: usize = 1024;
/// Longest certificate text (subject, issuer, expiry) the helper sends.
const MAX_CERT_TEXT: usize = 512;
/// Longest end sentence accepted from the helper. Its text is not shown.
const MAX_END_TEXT: usize = 512;
/// Largest message other than a Frame (a Cert is under 2 KiB).
const MAX_CONTROL: u32 = 4096;
/// Largest Frame: the tag, the two sides and [`MAX_PIXELS`] RGBA pixels.
const MAX_FRAME: u32 = 1 + 4 + MAX_PIXELS * 4;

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

/// Whether the helper decodes a desktop of `width` x `height`: each side
/// 1..=[`MAX_SIDE`] and at most [`MAX_PIXELS`] pixels.
pub(super) fn desktop_fits(width: u16, height: u16) -> bool {
    let sides = (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height);
    sides && u32::from(width) * u32::from(height) <= MAX_PIXELS
}

/// What the app asks the helper for to open a session.
pub(super) struct ConnectRequest<'a> {
    pub host: &'a str,
    pub port: u16,
    pub user: &'a str,
    pub domain: Option<&'a str>,
    /// The trusted fingerprint, `SHA256:AB:CD:...`.
    pub pin: &'a str,
    /// The host was trusted while it offered NLA.
    pub expect_nla: bool,
    pub width: u16,
    pub height: u16,
}

/// Input for a running session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Input {
    Key { keysym: u32, down: bool },
    Pointer { x: u16, y: u16, mask: u8 },
    ReleaseAll,
    CtrlAltDel,
    Visible(bool),
    Close,
}

/// The `Probe` message. Fails, with the reason, when the helper would refuse
/// the address or the port.
pub(super) fn probe_frame(host: &str, port: u16) -> Result<Vec<u8>, &'static str> {
    let mut payload = Vec::new();
    put_host(&mut payload, host, port)?;
    Ok(framed(TAG_PROBE, &payload))
}

/// The `Connect` message followed by the `Password` message, as one buffer
/// that is wiped when dropped. The two only ever leave together, so the
/// password cannot reach the helper without the pin it is checked against.
/// Fails, with the reason, when the helper would refuse a field.
pub(super) fn connect_frames(
    request: &ConnectRequest<'_>,
    password: &str,
) -> Result<Zeroizing<Vec<u8>>, &'static str> {
    let mut payload = Vec::new();
    put_host(&mut payload, request.host, request.port)?;
    if request.user.is_empty() {
        return Err("the user name is empty");
    }
    put_text(&mut payload, request.user, MAX_NAME)
        .ok_or("the user name must be at most 256 bytes without control characters")?;
    put_text(&mut payload, request.domain.unwrap_or(""), MAX_NAME)
        .ok_or("the domain must be at most 256 bytes without control characters")?;
    if !is_rdp_fingerprint(request.pin) {
        return Err("the trusted certificate fingerprint is malformed");
    }
    put_text(&mut payload, request.pin, MAX_NAME)
        .ok_or("the trusted certificate fingerprint is malformed")?;
    payload.push(u8::from(request.expect_nla));
    if !desktop_fits(request.width, request.height) {
        return Err(
            "the desktop size must be 1 to 8192 pixels a side and 16,777,216 pixels at most",
        );
    }
    payload.extend_from_slice(&request.width.to_le_bytes());
    payload.extend_from_slice(&request.height.to_le_bytes());
    if password.len() > MAX_PASSWORD {
        return Err("the password is longer than 1024 bytes");
    }
    // Sized once, so growing the buffer never leaves an unwiped copy of the
    // password behind in freed memory.
    let mut out = Zeroizing::new(Vec::with_capacity(5 + payload.len() + 5 + password.len()));
    out.extend_from_slice(&framed(TAG_CONNECT, &payload));
    out.extend_from_slice(&length_of(password.len()).to_le_bytes());
    out.push(TAG_PASSWORD);
    out.extend_from_slice(password.as_bytes());
    Ok(out)
}

/// The message for one input event.
pub(super) fn input_frame(input: Input) -> Vec<u8> {
    match input {
        Input::Key { keysym, down } => {
            let mut payload = keysym.to_le_bytes().to_vec();
            payload.push(u8::from(down));
            framed(TAG_KEY, &payload)
        }
        Input::Pointer { x, y, mask } => {
            let mut payload = Vec::with_capacity(5);
            payload.extend_from_slice(&x.to_le_bytes());
            payload.extend_from_slice(&y.to_le_bytes());
            payload.push(mask);
            framed(TAG_POINTER, &payload)
        }
        Input::ReleaseAll => framed(TAG_RELEASE_ALL, &[]),
        Input::CtrlAltDel => framed(TAG_CTRL_ALT_DEL, &[]),
        Input::Visible(visible) => framed(TAG_VISIBLE, &[u8::from(visible)]),
        Input::Close => framed(TAG_CLOSE, &[]),
    }
}

fn length_of(payload: usize) -> u32 {
    // Every message built here is far below 4 GiB.
    u32::try_from(payload + 1).unwrap_or(u32::MAX)
}

fn framed(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.extend_from_slice(&length_of(payload.len()).to_le_bytes());
    out.push(tag);
    out.extend_from_slice(payload);
    out
}

/// A `str` field; `None` when it is too long or has a control character.
fn put_text(out: &mut Vec<u8>, text: &str, max: usize) -> Option<()> {
    if text.len() > max || text.chars().any(char::is_control) {
        return None;
    }
    out.extend_from_slice(&u16::try_from(text.len()).ok()?.to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    Some(())
}

fn put_host(out: &mut Vec<u8>, host: &str, port: u16) -> Result<(), &'static str> {
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err("the address must be 1 to 255 bytes without spaces");
    }
    put_text(out, host, MAX_HOST).ok_or("the address must be 1 to 255 bytes without spaces")?;
    if port == 0 {
        return Err("the port must be 1 to 65535");
    }
    out.extend_from_slice(&port.to_le_bytes());
    Ok(())
}

/// A message from the helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum HelperMessage {
    Cert(CertInfo),
    Connected {
        width: u16,
        height: u16,
        security: RdpSecurity,
    },
    Frame(RdpFrame),
    /// The end code; the helper's fixed sentence is checked and dropped.
    Ended(RdpEnd),
}

/// A message from the helper that cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IpcError {
    Io(io::ErrorKind),
    /// The length field was 0.
    Empty,
    /// Longer than allowed for its kind, or a desktop over the limits.
    TooLarge,
    /// Stdout ended in the middle of a message.
    Truncated,
    UnknownTag(u8),
    /// A field was missing, out of range, not UTF-8, or bytes were left over.
    Malformed,
}

impl fmt::Display for IpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(kind) => write!(f, "read failed ({kind:?})"),
            Self::Empty => f.write_str("empty message"),
            Self::TooLarge => f.write_str("message too large"),
            Self::Truncated => f.write_str("truncated message"),
            Self::UnknownTag(tag) => write!(f, "unknown message {tag:#04x}"),
            Self::Malformed => f.write_str("malformed message"),
        }
    }
}

/// Reads one message. `Ok(None)` means stdout closed cleanly between
/// messages. Blocking.
pub(super) fn read_message(input: &mut impl Read) -> Result<Option<HelperMessage>, IpcError> {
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
    if length > MAX_FRAME {
        return Err(IpcError::TooLarge);
    }
    let mut tag = [0u8; 1];
    read_exact(input, &mut tag)?;
    if tag[0] == TAG_FRAME {
        return read_frame(input, length).map(Some);
    }
    if length > MAX_CONTROL {
        return Err(IpcError::TooLarge);
    }
    let mut payload = vec![0u8; length as usize - 1];
    read_exact(input, &mut payload)?;
    decode(tag[0], &payload).map(Some)
}

fn read_exact(input: &mut impl Read, buffer: &mut [u8]) -> Result<(), IpcError> {
    input
        .read_exact(buffer)
        .map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => IpcError::Truncated,
            kind => IpcError::Io(kind),
        })
}

/// The rest of a Frame of `length` bytes (tag included). The pixel buffer
/// is allocated only after the declared size passed the helper's limits and
/// matches the length exactly.
fn read_frame(input: &mut impl Read, length: u32) -> Result<HelperMessage, IpcError> {
    if length < 5 {
        return Err(IpcError::Malformed);
    }
    let mut size = [0u8; 4];
    read_exact(input, &mut size)?;
    let width = u16::from_le_bytes([size[0], size[1]]);
    let height = u16::from_le_bytes([size[2], size[3]]);
    if !desktop_fits(width, height) {
        return Err(IpcError::TooLarge);
    }
    let bytes = usize::from(width) * usize::from(height) * 4;
    if length as usize != 5 + bytes {
        return Err(IpcError::Malformed);
    }
    let mut rgba = vec![0u8; bytes];
    read_exact(input, &mut rgba)?;
    Ok(HelperMessage::Frame(RdpFrame {
        width,
        height,
        rgba,
    }))
}

fn decode(tag: u8, payload: &[u8]) -> Result<HelperMessage, IpcError> {
    let mut fields = Fields { rest: payload };
    let message = match tag {
        TAG_CERT => {
            let fingerprint = fields.text(MAX_NAME)?;
            if !is_rdp_fingerprint(&fingerprint) {
                return Err(IpcError::Malformed);
            }
            HelperMessage::Cert(CertInfo {
                fingerprint,
                subject: fields.text(MAX_CERT_TEXT)?,
                issuer: fields.text(MAX_CERT_TEXT)?,
                not_after: fields.text(MAX_CERT_TEXT)?,
                security: fields.security()?,
            })
        }
        TAG_CONNECTED => {
            let width = fields.u16()?;
            let height = fields.u16()?;
            if !desktop_fits(width, height) {
                return Err(IpcError::TooLarge);
            }
            HelperMessage::Connected {
                width,
                height,
                security: fields.security()?,
            }
        }
        TAG_ENDED => {
            let end = RdpEnd::from_code(fields.u8()?).ok_or(IpcError::Malformed)?;
            fields.text(MAX_END_TEXT)?;
            HelperMessage::Ended(end)
        }
        other => return Err(IpcError::UnknownTag(other)),
    };
    if !fields.rest.is_empty() {
        return Err(IpcError::Malformed);
    }
    Ok(message)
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

    fn security(&mut self) -> Result<RdpSecurity, IpcError> {
        match self.u8()? {
            1 => Ok(RdpSecurity::Nla),
            2 => Ok(RdpSecurity::Tls),
            _ => Err(IpcError::Malformed),
        }
    }

    /// A `str` of at most `max` bytes without control characters.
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
}

#[cfg(test)]
mod tests;
