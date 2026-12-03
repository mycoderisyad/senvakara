//! A throw-away secret and the forms a script can print it in. Written
//! apart from the app's redaction code (`senvakara_workflow::redact`), so
//! the check does not trust the code it tests.

use std::fmt::Write;

const ALPHANUMERIC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
/// Characters that need escaping somewhere: quote, backslash, space, plus
/// and slash.
const SPECIAL: [char; 5] = ['"', '\\', ' ', '+', '/'];

/// 24 random characters that include each of [`SPECIAL`] once, never first
/// or last (a trailing space would be trimmed by some readers).
pub(crate) fn random_secret() -> String {
    let mut bytes = Vec::new();
    for _ in 0..2 {
        bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    let mut chars: Vec<char> = bytes[..19]
        .iter()
        .map(|b| char::from(ALPHANUMERIC[usize::from(*b) % ALPHANUMERIC.len()]))
        .collect();
    for (special, pick) in SPECIAL.into_iter().zip(&bytes[19..]) {
        let at = 1 + usize::from(*pick) % (chars.len() - 1);
        chars.insert(at, special);
    }
    chars.into_iter().collect()
}

/// Standard or URL-safe base64, with or without `=` padding.
fn base64(bytes: &[u8], url_safe: bool, padded: bool) -> String {
    let alphabet: &[u8; 64] = if url_safe {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
    } else {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
    };
    let mut out = String::new();
    for group in bytes.chunks(3) {
        let n = group
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        let chars = group.len() + 1;
        for i in 0..4 {
            if i < chars {
                out.push(char::from(alphabet[((n >> (18 - 6 * i)) & 63) as usize]));
            } else if padded {
                out.push('=');
            }
        }
    }
    out
}

/// The part of the base64 of `lead` filler bytes followed by `secret` that
/// does not depend on the filler: whole 4-character groups inside the
/// secret. What `printf 'xx%s' "$secret" | base64` prints around it differs
/// only outside this part.
fn base64_inside(secret: &str, lead: usize) -> String {
    let mut bytes = vec![b'x'; lead];
    bytes.extend_from_slice(secret.as_bytes());
    let all = base64(&bytes, false, false);
    all[lead.div_ceil(3) * 4..bytes.len() / 3 * 4].to_string()
}

/// Percent-encoding with `%XX` for everything but `A-Za-z0-9-._~`; a space
/// is `%20`, or `+` (and a plus `%2B`) when `space_plus` is set.
fn percent(secret: &str, upper: bool, space_plus: bool) -> String {
    let mut out = String::new();
    for b in secret.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(b));
            }
            b' ' if space_plus => out.push('+'),
            _ if upper => write!(out, "%{b:02X}").unwrap(),
            _ => write!(out, "%{b:02x}").unwrap(),
        }
    }
    out
}

fn hex(secret: &str, upper: bool) -> String {
    let mut out = String::new();
    for b in secret.bytes() {
        if upper {
            write!(out, "{b:02X}").unwrap();
        } else {
            write!(out, "{b:02x}").unwrap();
        }
    }
    out
}

/// The text of a JSON string holding `secret`, without the quotes.
fn json(secret: &str) -> String {
    secret.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Every form worth looking for, each with the name printed in the report.
pub(crate) fn variants(secret: &str) -> Vec<(&'static str, String)> {
    vec![
        ("raw", secret.to_string()),
        ("base64", base64(secret.as_bytes(), false, true)),
        (
            "base64 without padding",
            base64(secret.as_bytes(), false, false),
        ),
        ("base64 url-safe", base64(secret.as_bytes(), true, false)),
        (
            "base64 inside longer text, offset 1",
            base64_inside(secret, 1),
        ),
        (
            "base64 inside longer text, offset 2",
            base64_inside(secret, 2),
        ),
        ("percent-encoded", percent(secret, true, false)),
        ("percent-encoded, lower case", percent(secret, false, false)),
        ("percent-encoded, space as +", percent(secret, true, true)),
        ("hex", hex(secret, false)),
        ("hex, upper case", hex(secret, true)),
        ("JSON string", json(secret)),
    ]
}
