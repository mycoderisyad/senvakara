//! Masking secret values in what a run shows and writes (ADR-033,
//! WF-PROD-25). A script may print a secret not only as typed but encoded:
//! inside base64 (a basic-auth header, a Kubernetes manifest), percent-encoded
//! in a URL, as hex or inside a JSON string. Every such form of a value is
//! masked as an exact substring with [`REDACTED`].
//!
//! - Values shorter than [`MIN_SECRET_CHARS`] are not masked at all, and
//!   derived forms shorter than [`MIN_FORM_LEN`] are dropped, because they
//!   would blank out ordinary words.
//! - Base64 is matched in the standard and the URL-safe alphabet, with and
//!   without padding, and by the stable inner part of the encoding when the
//!   value sits at byte offset 0, 1 or 2 of a longer encoded text.
//! - Matches of all forms are merged before anything is replaced, so two
//!   overlapping secrets leave no piece of either behind.

/// What a masked value is replaced with.
pub const REDACTED: &str = "[secret]";
/// Shortest value that is masked.
pub const MIN_SECRET_CHARS: usize = 4;
/// Shortest derived form that is masked.
pub const MIN_FORM_LEN: usize = 6;

const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_SAFE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Every form of `secret` to mask, longest first and without repeats: the
/// value and each of its lines as typed, and their base64, percent, hex and
/// JSON forms. Empty when the value is too short to mask.
pub fn secret_forms(secret: &str) -> Vec<String> {
    let mut forms: Vec<String> = Vec::new();
    let pieces = std::iter::once(secret)
        .chain(secret.lines())
        .map(str::trim_end)
        .filter(|p| p.chars().count() >= MIN_SECRET_CHARS);
    for piece in pieces {
        forms.push(piece.to_string());
        forms.extend(
            derived(piece.as_bytes())
                .into_iter()
                .filter(|f| f.chars().count() >= MIN_FORM_LEN),
        );
        forms.extend(json_escaped(piece).filter(|f| f.chars().count() >= MIN_FORM_LEN));
    }
    forms.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    forms.dedup();
    forms
}

/// `text` with every occurrence of every form replaced by [`REDACTED`].
/// Overlapping and adjacent matches become one mark.
pub fn redact(text: &str, forms: &[String]) -> String {
    let spans = spans(text, forms);
    if spans.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end) in spans {
        out.push_str(&text[at..start]);
        out.push_str(REDACTED);
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

/// Where a stream that has buffered `bytes` may be cut so that no form is
/// split between what goes out now and what stays: everything after the cut
/// (at most the longest form minus one byte) is kept for the next chunk.
/// Never cuts inside a UTF-8 sequence or inside a complete match.
pub fn safe_cut(bytes: &[u8], forms: &[String]) -> usize {
    let longest = forms.iter().map(String::len).max().unwrap_or(0);
    let mut cut = bytes.len().saturating_sub(longest.saturating_sub(1));
    while cut > 0 && cut < bytes.len() && bytes[cut] & 0xC0 == 0x80 {
        cut -= 1;
    }
    let found = match std::str::from_utf8(bytes) {
        Ok(text) => spans(text, forms),
        // Output that is not UTF-8 (or ends inside a character).
        Err(_) => byte_spans(bytes, forms),
    };
    found
        .into_iter()
        .find(|&(start, end)| start < cut && cut < end)
        .map_or(cut, |(_, end)| end)
}

/// Byte ranges of `text` covered by some form, sorted and merged.
fn spans(text: &str, forms: &[String]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    for form in forms.iter().filter(|f| !f.is_empty()) {
        let step = form.chars().next().map_or(1, char::len_utf8);
        let mut from = 0;
        while let Some(at) = text.get(from..).and_then(|rest| rest.find(form.as_str())) {
            let start = from + at;
            found.push((start, start + form.len()));
            from = start + step;
        }
    }
    merge(found)
}

/// Like [`spans`], over bytes that are not valid UTF-8.
fn byte_spans(bytes: &[u8], forms: &[String]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    for form in forms.iter().map(String::as_bytes).filter(|f| !f.is_empty()) {
        for (start, window) in bytes.windows(form.len()).enumerate() {
            if window == form {
                found.push((start, start + form.len()));
            }
        }
    }
    merge(found)
}

fn merge(mut found: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    found.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(found.len());
    for (start, end) in found {
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out
}

/// The encoded forms of one value: base64 (two alphabets, padded, bare and
/// at three alignments), percent-encoded (four spellings) and hex.
fn derived(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    for alphabet in [STANDARD, URL_SAFE] {
        out.push(base64(bytes, alphabet, true));
        out.push(base64(bytes, alphabet, false));
        for offset in 0..3 {
            out.push(base64_inner(bytes, offset, alphabet));
        }
    }
    for upper in [true, false] {
        for plus in [false, true] {
            out.push(percent(bytes, upper, plus));
        }
    }
    out.push(hex(bytes, false));
    out.push(hex(bytes, true));
    out
}

fn base64(bytes: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, b)| acc | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(alphabet[(n >> (18 - 6 * i) & 63) as usize]));
            } else if pad {
                out.push('=');
            }
        }
    }
    out
}

/// The characters of the encoding of `bytes` that do not depend on what
/// surrounds them when they start at byte `offset` of a longer text: those
/// whose six bits all come from `bytes`.
fn base64_inner(bytes: &[u8], offset: usize, alphabet: &[u8; 64]) -> String {
    let mut framed = vec![0u8; offset];
    framed.extend_from_slice(bytes);
    framed.extend_from_slice(&[0, 0]);
    let encoded = base64(&framed, alphabet, false);
    let start = (8 * offset).div_ceil(6);
    let end = (8 * (offset + bytes.len())) / 6;
    encoded.get(start..end).unwrap_or_default().to_string()
}

/// RFC 3986 percent-encoding: everything but letters, digits and `-._~` as
/// `%XX`; a space as `%20` or, as in a form body, `+`.
fn percent(bytes: &[u8], upper: bool, plus: bool) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for &b in bytes {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(b));
            }
            b' ' if plus => out.push('+'),
            _ if upper => out.push_str(&format!("%{b:02X}")),
            _ => out.push_str(&format!("%{b:02x}")),
        }
    }
    out
}

fn hex(bytes: &[u8], upper: bool) -> String {
    bytes
        .iter()
        .map(|b| {
            if upper {
                format!("{b:02X}")
            } else {
                format!("{b:02x}")
            }
        })
        .collect()
}

/// The value as it appears inside a JSON string (quotes left out).
fn json_escaped(value: &str) -> Option<String> {
    let quoted = serde_json::to_string(value).ok()?;
    quoted
        .strip_prefix('"')
        .and_then(|q| q.strip_suffix('"'))
        .map(str::to_string)
}

#[cfg(test)]
mod tests;
