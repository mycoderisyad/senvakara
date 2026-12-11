//! The SSH user's own `~/.ssh/authorized_keys` (sshd(8), "AUTHORIZED_KEYS
//! FILE FORMAT"): one key per line, `[options] keytype base64 [comment]`.
//! Options are comma-separated and may hold quoted strings with spaces,
//! such as `command="echo hi",from="192.0.2.0/24"`.
//!
//! Each key is reduced to its type, comment, option names and the SHA-256
//! fingerprint of its blob, the value `ssh-keygen -l` prints; the key
//! material itself is dropped as soon as it is hashed. Other users' files
//! are mode 600 in private homes and need root (MON-SPIKE-03): the caller
//! reports them as [`super::Unavailable::NeedsRoot`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::digest::{decode_base64, fingerprint_of, openssh_fingerprint};
use super::text::field;
use super::{Detail, EventKind, SecurityEvent, Timestamp, MAX_FIELD_BYTES, MAX_USER_BYTES};

/// Key types sshd accepts in `authorized_keys` (sshd(8)), with their
/// certificate forms.
const KEY_TYPES: [&str; 9] = [
    "ssh-ed25519",
    "ssh-rsa",
    "ssh-dss",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
    "ssh-xmss@openssh.com",
];
/// Most keys kept from one file.
const MAX_KEYS: usize = 1024;
/// Longest base64 blob accepted: an RSA key of 16384 bits is about 2.8 KB.
const MAX_BLOB_CHARS: usize = 8192;
/// Most option names kept per key.
const MAX_OPTIONS: usize = 16;

/// One authorised key, without its key material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizedKey {
    pub key_type: String,
    /// `SHA256:` and unpadded base64, as `ssh-keygen -l` prints it.
    pub fingerprint: String,
    pub comment: Option<String>,
    /// Option names only (`command`, `from`, `restrict`), not values.
    pub options: Vec<String>,
    /// 1-based line in the file.
    pub line: usize,
}

/// The keys of one `authorized_keys` file.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeySnapshot {
    pub keys: Vec<AuthorizedKey>,
    /// Lines that are neither a key, a comment nor blank.
    pub unparsed: usize,
}

impl KeySnapshot {
    pub fn parse(text: &str) -> KeySnapshot {
        let mut snapshot = KeySnapshot::default();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            match parse_line(line) {
                Some(mut key) if snapshot.keys.len() < MAX_KEYS => {
                    key.line = index + 1;
                    snapshot.keys.push(key);
                }
                _ => snapshot.unparsed += 1,
            }
        }
        snapshot
    }

    /// A digest of the key fingerprints, in order of fingerprint.
    pub fn fingerprint(&self) -> String {
        fingerprint_of(&self.canonical())
    }

    pub(super) fn canonical(&self) -> String {
        let mut prints: Vec<&str> = self.keys.iter().map(|k| k.fingerprint.as_str()).collect();
        prints.sort_unstable();
        prints.dedup();
        prints.join("\n")
    }

    /// Events from `self` (older) to `newer` for the file of `owner`: keys
    /// added and removed, compared by fingerprint.
    pub fn diff(&self, newer: &KeySnapshot, owner: &str, time: Timestamp) -> Vec<SecurityEvent> {
        let old: BTreeMap<&str, &AuthorizedKey> = self
            .keys
            .iter()
            .map(|k| (k.fingerprint.as_str(), k))
            .collect();
        let new: BTreeMap<&str, &AuthorizedKey> = newer
            .keys
            .iter()
            .map(|k| (k.fingerprint.as_str(), k))
            .collect();
        let added = new
            .iter()
            .filter(|(fp, _)| !old.contains_key(*fp))
            .map(|(_, k)| key_event(k, EventKind::KeyAdded, owner, time));
        let removed = old
            .iter()
            .filter(|(fp, _)| !new.contains_key(*fp))
            .map(|(_, k)| key_event(k, EventKind::KeyRemoved, owner, time));
        added.chain(removed).collect()
    }
}

/// [`super::SIGNAL_ACCOUNTS_AND_KEYS`]: one digest over the accounts and,
/// when they could be read, the keys. `keys` is `None` when the file was
/// not readable; that state is part of the digest, so a file that becomes
/// unreadable is a change too.
pub fn accounts_and_keys_fingerprint(
    accounts: &super::AccountSnapshot,
    keys: Option<&KeySnapshot>,
) -> String {
    let keys = keys.map_or_else(|| "keys unavailable".to_string(), KeySnapshot::canonical);
    fingerprint_of(&format!("{}\nkeys\n{keys}", accounts.canonical()))
}

