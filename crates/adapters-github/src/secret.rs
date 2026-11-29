//! Rules for secret text: the shape a token must have before it goes into a
//! header or a form, and a best-effort wipe of a secret this crate owns.

use crate::Error;

/// Longest token, refresh token or device code accepted, in bytes.
const MAX_LEN: usize = 1024;

/// Whether `text` could be a GitHub token, refresh token or device code:
/// 1 to 1,024 visible ASCII characters. No prefix is required, because
/// GitHub may change them.
pub(crate) fn is_token(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_LEN && text.bytes().all(|b| b.is_ascii_graphic())
}

/// Refuses a token that could not be a GitHub token before it goes into a
/// header, so a stray newline can never split the request.
pub(crate) fn check_token(token: &str) -> Result<(), Error> {
    if !is_token(token) {
        return Err(Error::Invalid(
            "The saved GitHub token is empty or has characters a token never has. Save the token again.".into(),
        ));
    }
    Ok(())
}

/// Overwrites `secret` with zeros before its memory is freed. Best effort:
/// without `unsafe` the compiler is only discouraged, through `black_box`,
/// from dropping the writes, and earlier copies made by the allocator or by
/// serde are not reached.
pub(crate) fn wipe(secret: &mut String) {
    let mut bytes = std::mem::take(secret).into_bytes();
    bytes.fill(0);
    std::hint::black_box(&bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_one_to_1024_visible_ascii_characters() {
        assert!(is_token("ghu_abc123"));
        assert!(is_token("any-prefix.or_none"));
        assert!(is_token(&"t".repeat(1024)));
        for text in ["", "two words", "line\nbreak", "tab\t", "caf\u{e9}"] {
            assert!(!is_token(text), "{text:?} was accepted");
        }
        assert!(!is_token(&"t".repeat(1025)));
    }

    #[test]
    fn a_wiped_secret_is_left_empty() {
        let mut secret = String::from("device-code");
        wipe(&mut secret);
        assert!(secret.is_empty());
    }
}
