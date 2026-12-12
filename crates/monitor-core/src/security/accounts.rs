//! Accounts from `/etc/passwd` and members of the administrative groups
//! from `/etc/group`, both mode 644 and readable by anyone (MON-SPIKE-03).
//! `/etc/shadow` is not readable without root and is never asked for.
//!
//! `passwd(5)`: `name:password:uid:gid:gecos:home:shell`.
//! `group(5)`: `name:password:gid:member,member`. A user is a member of a
//! group when listed there or when the group is their primary group.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::digest::fingerprint_of;
use super::text::field;
use super::{Detail, EventKind, SecurityEvent, Timestamp, MAX_FIELD_BYTES, MAX_USER_BYTES};

/// Groups whose members can become root or read every log: `sudo`
/// (Debian, Ubuntu), `wheel` (Fedora, RHEL), `docker` (root-equivalent,
/// Docker's documentation), `adm` (log files).
pub const WATCHED_GROUPS: [&str; 4] = ["sudo", "wheel", "docker", "adm"];

/// Most accounts kept from one file.
const MAX_ACCOUNTS: usize = 65_536;

/// One line of `/etc/passwd`, without the password and GECOS fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub uid: u32,
    pub gid: u32,
    pub home: String,
    pub shell: String,
}

/// Accounts and the members of [`WATCHED_GROUPS`] at one time.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AccountSnapshot {
    pub accounts: BTreeMap<String, Account>,
    /// Members per watched group that exists on the host.
    pub groups: BTreeMap<String, BTreeSet<String>>,
    /// Lines that did not read (wrong field count, bad number, NIS `+`
    /// entries, a name seen twice), in both files together.
    pub unparsed: usize,
}

impl AccountSnapshot {
    /// Parses `/etc/passwd` and `/etc/group`.
    pub fn parse(passwd: &str, group: &str) -> AccountSnapshot {
        let mut snapshot = AccountSnapshot::default();
        for line in passwd.lines() {
            if skip(line) {
                continue;
            }
            match passwd_line(line) {
                Some((name, account))
                    if snapshot.accounts.len() < MAX_ACCOUNTS
                        && !snapshot.accounts.contains_key(&name) =>
                {
                    snapshot.accounts.insert(name, account);
                }
                _ => snapshot.unparsed += 1,
            }
        }
        for line in group.lines() {
            if skip(line) {
                continue;
            }
            let Some((name, gid, members)) = group_line(line) else {
                snapshot.unparsed += 1;
                continue;
            };
            if !WATCHED_GROUPS.contains(&name) || snapshot.groups.contains_key(name) {
                continue;
            }
            let mut set: BTreeSet<String> = members.into_iter().collect();
            for (user, account) in &snapshot.accounts {
                if account.gid == gid {
                    set.insert(user.clone());
                }
            }
            snapshot.groups.insert(name.to_string(), set);
        }
        snapshot
    }

    /// Accounts other than `root` with uid 0: each is a second root.
    pub fn uid0_accounts(&self) -> Vec<&str> {
        self.accounts
            .iter()
            .filter(|(name, account)| account.uid == 0 && name.as_str() != "root")
            .map(|(name, _)| name.as_str())
            .collect()
    }

    /// A digest of every account (name, uid, gid, home, shell) and the
    /// watched group members.
    pub fn fingerprint(&self) -> String {
        fingerprint_of(&self.canonical())
    }

    pub(super) fn canonical(&self) -> String {
        let mut text = String::new();
        for (name, a) in &self.accounts {
            text.push_str(&format!(
                "u {name} {} {} {} {}\n",
                a.uid, a.gid, a.home, a.shell
            ));
        }
        for (group, members) in &self.groups {
            let members: Vec<&str> = members.iter().map(String::as_str).collect();
            text.push_str(&format!("g {group} {}\n", members.join(",")));
        }
        text
    }

