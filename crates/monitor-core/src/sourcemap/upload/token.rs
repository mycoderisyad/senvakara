//! The hub's own upload token. The bundler plugins send an auth token as
//! `Authorization: Bearer <token>` (Sentry API reference, bearer auth on the
//! chunk upload and assemble endpoints). The hub issues one token per error
//! project, shown on the Set up screen beside the DSN and set as the
//! plugin's `authToken`. Unlike the DSN's public key it is a secret: it lets
//! its holder store maps for the project.
//!
//! The hub keeps only the token's SHA-256, never the token, and compares
//! digests in constant time, so neither the store nor the timing of a
//! refusal gives the token away. The token is `svk_upload_` and 64 hex
//! digits of 32 random bytes the caller draws from the OS.

use sha2::{Digest, Sha256};

/// Start of every upload token, so a leaked one is recognisable.
pub const UPLOAD_TOKEN_PREFIX: &str = "svk_upload_";

/// A new token from 32 random bytes, and the SHA-256 to store for it. Show
/// the token once on the Set up screen; store only the digest.
pub fn new_upload_token(random: [u8; 32]) -> (String, [u8; 32]) {
    let hex: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let token = format!("{UPLOAD_TOKEN_PREFIX}{hex}");
    let digest = Sha256::digest(token.as_bytes()).into();
    (token, digest)
}

/// The token of an `Authorization` header value: the `Bearer` scheme in any
/// case, one or more spaces, and a token of visible ASCII. `None` for
/// another scheme or an empty token.
pub fn bearer_token(authorization: &str) -> Option<&str> {
    let (scheme, token) = authorization.trim().split_once(' ')?;
    let token = token.trim_start_matches(' ');
    let visible = !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic());
    (scheme.eq_ignore_ascii_case("bearer") && visible).then_some(token)
}

/// Whether `presented` is the token whose SHA-256 is `stored`. The digests
/// are compared without an early exit, so the time taken does not depend
/// on how much of the token was right; a token of the wrong shape is
/// refused after the same work.
pub fn token_matches(presented: &str, stored: &[u8; 32]) -> bool {
    let digest = Sha256::digest(presented.as_bytes());
    let difference = digest
        .iter()
        .zip(stored)
        .fold(0u8, |acc, (a, b)| acc | (a ^ b));
    let well_formed = presented
        .strip_prefix(UPLOAD_TOKEN_PREFIX)
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    std::hint::black_box(difference) == 0 && well_formed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_token_matches_its_digest_and_nothing_else() {
        let (token, digest) = new_upload_token([7; 32]);
        assert!(token.starts_with(UPLOAD_TOKEN_PREFIX));
        assert_eq!(token.len(), UPLOAD_TOKEN_PREFIX.len() + 64);
        assert!(token_matches(&token, &digest));
        let mut wrong = token.clone();
        wrong.pop();
        wrong.push('0');
        assert!(!token_matches(&wrong, &digest));
        assert!(!token_matches("", &digest));
        let (other, _) = new_upload_token([8; 32]);
        assert!(!token_matches(&other, &digest));
    }

    #[test]
    fn only_a_bearer_header_yields_a_token() {
        assert_eq!(bearer_token("Bearer abc"), Some("abc"));
        assert_eq!(bearer_token("bearer   abc "), Some("abc"));
        assert_eq!(bearer_token("Basic abc"), None);
        assert_eq!(bearer_token("Bearer "), None);
        assert_eq!(bearer_token("Bearer a b"), None);
        assert_eq!(bearer_token("Bearerabc"), None);
    }
}
