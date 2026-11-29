//! Deploy-key input: the public key and title checked before they are sent,
//! and key material compared without comments.

use crate::Error;

/// The only key type accepted.
const KEY_TYPE: &str = "ssh-ed25519";
/// Base64 of an ed25519 public key blob (4 + 11 + 4 + 32 bytes).
const ED25519_BASE64_LEN: usize = 68;
/// Base64 of the blob's leading length and `ssh-ed25519` name, which every
/// ed25519 key starts with.
const ED25519_BASE64_PREFIX: &str = "AAAAC3NzaC1lZDI1NTE5";
/// Longest deploy-key title accepted, in characters.
const TITLE_MAX: usize = 100;

/// A checked ed25519 public key: type and base64 body, comment dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PublicKey {
    body: String,
}

impl PublicKey {
    /// Parses one line `ssh-ed25519 <base64> [comment]`.
    pub(crate) fn parse(text: &str) -> Result<PublicKey, Error> {
        let text = text.trim();
        if text.contains(['\r', '\n']) || text.chars().any(char::is_control) {
            return Err(Error::Invalid(
                "The public key must be a single line.".into(),
            ));
        }
        let mut parts = text.split_whitespace();
        if parts.next() != Some(KEY_TYPE) {
            return Err(Error::Invalid(
                "Only ssh-ed25519 public keys can be added as deploy keys.".into(),
            ));
        }
        let body = parts.next().unwrap_or_default();
        let valid = body.len() == ED25519_BASE64_LEN
            && body.starts_with(ED25519_BASE64_PREFIX)
            && body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'));
        if !valid {
            return Err(Error::Invalid(
                "The public key is not a valid ssh-ed25519 key.".into(),
            ));
        }
        Ok(PublicKey {
            body: body.to_owned(),
        })
    }

    /// The key as sent to GitHub. The comment is left out: it often holds
    /// a local user and machine name, and GitHub does not need it.
    pub(crate) fn line(&self) -> String {
        format!("{KEY_TYPE} {}", self.body)
    }

    /// Whether `listed` (a key as GitHub lists it) has the same type and
    /// key material, whatever its comment.
    pub(crate) fn matches(&self, listed: &str) -> bool {
        let mut parts = listed.split_whitespace();
        parts.next() == Some(KEY_TYPE) && parts.next() == Some(self.body.as_str())
    }
}

/// Checks a deploy-key title: one line of 1 to 100 characters.
pub(crate) fn check_title(title: &str) -> Result<(), Error> {
    let count = title.trim().chars().count();
    if count == 0 || count > TITLE_MAX || title.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "The deploy key title must be one line of 1 to 100 characters.".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";

    #[test]
    fn an_ed25519_key_parses_and_drops_its_comment() {
        let key = PublicKey::parse(&format!("  {KEY} me@laptop  ")).unwrap();
        assert_eq!(key.line(), KEY);
    }

    #[test]
    fn keys_match_on_material_whatever_the_comment() {
        let key = PublicKey::parse(&format!("{KEY} me@laptop")).unwrap();
        assert!(key.matches(KEY));
        assert!(key.matches(&format!("{KEY} other comment")));
        assert!(!key.matches(&KEY.replace("ssh-ed25519", "ssh-rsa")));
        assert!(!key.matches(&KEY.replace("GKJl", "GKJm")));
    }

    #[test]
    fn other_key_types_and_multi_line_keys_are_invalid() {
        for text in [
            "",
            "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQ== me",
            "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTY=",
            format!("{KEY}\n{KEY}").as_str(),
            format!("{KEY}\rinjected").as_str(),
            "ssh-ed25519",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5",
            KEY.replace("GKJl", "GKJ%").as_str(),
        ] {
            assert!(
                matches!(PublicKey::parse(text), Err(Error::Invalid(_))),
                "{text:?} was accepted"
            );
        }
    }

    #[test]
    fn a_title_must_be_one_short_line() {
        assert_eq!(check_title("senvakara deploy"), Ok(()));
        assert!(check_title("").is_err());
        assert!(check_title("   ").is_err());
        assert!(check_title("a\nb").is_err());
        assert!(check_title(&"t".repeat(101)).is_err());
        assert!(check_title(&"t".repeat(100)).is_ok());
    }
}
