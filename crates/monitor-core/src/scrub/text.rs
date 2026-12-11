//! Secrets recognised by their shape inside free text.
//!
//! Four cheap passes, each linear in the text: PEM private-key blocks;
//! credentials in URLs (`scheme://user:pass@host`); `Bearer`/`Basic`
//! authorisation values and JSON Web Tokens; and `name=value`,
//! `name: value` or `"name": "value"` where the name is sensitive by
//! [`super::is_sensitive_key`]. The patterns follow `redact` of
//! `crates/secrets` with the Sentry denylist; that crate is not a dependency
//! because it pulls in the OS credential store.

use super::{is_sensitive_key, FILTERED};

/// `text` with secrets recognised by shape replaced by `[Filtered]`.
pub fn scrub_text(text: &str) -> String {
    let text = pem(text);
    let text = url_credentials(&text);
    let text = auth_values(&text);
    let text = jwt(&text);
    pairs(&text)
}

fn pem(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("-----BEGIN ") {
        let after = rest.get(start + 11..).unwrap_or_default();
        let Some(label_end) = after.find("-----") else {
            break;
        };
        let label = after.get(..label_end).unwrap_or_default();
        let head = rest.get(..start).unwrap_or_default();
        if !label.ends_with("PRIVATE KEY") {
            let keep = start + 11 + label_end + 5;
            out.push_str(rest.get(..keep).unwrap_or(rest));
            rest = rest.get(keep..).unwrap_or_default();
            continue;
        }
        out.push_str(head);
        out.push_str(FILTERED);
        let body = after.get(label_end + 5..).unwrap_or_default();
        rest = match body.find("-----END ") {
            Some(end) => {
                let tail = body.get(end + 9..).unwrap_or_default();
                tail.find("-----")
                    .and_then(|close| tail.get(close + 5..))
                    .unwrap_or_default()
            }
            None => "",
        };
    }
    out.push_str(rest);
    out
}

/// Replaces the user part of `scheme://user[:pass]@host`.
fn url_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(scheme_end) = rest.find("://") {
        let start = scheme_end + 3;
        let after = rest.get(start..).unwrap_or_default();
        let authority_len = after
            .find(|c: char| matches!(c, '/' | '?' | '#') || c.is_whitespace())
            .unwrap_or(after.len());
        let authority = after.get(..authority_len).unwrap_or_default();
        out.push_str(rest.get(..start).unwrap_or_default());
        match authority.rfind('@') {
            Some(at) if at > 0 => {
                out.push_str(FILTERED);
                rest = after.get(at..).unwrap_or_default();
            }
            _ => rest = after,
        }
    }
    out.push_str(rest);
    out
}

/// Characters of a token, as in RFC 6750 `b64token`.
fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=')
}