fn key_event(key: &AuthorizedKey, kind: EventKind, owner: &str, time: Timestamp) -> SecurityEvent {
    let mut event = SecurityEvent::new(time, kind);
    event.user = Some(field(owner, MAX_USER_BYTES, &mut event.truncated));
    event.detail = Detail::Key {
        key_type: key.key_type.clone(),
        fingerprint: key.fingerprint.clone(),
        comment: key.comment.clone(),
    };
    event
}

fn parse_line(line: &str) -> Option<AuthorizedKey> {
    let (options, rest) = if starts_with_key_type(line) {
        (Vec::new(), line)
    } else {
        let (options, rest) = split_options(line)?;
        (options, rest.trim_start())
    };
    let mut words = rest.splitn(3, [' ', '\t']);
    let key_type = words.next()?;
    if !is_key_type(key_type) {
        return None;
    }
    let blob_text = words.next()?;
    if blob_text.len() > MAX_BLOB_CHARS {
        return None;
    }
    let blob = decode_base64(blob_text)?;
    // The blob starts with its own type as an SSH string; a mismatch is a
    // damaged or forged line.
    let length = u32::from_be_bytes(blob.get(..4)?.try_into().ok()?) as usize;
    if blob.get(4..4 + length)? != key_type.as_bytes() {
        return None;
    }
    // A plain key is a list of SSH strings (type, then key fields); a cut
    // blob leaves a part of one. Certificates carry fixed-width fields too
    // and are only checked by their type.
    if !key_type.contains("-cert-") && !whole_strings(&blob) {
        return None;
    }
    let fingerprint = openssh_fingerprint(&blob);
    let mut truncated = false;
    let comment = words
        .next()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(|c| field(c, MAX_FIELD_BYTES, &mut truncated));
    Some(AuthorizedKey {
        key_type: key_type.to_string(),
        fingerprint,
        comment,
        options,
        line: 0,
    })
}

/// Whether `blob` is two or more SSH strings (a `u32` big-endian length
/// and that many bytes) with nothing left over.
fn whole_strings(blob: &[u8]) -> bool {
    let mut rest = blob;
    let mut count = 0;
    while !rest.is_empty() {
        let Some(Ok(length)) = rest.get(..4).map(<[u8; 4]>::try_from) else {
            return false;
        };
        let length = u32::from_be_bytes(length) as usize;
        let Some(after) = rest.get(4..).and_then(|r| r.get(length..)) else {
            return false;
        };
        rest = after;
        count += 1;
    }
    count >= 2
}

fn is_key_type(word: &str) -> bool {
    KEY_TYPES.contains(&word)
        || word
            .strip_suffix("-cert-v01@openssh.com")
            .is_some_and(|base| KEY_TYPES.iter().any(|t| t.split('@').next() == Some(base)))
}

fn starts_with_key_type(line: &str) -> bool {
    line.split([' ', '\t']).next().is_some_and(is_key_type)
}

