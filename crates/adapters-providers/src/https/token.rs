//! A provider token as a type that never shows itself: no `Display`, a
//! `Debug` that prints no part of it, no `Clone`, and wiped when dropped.
//! Only [`Https::send`](super::Https::send) reads it, to write the
//! `Authorization` header.

use super::HttpError;
use std::fmt;

/// Longest token accepted, in bytes.
const MAX_LEN: usize = 1024;

/// A bearer token for one provider. Make it right before a call from the
/// text read out of the OS credential store and drop it after.
pub struct Token(String);

impl Token {
    /// Takes `text` as a token. Fails with [`HttpError::Refused`] unless it
    /// is 1 to 1,024 visible ASCII characters, so a stray newline can never
    /// split a request; the text is wiped either way.
    pub fn new(text: String) -> Result<Token, HttpError> {
        let token = Token(text);
        let bytes = token.0.as_bytes();
        if bytes.is_empty() || bytes.len() > MAX_LEN || !bytes.iter().all(u8::is_ascii_graphic) {
            return Err(HttpError::Refused(
                "The token is empty or has characters a token never has. Paste the token again."
                    .into(),
            ));
        }
        Ok(token)
    }

    /// The secret itself, for the `Authorization` header and for blanking
    /// it out of error text. Never format it.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Overwrites `secret` with zeros before its memory is freed. Best effort:
/// without `unsafe` the compiler is only discouraged, through `black_box`,
/// from dropping the writes, and earlier copies are not reached.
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
        assert!(Token::new("vcp_abc123".into()).is_ok());
        assert!(Token::new("t".repeat(1024)).is_ok());
        for text in ["", "two words", "line\nbreak", "tab\t", "caf\u{e9}"] {
            assert!(Token::new(text.into()).is_err(), "{text:?} was accepted");
        }
        assert!(Token::new("t".repeat(1025)).is_err());
    }

    #[test]
    fn debug_shows_no_part_of_the_token() {
        let token = Token::new("secret-value-42".into()).unwrap();
        let text = format!("{token:?} {:?}", Some(&token));
        assert!(!text.contains("secret"), "{text}");
        assert!(!text.contains("42"), "{text}");
    }

    #[test]
    fn a_refused_token_does_not_echo_its_text() {
        let error = Token::new("bad token\n".into()).unwrap_err();
        assert!(!format!("{error} {error:?}").contains("bad token"));
    }

    #[test]
    fn a_wiped_secret_is_left_empty() {
        let mut secret = String::from("device-code");
        wipe(&mut secret);
        assert!(secret.is_empty());
    }
}
