//! Plain-text fields and the address and port tokens of log lines.

use std::fmt::Write as _;
use std::net::IpAddr;

/// Longest host name accepted where an address is expected.
const MAX_HOST_BYTES: usize = 253;

/// Text from a host as plain data: control characters, and the Unicode
/// characters that reorder or hide text (bidirectional overrides and
/// isolates, zero-width marks), are written as `\x1b` or `\u{202e}`, then
/// the result is cut at `max` bytes on a character boundary. Returns
/// whether it was cut.
pub(super) fn plain_text(input: &str, max: usize) -> (String, bool) {
    let mut out = String::with_capacity(input.len().min(max));
    for c in input.chars() {
        let start = out.len();
        if c.is_control() && (c as u32) < 0x100 {
            let _ = write!(out, "\\x{:02x}", c as u32);
        } else if c.is_control() || hides_text(c) {
            let _ = write!(out, "\\u{{{:x}}}", c as u32);
        } else {
            out.push(c);
        }
        if out.len() > max {
            out.truncate(start);
            return (out, true);
        }
    }
    (out, false)
}

/// Characters that change how the text around them is drawn.
fn hides_text(c: char) -> bool {
    matches!(
        c as u32,
        0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2069 | 0xFEFF
    )
}

/// A field cut to `max`, with the cut recorded in `truncated`.
pub(super) fn field(input: &str, max: usize, truncated: &mut bool) -> String {
    let (text, cut) = plain_text(input, max);
    *truncated |= cut;
    text
}

/// An address token of an sshd or fail2ban line: an IP address, written
/// back in its canonical form, or a host name (sshd prints one with
/// `UseDNS yes`). `None` for anything else.
pub(super) fn address(token: &str) -> Option<String> {
    if let Ok(ip) = token.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    let host_like = !token.is_empty()
        && token.len() <= MAX_HOST_BYTES
        && token
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b));
    host_like.then(|| token.to_string())
}

/// A decimal port, 0 to 65535, nothing else.
pub(super) fn port(token: &str) -> Option<u16> {
    if token.is_empty() || token.len() > 5 || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    token.parse().ok()
}

/// Splits `<address> port <port>` off the end of `text`, returning what
/// stood before it (without the separating space), the address and the
/// port. Reading from the right keeps a user name that holds spaces, or
/// even `from ... port ...`, on the left where it belongs.
pub(super) fn split_address_port(text: &str) -> Option<(&str, String, u16)> {
    let mut words = text.rsplitn(4, ' ');
    let port_token = words.next()?;
    let keyword = words.next()?;
    let address_token = words.next()?;
    let before = words.next().unwrap_or("");
    if keyword != "port" {
        return None;
    }
    Some((before, address(address_token)?, port(port_token)?))
}
