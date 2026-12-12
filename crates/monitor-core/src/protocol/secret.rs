//! The per-host secret that write requests carry (`MONITORING.md` §10).
//!
//! At install the desktop draws [`SECRET_LEN`] random bytes, keeps them in
//! the OS credential store and writes only their [`SecretHash`] into the
//! agent's configuration, so a reader of that file learns nothing it could
//! send. A write request (configuration or rule update) carries the secret
//! as 64 lowercase hex characters in a `"auth": {"secret": "..."}` member
//! of its params ([`WriteAuth`]). The agent hashes what it received and
//! compares the two hashes in constant time.
//!
//! The secret is random and as long as the hash, so a plain SHA-256 (with a
//! domain prefix) is enough; a slow password hash would add nothing.

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Bytes of a per-host secret; on the wire twice as many hex characters.
pub const SECRET_LEN: usize = 32;

/// Separates this hash from any other SHA-256 of the same bytes.
const DOMAIN: &[u8] = b"senvakara-agent-secret-v1\n";

/// SHA-256 of the domain prefix and the secret's bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretHash([u8; 32]);

impl SecretHash {
    /// The hash of a secret given as 64 hex characters, `None` when the text
    /// is not a secret of the right length.
    pub fn of_secret_hex(secret_hex: &str) -> Option<Self> {
        let secret = decode_hex::<SECRET_LEN>(secret_hex)?;
        Some(Self::of_secret(&secret))
    }

    pub fn of_secret(secret: &[u8; SECRET_LEN]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(DOMAIN);
        hasher.update(secret);
        Self(hasher.finalize().into())
    }

    /// A stored hash as written in the configuration (64 hex characters).
    pub fn from_hex(text: &str) -> Option<Self> {
        decode_hex::<32>(text).map(Self)
    }

    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Whether `presented` (64 hex characters) is the secret of this hash.
    ///
    /// The two hashes are compared over all 32 bytes whatever their
    /// content, so the time taken says nothing about how much matched. A
    /// malformed secret is refused at once; its format is public.
    pub fn matches(&self, presented: &str) -> bool {
        match Self::of_secret_hex(presented) {
            Some(other) => constant_time_eq(&self.0, &other.0),
            None => false,
        }
    }
}

impl fmt::Debug for SecretHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretHash(..)")
    }
}

/// The `auth` member of a write request's params.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteAuth {
    /// The per-host secret, 64 lowercase hex characters.
    pub secret: String,
}

impl fmt::Debug for WriteAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WriteAuth { secret: <redacted> }")
    }
}

/// Stands for a secret in `Debug` output: prints `<redacted>`. Types that
/// carry a token or secret print this in its place.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    // Keeps the compiler from turning the loop into an early exit.
    std::hint::black_box(diff) == 0
}

fn decode_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let bytes = text.as_bytes();
    if bytes.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (i, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
        out[i] = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Some(out)
}

fn nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn the_secret_matches_its_hash_and_nothing_else_does() {
        let hash = SecretHash::of_secret_hex(SECRET).unwrap();
        assert!(hash.matches(SECRET));
        assert!(hash.matches(&SECRET.to_uppercase()));
        // One bit changed in the last byte, then in the first.
        let mut last = SECRET.to_string();
        last.replace_range(63.., "e");
        assert!(!hash.matches(&last));
        let mut first = SECRET.to_string();
        first.replace_range(..1, "8");
        assert!(!hash.matches(&first));
    }

    #[test]
    fn a_malformed_secret_is_refused() {
        let hash = SecretHash::of_secret_hex(SECRET).unwrap();
        assert!(!hash.matches(""));
        assert!(!hash.matches(&SECRET[..62]));
        assert!(!hash.matches(&format!("{SECRET}00")));
        assert!(!hash.matches(&SECRET.replace('a', "g")));
        assert!(!hash.matches(&hash.to_hex()), "the hash is not the secret");
    }

    #[test]
    fn the_stored_hash_round_trips_as_hex_and_is_not_the_bare_sha256() {
        let hash = SecretHash::of_secret_hex(SECRET).unwrap();
        let hex = hash.to_hex();
        assert_eq!(hex.len(), 64);
        assert_eq!(SecretHash::from_hex(&hex), Some(hash.clone()));
        let bare: [u8; 32] = Sha256::digest(decode_hex::<32>(SECRET).unwrap()).into();
        assert_ne!(hash.0, bare);
        assert_eq!(SecretHash::from_hex("xyz"), None);
    }

    #[test]
    fn debug_output_never_shows_the_secret() {
        let auth = WriteAuth {
            secret: SECRET.into(),
        };
        assert!(!format!("{auth:?}").contains("0011"));
        let hash = SecretHash::of_secret_hex(SECRET).unwrap();
        assert_eq!(format!("{hash:?}"), "SecretHash(..)");
    }

    #[test]
    fn the_comparison_looks_at_every_byte() {
        let a = [7u8; 32];
        for i in 0..32 {
            let mut b = a;
            b[i] ^= 1;
            assert!(!constant_time_eq(&a, &b), "byte {i}");
        }
        assert!(constant_time_eq(&a, &a));
    }
}
