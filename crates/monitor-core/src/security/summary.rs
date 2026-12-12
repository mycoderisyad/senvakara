//! Counters and lists of the Security tab, fed one event at a time and
//! mergeable, so the agent keeps one per source and the desktop joins them.
//!
//! A failed login is counted once per attempt the log shows. One attempt
//! often leaves several lines (`Invalid user`, then `Failed password for
//! invalid user`, then `Connection closed by invalid user`), so the lines
//! of one connection (address and port) count as many failures as it had
//! `Failed` lines, and at least one: a rejected key leaves only the
//! closing line (MON-SPIKE-03).

use std::collections::{BTreeMap, HashMap, VecDeque};

use super::{Detail, EventKind, LineOutcome, LogLine, SecurityEvent, Timestamp};

/// The sliding window of [`super::SIGNAL_FAILED_LOGINS_5M`], in seconds.
const WINDOW_SECS: i64 = 300;
/// Most distinct addresses or user names counted; later new ones go to
/// "others", so a scan from many addresses costs bounded memory.
pub const MAX_TOP_KEYS: usize = 512;
/// Connections remembered to join the lines of one attempt.
const MAX_CONNECTIONS: usize = 8192;
/// Length of the lists of accepted logins and sudo uses.
const MAX_LISTED: usize = 100;
/// Length of the list of recent events of every kind.
const MAX_RECENT: usize = 500;
/// Most bans held; a jail banning more is past what the tab can show.
const MAX_BANS: usize = 10_000;

/// A current fail2ban ban.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ban {
    pub jail: String,
    pub address: String,
    pub since: Timestamp,
}

/// Everything the Security tab counts from log lines.
#[derive(Debug, Clone, Default)]
pub struct SecuritySummary {
    window: FailureWindow,
    connections: HashMap<(String, u16), Attempts>,
    addresses: TopTable,
    users: TopTable,
    accepted: Recent,
    sudo: Recent,
    recent: Recent,
    bans: BTreeMap<(String, String), Timestamp>,
    by_kind: BTreeMap<EventKind, u64>,
    skipped: u64,
    unmatched: u64,
}

/// Failures counted for one connection.
#[derive(Debug, Clone, Copy, Default)]
struct Attempts {
    counted: u32,
    failed_lines: u32,
    last_secs: i64,
}

impl SecuritySummary {
    pub fn new() -> SecuritySummary {
        SecuritySummary::default()
    }

    /// Reads one line and counts what it gave.
    pub fn observe_line(&mut self, line: &LogLine) -> LineOutcome {
        let outcome = super::event_from_line(line);
        match &outcome {
            LineOutcome::Event(event) => self.observe(event),
            LineOutcome::Skipped => self.skipped += 1,
            LineOutcome::Unmatched => self.unmatched += 1,
        }
        outcome
    }

    /// Counts one event, from a line or a snapshot comparison.
    pub fn observe(&mut self, event: &SecurityEvent) {
        *self.by_kind.entry(event.kind).or_default() += 1;
        if event.kind.is_ssh_failure() {
            let failures = self.failures_of(event);
            if failures > 0 {
                self.window.add(event.time.unix_secs_floor(), failures);
                if let Some(address) = &event.address {
                    self.addresses.add(address, failures);
                }
                if let Some(user) = &event.user {
                    self.users.add(user, failures);
                }
            }
        }
        match event.kind {
            EventKind::LoginAccepted => self.accepted.push(event.clone(), MAX_LISTED),
            kind if kind.is_sudo() => self.sudo.push(event.clone(), MAX_LISTED),
            EventKind::Banned | EventKind::Unbanned => self.ban(event),
            _ => {}
        }
        self.recent.push(event.clone(), MAX_RECENT);
    }