    /// Events from `self` (older) to `newer`: accounts added and removed,
    /// a uid 0 account other than root appearing, a changed login shell,
    /// members added to or removed from a watched group.
    pub fn diff(&self, newer: &AccountSnapshot, time: Timestamp) -> Vec<SecurityEvent> {
        let mut events = Vec::new();
        for (name, account) in &newer.accounts {
            match self.accounts.get(name) {
                None => {
                    events.push(account_event(time, EventKind::AccountAdded, name, account));
                    if account.uid == 0 && name != "root" {
                        events.push(account_event(time, EventKind::Uid0Account, name, account));
                    }
                }
                Some(old) => {
                    if account.uid == 0 && old.uid != 0 && name != "root" {
                        events.push(account_event(time, EventKind::Uid0Account, name, account));
                    }
                    if old.shell != account.shell {
                        let mut event = user_event(time, EventKind::ShellChanged, name);
                        let cut = &mut event.truncated;
                        event.detail = Detail::ShellChange {
                            from: field(&old.shell, MAX_FIELD_BYTES, cut),
                            to: field(&account.shell, MAX_FIELD_BYTES, cut),
                        };
                        events.push(event);
                    }
                }
            }
        }
        for (name, account) in &self.accounts {
            if !newer.accounts.contains_key(name) {
                events.push(account_event(
                    time,
                    EventKind::AccountRemoved,
                    name,
                    account,
                ));
            }
        }
        let empty = BTreeSet::new();
        for group in WATCHED_GROUPS {
            let old = self.groups.get(group).unwrap_or(&empty);
            let new = newer.groups.get(group).unwrap_or(&empty);
            for (members, other, kind) in [
                (new, old, EventKind::GroupMemberAdded),
                (old, new, EventKind::GroupMemberRemoved),
            ] {
                for user in members.difference(other) {
                    let mut event = user_event(time, kind, user);
                    event.detail = Detail::Group {
                        group: group.to_string(),
                    };
                    events.push(event);
                }
            }
        }
        events
    }
}

fn skip(line: &str) -> bool {
    let line = line.trim();
    line.is_empty() || line.starts_with('#')
}

fn passwd_line(line: &str) -> Option<(String, Account)> {
    let parts: Vec<&str> = line.split(':').collect();
    let [name, _password, uid, gid, _gecos, home, shell] = parts.as_slice() else {
        return None;
    };
    if !valid_name(name) {
        return None;
    }
    Some((
        name.to_string(),
        Account {
            uid: uid.parse().ok()?,
            gid: gid.parse().ok()?,
            home: plain(home)?,
            shell: plain(shell)?,
        },
    ))
}

fn group_line(line: &str) -> Option<(&str, u32, Vec<String>)> {
    let parts: Vec<&str> = line.split(':').collect();
    let [name, _password, gid, members] = parts.as_slice() else {
        return None;
    };
    if !valid_name(name) {
        return None;
    }
    let gid = gid.parse().ok()?;
    let members = members
        .split(',')
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(|m| valid_name(m).then(|| m.to_string()))
        .collect::<Option<Vec<String>>>()?;
    Some((name, gid, members))
}

/// A user or group name: no whitespace, control character or `:`, not
/// starting with `+` or `-` (NIS compat entries), at most
/// [`MAX_USER_BYTES`].
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_USER_BYTES
        && !name.starts_with(['+', '-'])
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A home or shell path kept only when it holds no control character and
/// fits [`MAX_FIELD_BYTES`].
fn plain(value: &str) -> Option<String> {
    (value.len() <= MAX_FIELD_BYTES && !value.chars().any(char::is_control))
        .then(|| value.to_string())
}

fn user_event(time: Timestamp, kind: EventKind, name: &str) -> SecurityEvent {
    let mut event = SecurityEvent::new(time, kind);
    event.user = Some(field(name, MAX_USER_BYTES, &mut event.truncated));
    event
}