/// Splits the option list off the front: up to the first space or tab
/// outside double quotes (a `\"` inside quotes is a quote). Returns the
/// option names and the rest.
fn split_options(line: &str) -> Option<(Vec<String>, &str)> {
    let mut quoted = false;
    let mut escaped = false;
    let mut end = None;
    for (at, c) in line.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ' ' | '\t' if !quoted => {
                end = Some(at);
                break;
            }
            _ => {}
        }
    }
    let end = end?;
    let (list, rest) = line.split_at(end);
    let mut names = Vec::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut current = String::new();
    let mut in_name = true;
    for c in list.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ',' if !quoted => {
                names.push(std::mem::take(&mut current));
                in_name = true;
            }
            '=' if !quoted => in_name = false,
            _ if in_name => current.push(c),
            _ => {}
        }
    }
    names.push(current);
    let valid = names.iter().all(|n| {
        !n.is_empty() && n.len() <= 32 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    if !valid {
        return None;
    }
    names.truncate(MAX_OPTIONS);
    Some((names, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BEFORE: &str = include_str!("../../tests/fixtures/security/authorized_keys-before.txt");
    const AFTER: &str = include_str!("../../tests/fixtures/security/authorized_keys-after.txt");

    #[test]
    fn fingerprints_match_ssh_keygen() {
        let snapshot = KeySnapshot::parse(AFTER);
        assert_eq!(snapshot.unparsed, 0);
        // Type, fingerprint, comment, option names, line.
        type Row<'a> = (&'a str, &'a str, Option<&'a str>, Vec<&'a str>, usize);
        let got: Vec<Row> = snapshot
            .keys
            .iter()
            .map(|k| {
                let options = k.options.iter().map(String::as_str).collect();
                (
                    k.key_type.as_str(),
                    k.fingerprint.as_str(),
                    k.comment.as_deref(),
                    options,
                    k.line,
                )
            })
            .collect();
        // Fingerprints as printed by `ssh-keygen -lf` for these keys.
        assert_eq!(
            got,
            [
                (
                    "ssh-ed25519",
                    "SHA256:foUxOpXukm9EMwTf3IUB7FbmjtAdvBEfs5saw2xajxY",
                    Some("alice@laptop"),
                    vec![],
                    2
                ),
                (
                    "ecdsa-sha2-nistp256",
                    "SHA256:TmQWESbx1WV33sHqMrIbUx+iwjjisoQAZTEUgQZEaY4",
                    Some("deploy key"),
                    vec!["from", "no-port-forwarding"],
                    3
                ),
                (
                    "ssh-ed25519",
                    "SHA256:qsVGmDUliS+rUvgalrAxwid12f02gwxrHYzzs07AU6w",
                    Some("new key"),
                    vec!["restrict", "command"],
                    4
                ),
            ]
        );
    }

    #[test]
    fn no_key_material_is_kept() {
        let snapshot = KeySnapshot::parse(AFTER);
        let json = serde_json::to_string(&snapshot).unwrap_or_default();
        assert!(!json.contains("AAAAC3NzaC1lZDI1NTE5"));
        assert!(!json.contains("AAAAE2VjZHNh"));
    }

    #[test]
    fn a_new_key_is_an_event_and_a_removed_one_too() {
        let time = Timestamp::from_unix_nanos(0);
        let before = KeySnapshot::parse(BEFORE);
        let after = KeySnapshot::parse(AFTER);
        let added = before.diff(&after, "alice", time);
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].kind, EventKind::KeyAdded);
        assert_eq!(added[0].user.as_deref(), Some("alice"));
        assert!(matches!(
            &added[0].detail,
            Detail::Key { fingerprint, .. }
                if fingerprint == "SHA256:qsVGmDUliS+rUvgalrAxwid12f02gwxrHYzzs07AU6w"
        ));
        let removed = after.diff(&before, "alice", time);
        assert_eq!(removed[0].kind, EventKind::KeyRemoved);
        // A changed comment is the same key.
        let renamed = BEFORE.replace("alice@laptop", "alice@desk");
        assert!(before
            .diff(&KeySnapshot::parse(&renamed), "alice", time)
            .is_empty());
    }

    #[test]
    fn broken_and_forged_key_lines_are_counted() {
        let blob = "AAAAC3NzaC1lZDI1NTE5AAAAIF9swk35FG3tap7m0a2PC+/kA/dLpLv7V7oLzfqCXpeC";
        let text = [
            // The blob says ssh-ed25519, the line says ssh-rsa.
            format!("ssh-rsa {blob} forged"),
            "ssh-ed25519 not-base64!".to_string(),
            "ssh-ed25519".to_string(),
            "from=\"192.0.2.1 ssh-ed25519 AAAA".to_string(),
            "bad option ssh-ed25519 AAAA".to_string(),
            format!("ssh-ed25519 {}", &blob[..20]),
        ]
        .join("\n");
        let snapshot = KeySnapshot::parse(&text);
        assert!(snapshot.keys.is_empty());
        assert_eq!(snapshot.unparsed, 6);
    }

    #[test]
    fn an_unreadable_key_file_is_part_of_the_fingerprint() {
        let accounts = super::super::AccountSnapshot::default();
        let empty = KeySnapshot::default();
        assert_ne!(
            accounts_and_keys_fingerprint(&accounts, None),
            accounts_and_keys_fingerprint(&accounts, Some(&empty))
        );
    }
}