    /// How many failures this event adds, joining it with the other lines
    /// of its connection.
    fn failures_of(&mut self, event: &SecurityEvent) -> u64 {
        let is_attempt = event.kind == EventKind::LoginFailed
            && event.method.as_deref().is_some_and(|m| m != "none");
        let secs = event.time.unix_secs_floor();
        let (Some(address), Some(port)) = (&event.address, event.port) else {
            // Without a connection, only a `Failed` line is sure to be an
            // attempt of its own.
            return u64::from(is_attempt);
        };
        if self.connections.len() >= MAX_CONNECTIONS {
            let oldest_kept = secs - 2 * WINDOW_SECS;
            self.connections.retain(|_, a| a.last_secs >= oldest_kept);
            if self.connections.len() >= MAX_CONNECTIONS {
                self.connections.clear();
            }
        }
        let entry = self.connections.entry((address.clone(), port)).or_default();
        entry.last_secs = entry.last_secs.max(secs);
        if is_attempt {
            entry.failed_lines += 1;
            if entry.failed_lines > entry.counted {
                entry.counted += 1;
                return 1;
            }
            0
        } else if entry.counted == 0 {
            entry.counted = 1;
            1
        } else {
            0
        }
    }

    fn ban(&mut self, event: &SecurityEvent) {
        let (Detail::Ban { jail }, Some(address)) = (&event.detail, &event.address) else {
            return;
        };
        let key = (jail.clone(), address.clone());
        if event.kind == EventKind::Unbanned {
            self.bans.remove(&key);
        } else if self.bans.len() < MAX_BANS || self.bans.contains_key(&key) {
            self.bans.entry(key).or_insert(event.time);
        }
    }

    /// Failed SSH logins in the five minutes up to `now`
    /// ([`super::SIGNAL_FAILED_LOGINS_5M`]).
    pub fn failed_logins_5m(&self, now: Timestamp) -> u64 {
        self.window.count(now.unix_secs_floor())
    }

    /// The `n` addresses with the most failures, most first, and the count
    /// of failures from addresses past [`MAX_TOP_KEYS`].
    pub fn top_failure_addresses(&self, n: usize) -> (Vec<(String, u64)>, u64) {
        (self.addresses.top(n), self.addresses.others)
    }

    /// The `n` user names with the most failures, most first, and the
    /// count of failures for names past [`MAX_TOP_KEYS`].
    pub fn top_failure_users(&self, n: usize) -> (Vec<(String, u64)>, u64) {
        (self.users.top(n), self.users.others)
    }

    /// The latest accepted logins, oldest first.
    pub fn accepted_logins(&self) -> impl Iterator<Item = &SecurityEvent> {
        self.accepted.0.iter()
    }

    /// The latest sudo uses, run or refused, oldest first.
    pub fn sudo_uses(&self) -> impl Iterator<Item = &SecurityEvent> {
        self.sudo.0.iter()
    }

    /// The latest events of every kind, oldest first.
    pub fn recent(&self) -> impl Iterator<Item = &SecurityEvent> {
        self.recent.0.iter()
    }

    /// Bans that have no unban yet, by jail and address.
    pub fn current_bans(&self) -> Vec<Ban> {
        self.bans
            .iter()
            .map(|((jail, address), since)| Ban {
                jail: jail.clone(),
                address: address.clone(),
                since: *since,
            })
            .collect()
    }

    /// Events seen of `kind`.
    pub fn count(&self, kind: EventKind) -> u64 {
        self.by_kind.get(&kind).copied().unwrap_or(0)
    }

    /// Lines that were not security messages.
    pub fn skipped(&self) -> u64 {
        self.skipped
    }

    /// Lines that looked like security messages but did not parse.
    pub fn unmatched(&self) -> u64 {
        self.unmatched
    }