fn account_event(time: Timestamp, kind: EventKind, name: &str, account: &Account) -> SecurityEvent {
    let mut event = user_event(time, kind, name);
    event.detail = Detail::Account {
        uid: account.uid,
        shell: account.shell.clone(),
    };
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD_BEFORE: &str = include_str!("../../tests/fixtures/security/passwd-before.txt");
    const GROUP_BEFORE: &str = include_str!("../../tests/fixtures/security/group-before.txt");
    const PASSWD_AFTER: &str = include_str!("../../tests/fixtures/security/passwd-after.txt");
    const GROUP_AFTER: &str = include_str!("../../tests/fixtures/security/group-after.txt");
    const MALFORMED: &str = include_str!("../../tests/fixtures/security/passwd-malformed.txt");

    fn summary(events: &[SecurityEvent]) -> Vec<(EventKind, String, String)> {
        events
            .iter()
            .map(|e| {
                let extra = match &e.detail {
                    Detail::Group { group } => group.clone(),
                    Detail::ShellChange { to, .. } => to.clone(),
                    Detail::Account { uid, .. } => uid.to_string(),
                    _ => String::new(),
                };
                (e.kind, e.user.clone().unwrap_or_default(), extra)
            })
            .collect()
    }

    #[test]
    fn primary_groups_count_as_membership() {
        let snapshot = AccountSnapshot::parse(PASSWD_BEFORE, GROUP_BEFORE);
        assert_eq!(snapshot.accounts.len(), 5);
        assert_eq!(snapshot.unparsed, 0);
        let members = |g: &str| -> Vec<String> { snapshot.groups[g].iter().cloned().collect() };
        assert_eq!(members("adm"), ["alice", "syslog"]);
        assert_eq!(members("sudo"), ["alice"]);
        assert!(members("docker").is_empty());
        assert!(!snapshot.groups.contains_key("wheel"));
        assert!(snapshot.uid0_accounts().is_empty());
    }

    #[test]
    fn account_shell_uid0_and_group_changes_are_events() {
        let before = AccountSnapshot::parse(PASSWD_BEFORE, GROUP_BEFORE);
        let after = AccountSnapshot::parse(PASSWD_AFTER, GROUP_AFTER);
        let events = before.diff(&after, Timestamp::from_unix_nanos(0));
        let s = |k, u: &str, x: &str| (k, u.to_string(), x.to_string());
        use EventKind::*;
        assert_eq!(
            summary(&events),
            [
                s(ShellChanged, "bob", "/usr/sbin/nologin"),
                s(AccountAdded, "deploy", "1002"),
                s(AccountAdded, "toor", "0"),
                s(Uid0Account, "toor", "0"),
                s(GroupMemberAdded, "bob", "sudo"),
                s(GroupMemberAdded, "deploy", "docker"),
            ]
        );
        assert_eq!(after.uid0_accounts(), ["toor"]);
        assert_ne!(before.fingerprint(), after.fingerprint());
        let back = after.diff(&before, Timestamp::from_unix_nanos(0));
        assert!(back.iter().any(|e| e.kind == AccountRemoved));
        assert!(back.iter().any(|e| e.kind == GroupMemberRemoved));
    }

    #[test]
    fn malformed_passwd_lines_are_counted_not_guessed() {
        let snapshot = AccountSnapshot::parse(MALFORMED, "sudo:x:27:alice,bad name\n");
        let names: Vec<&str> = snapshot.accounts.keys().map(String::as_str).collect();
        assert_eq!(names, ["esc", "eve", "root"]);
        assert_eq!(snapshot.accounts["root"].home, "/root");
        // 8 passwd lines plus the group line with a bad member.
        assert_eq!(snapshot.unparsed, 9);
        assert!(!snapshot.groups.contains_key("sudo"));
    }

    #[test]
    fn the_fingerprint_ignores_line_order() {
        let reversed: String = PASSWD_BEFORE
            .lines()
            .rev()
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(
            AccountSnapshot::parse(PASSWD_BEFORE, GROUP_BEFORE).fingerprint(),
            AccountSnapshot::parse(&reversed, GROUP_BEFORE).fingerprint()
        );
    }
}