/// Replaces the value after `Bearer ` or `Basic ` (any case).
fn auth_values(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let scheme = ["bearer ", "basic "]
            .into_iter()
            .find(|s| lower.get(i..).is_some_and(|rest| rest.starts_with(s)));
        let at_word = i == 0 || !bytes.get(i - 1).is_some_and(u8::is_ascii_alphanumeric);
        if let (Some(scheme), true) = (scheme, at_word) {
            let start = i + scheme.len();
            let len = bytes
                .get(start..)
                .unwrap_or_default()
                .iter()
                .take_while(|&&b| is_token_byte(b))
                .count();
            if len >= 8 {
                out.push_str(text.get(copied..start).unwrap_or_default());
                out.push_str(FILTERED);
                copied = start + len;
                i = copied;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(text.get(copied..).unwrap_or_default());
    out
}

/// Replaces `eyJ...` tokens of three dot-separated base64url parts.
fn jwt(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut i = 0;
    let part = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    while let Some(found) = text.get(i..).and_then(|rest| rest.find("eyJ")) {
        let start = i + found;
        let mut end = start;
        let mut dots = 0;
        while let Some(b) = bytes.get(end) {
            if part(b) {
                end += 1;
            } else if *b == b'.' && dots < 2 && bytes.get(end + 1).is_some_and(part) {
                dots += 1;
                end += 1;
            } else {
                break;
            }
        }
        let at_word = start == 0 || !bytes.get(start - 1).is_some_and(part);
        if dots == 2 && at_word {
            out.push_str(text.get(copied..start).unwrap_or_default());
            out.push_str(FILTERED);
            copied = end;
        }
        i = end.max(start + 3);
    }
    out.push_str(text.get(copied..).unwrap_or_default());
    out
}

/// Longest name looked at before a separator.
const MAX_NAME: usize = 64;

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

/// Replaces values of `name=value`, `name: value` and `"name": "value"`
/// when the name is sensitive.
fn pairs(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let separator = matches!(bytes.get(i), Some(b'=' | b':'))
            // `Class::method` and `a == b` are not pairs.
            && bytes.get(i + 1) != bytes.get(i)
            && (i == 0 || bytes.get(i - 1) != bytes.get(i));
        if !separator || i < copied {
            i += 1;
            continue;
        }
        let mut name_end = i;
        while name_end > 0 && matches!(bytes.get(name_end - 1), Some(b' ' | b'"' | b'\'')) {
            name_end -= 1;
        }
        let mut name_start = name_end;
        while name_start > 0
            && name_end - name_start < MAX_NAME
            && bytes.get(name_start - 1).is_some_and(|&b| is_name_byte(b))
        {
            name_start -= 1;
        }
        let name = text.get(name_start..name_end).unwrap_or_default();
        if name.is_empty() || !is_sensitive_key(name) {
            i += 1;
            continue;
        }
        let mut start = i + 1;
        while bytes.get(start) == Some(&b' ') {
            start += 1;
        }
        let quote = bytes
            .get(start)
            .copied()
            .filter(|b| matches!(b, b'"' | b'\''));
        if quote.is_some() {
            start += 1;
        }
        let rest = bytes.get(start..).unwrap_or_default();
        let len = match quote {
            Some(q) => rest.iter().position(|&b| b == q).unwrap_or(rest.len()),
            None => rest
                .iter()
                .position(|&b| {
                    b.is_ascii_whitespace()
                        || matches!(b, b'&' | b';' | b',' | b'"' | b'\'' | b'}' | b')' | b']')
                })
                .unwrap_or(rest.len()),
        };
        if len > 0 {
            out.push_str(text.get(copied..start).unwrap_or_default());
            out.push_str(FILTERED);
            copied = start + len;
            i = copied;
        } else {
            i += 1;
        }
    }
    out.push_str(text.get(copied..).unwrap_or_default());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_pairs_lose_their_values_in_every_form() {
        assert_eq!(
            scrub_text("user=dev password=hunter2 port=22"),
            "user=dev password=[Filtered] port=22"
        );
        assert_eq!(
            scrub_text(r#"{"api_key": "abc def", "id": 3}"#),
            r#"{"api_key": "[Filtered]", "id": 3}"#
        );
        assert_eq!(
            scrub_text("GET /cb?code=1&access_token=abc123&x=1"),
            "GET /cb?code=1&access_token=[Filtered]&x=1"
        );
        assert_eq!(scrub_text("SessionId: 9f8e;"), "SessionId: [Filtered];");
    }

    #[test]
    fn harmless_text_is_left_alone() {
        for text in [
            "Error: assignment to entry in nil map",
            "Illuminate\\Session\\Middleware\\StartSession::handle",
            "select * from \"sessions\" where \"id\" = ? limit 1",
            "http://127.0.0.1:3055/api/boom",
            "a == b",
            "",
        ] {
            assert_eq!(scrub_text(text), text);
        }
    }

    #[test]
    fn bearer_tokens_jwts_and_url_credentials_are_filtered() {
        assert_eq!(
            scrub_text("Authorization was Bearer abcdefgh12345678 then"),
            "Authorization was Bearer [Filtered] then"
        );
        assert_eq!(
            scrub_text("t eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl x"),
            "t [Filtered] x"
        );
        assert_eq!(
            scrub_text("postgres://app:s3cret@db.internal:5432/x"),
            "postgres://[Filtered]@db.internal:5432/x"
        );
    }

    #[test]
    fn private_keys_are_filtered_and_public_ones_kept() {
        let private = "a -----BEGIN RSA PRIVATE KEY-----\nAAA\n-----END RSA PRIVATE KEY----- b";
        assert_eq!(scrub_text(private), "a [Filtered] b");
        let public = "-----BEGIN PUBLIC KEY-----\nAAA\n-----END PUBLIC KEY-----";
        assert_eq!(scrub_text(public), public);
    }

    #[test]
    fn odd_text_does_not_panic() {
        for text in [
            "=",
            ":",
            "é=é",
            "password=",
            "eyJ",
            "eyJa.b",
            "x://@",
            "-----BEGIN ",
        ] {
            scrub_text(text);
        }
    }
}