    /// Adds the counts and lists of `other`, a summary of another source
    /// or of an earlier period. Bans are joined: an unban seen only by
    /// `other` has already removed its ban there. A connection whose lines
    /// fall in both summaries may count one failure more than one summary
    /// fed every line, because each side counted its own lines.
    pub fn merge(&mut self, other: &SecuritySummary) {
        self.window.merge(&other.window);
        for (key, theirs) in &other.connections {
            let mine = self.connections.entry(key.clone()).or_default();
            mine.counted = mine.counted.max(theirs.counted);
            mine.failed_lines = mine.failed_lines.max(theirs.failed_lines);
            mine.last_secs = mine.last_secs.max(theirs.last_secs);
        }
        self.addresses.merge(&other.addresses);
        self.users.merge(&other.users);
        self.accepted.merge(&other.accepted, MAX_LISTED);
        self.sudo.merge(&other.sudo, MAX_LISTED);
        self.recent.merge(&other.recent, MAX_RECENT);
        for (key, since) in &other.bans {
            if self.bans.len() < MAX_BANS || self.bans.contains_key(key) {
                let mine = self.bans.entry(key.clone()).or_insert(*since);
                *mine = (*mine).min(*since);
            }
        }
        for (kind, count) in &other.by_kind {
            *self.by_kind.entry(*kind).or_default() += count;
        }
        self.skipped += other.skipped;
        self.unmatched += other.unmatched;
    }
}

/// Counts per second over the last [`WINDOW_SECS`] seen.
#[derive(Debug, Clone, Default)]
struct FailureWindow {
    /// `(second, count)`, oldest first, one entry per second.
    buckets: VecDeque<(i64, u64)>,
}

impl FailureWindow {
    fn add(&mut self, secs: i64, count: u64) {
        let newest = self.buckets.back().map_or(secs, |(s, _)| (*s).max(secs));
        if secs <= newest - WINDOW_SECS {
            return;
        }
        match self.buckets.binary_search_by_key(&secs, |(s, _)| *s) {
            Ok(at) => {
                if let Some(bucket) = self.buckets.get_mut(at) {
                    bucket.1 += count;
                }
            }
            Err(at) => self.buckets.insert(at, (secs, count)),
        }
        while self
            .buckets
            .front()
            .is_some_and(|(s, _)| *s <= newest - WINDOW_SECS)
        {
            self.buckets.pop_front();
        }
    }

    /// Failures in `(now - 300 s, now]`.
    fn count(&self, now: i64) -> u64 {
        self.buckets
            .iter()
            .filter(|(s, _)| *s > now - WINDOW_SECS && *s <= now)
            .map(|(_, c)| c)
            .sum()
    }

    fn merge(&mut self, other: &FailureWindow) {
        for (secs, count) in &other.buckets {
            self.add(*secs, *count);
        }
    }
}

/// Counts per key, at most [`MAX_TOP_KEYS`] keys.
#[derive(Debug, Clone, Default)]
struct TopTable {
    counts: HashMap<String, u64>,
    others: u64,
}

impl TopTable {
    fn add(&mut self, key: &str, count: u64) {
        if let Some(n) = self.counts.get_mut(key) {
            *n += count;
        } else if self.counts.len() < MAX_TOP_KEYS {
            self.counts.insert(key.to_string(), count);
        } else {
            self.others += count;
        }
    }

    fn top(&self, n: usize) -> Vec<(String, u64)> {
        let mut all: Vec<(String, u64)> =
            self.counts.iter().map(|(k, c)| (k.clone(), *c)).collect();
        all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        all.truncate(n);
        all
    }

    fn merge(&mut self, other: &TopTable) {
        for (key, count) in &other.counts {
            self.add(key, *count);
        }
        self.others += other.others;
    }
}

/// The newest events, kept in time order.
#[derive(Debug, Clone, Default)]
struct Recent(VecDeque<SecurityEvent>);

impl Recent {
    fn push(&mut self, event: SecurityEvent, max: usize) {
        let at = self.0.partition_point(|e| e.time <= event.time);
        self.0.insert(at, event);
        while self.0.len() > max {
            self.0.pop_front();
        }
    }

    fn merge(&mut self, other: &Recent, max: usize) {
        for event in &other.0 {
            if !self.0.contains(event) {
                self.push(event.clone(), max);
            }
        }
    }
}
