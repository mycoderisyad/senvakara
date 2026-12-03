//! The in-memory sudo password cache of Workflows (ADR-037). A password is
//! kept per host only after sudo on that host accepted it, for 15 minutes
//! of idle time, checked lazily when the cache is read (no timer). It is
//! dropped when sudo rejects it, when the host disconnects or is deleted,
//! on Forget and when the app closes. It is never written anywhere, never
//! logged, and never shown by `Debug`.

use crate::state::CmdResult;
use crate::App;
use senvakara_adapters_ssh::Secret;
use senvakara_core::{CoreError, ErrorCode};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Idle time after which a cached password is dropped.
pub(crate) const SUDO_IDLE: Duration = Duration::from_secs(15 * 60);

/// Where the cache reads the time; tests turn it forward.
pub(crate) type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

struct Entry {
    /// Wiped from memory when dropped.
    secret: Secret,
    used: Instant,
}

/// Passwords by host id.
pub(crate) struct SudoCache {
    entries: Mutex<HashMap<String, Entry>>,
    clock: Mutex<Clock>,
}

impl Default for SudoCache {
    fn default() -> Self {
        Self::with_clock(Arc::new(Instant::now))
    }
}

/// Only how many hosts have a password: never a password or a host id.
impl fmt::Debug for SudoCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.entries.lock().map_or(0, |e| e.len());
        write!(f, "SudoCache {{ hosts: {n} }}")
    }
}

impl SudoCache {
    pub(crate) fn with_clock(clock: Clock) -> Self {
        Self {
            entries: Mutex::default(),
            clock: Mutex::new(clock),
        }
    }

    /// Reads the time from `clock` from now on.
    #[cfg(test)]
    pub(crate) fn set_clock(&self, clock: Clock) {
        *self.clock.lock().unwrap() = clock;
    }

    fn now(&self) -> Instant {
        (self.clock.lock().unwrap())()
    }

    /// Keeps `secret` for `host_id`. Call only after sudo on that host
    /// accepted it.
    pub(crate) fn store(&self, host_id: &str, secret: &Secret) {
        if secret.is_empty() {
            return;
        }
        let used = self.now();
        self.entries.lock().unwrap().insert(
            host_id.to_string(),
            Entry {
                secret: secret.clone(),
                used,
            },
        );
    }

    /// The password of `host_id`, if one is cached and was used within
    /// [`SUDO_IDLE`]; reading it counts as a use. An expired one is dropped.
    pub(crate) fn get(&self, host_id: &str) -> Option<Secret> {
        let now = self.now();
        let mut entries = self.entries.lock().unwrap();
        let expired = entries
            .get(host_id)
            .is_some_and(|e| now.saturating_duration_since(e.used) >= SUDO_IDLE);
        if expired {
            entries.remove(host_id);
            return None;
        }
        let entry = entries.get_mut(host_id)?;
        entry.used = now;
        Some(entry.secret.clone())
    }

    /// Drops the password of `host_id`, or every password with `None`.
    pub(crate) fn forget(&self, host_id: Option<&str>) {
        let mut entries = self.entries.lock().unwrap();
        match host_id {
            Some(id) => {
                entries.remove(id);
            }
            None => entries.clear(),
        }
    }

    /// The hosts that have a live password, sorted; expired ones are
    /// dropped first. Never the values.
    pub(crate) fn hosts(&self) -> Vec<String> {
        let now = self.now();
        let mut entries = self.entries.lock().unwrap();
        entries.retain(|_, e| now.saturating_duration_since(e.used) < SUDO_IDLE);
        let mut out: Vec<String> = entries.keys().cloned().collect();
        out.sort();
        out
    }
}

/// The sudo password for `host_id`: the one given for that host, else the
/// cached one, else the one given for every host. Empty ones do not count.
pub(crate) fn resolve(
    app: &App,
    host_id: &str,
    by_host: &HashMap<String, Secret>,
    fallback: &Option<Secret>,
) -> Option<Secret> {
    by_host
        .get(host_id)
        .filter(|s| !s.is_empty())
        .cloned()
        .or_else(|| app.state.sudo_cache.get(host_id))
        .or_else(|| fallback.clone().filter(|s| !s.is_empty()))
}

/// Refuses work on `hosts` (each needs root) when one of them has no sudo
/// password by [`resolve`], naming that host.
pub(crate) fn require(
    app: &App,
    hosts: impl Iterator<Item = String>,
    by_host: &HashMap<String, Secret>,
    fallback: &Option<Secret>,
) -> CmdResult<()> {
    for host_id in hosts {
        if resolve(app, &host_id, by_host, fallback).is_none() {
            return Err(CoreError::new(
                ErrorCode::Unauthorized,
                missing_password(app, &host_id),
            ));
        }
    }
    Ok(())
}

/// "enter the sudo password for <host>", naming the host as Hosts does.
pub(crate) fn missing_password(app: &App, host_id: &str) -> String {
    let name = app
        .state
        .db
        .lock()
        .unwrap()
        .get_host(host_id)
        .map_or(host_id.to_string(), |h| h.display_name);
    format!("enter the sudo password for {name}")
}

impl Drop for SudoCache {
    /// Every password is wiped when the app's state goes away.
    fn drop(&mut self) {
        if let Ok(entries) = self.entries.get_mut() {
            entries.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cache whose clock moves only when the test moves it.
    fn cache() -> (SudoCache, Arc<Mutex<Instant>>) {
        let now = Arc::new(Mutex::new(Instant::now()));
        let read = now.clone();
        (
            SudoCache::with_clock(Arc::new(move || *read.lock().unwrap())),
            now,
        )
    }

    fn pw(text: &str) -> Secret {
        Secret::new(text.to_string())
    }

    #[test]
    fn a_stored_password_is_read_back_per_host_only() {
        let (c, _) = cache();
        assert!(c.get("h1").is_none());
        c.store("h1", &pw("s3cret"));
        assert_eq!(c.get("h1").unwrap().as_str(), "s3cret");
        assert!(c.get("h2").is_none());
        // An empty password is never kept.
        c.store("h2", &pw(""));
        assert_eq!(c.hosts(), ["h1"]);
    }

    #[test]
    fn a_password_idle_for_fifteen_minutes_is_dropped_and_use_keeps_it() {
        let (c, now) = cache();
        let step = |by: Duration| *now.lock().unwrap() += by;
        c.store("h1", &pw("s3cret"));
        step(Duration::from_secs(14 * 60 + 59));
        // Read at 14:59, which counts as a use.
        assert!(c.get("h1").is_some());
        step(Duration::from_secs(14 * 60 + 59));
        assert!(c.get("h1").is_some(), "idle only 14:59 since the last read");
        step(SUDO_IDLE);
        assert!(c.get("h1").is_none(), "idle for exactly 15:00");
        assert!(c.hosts().is_empty());
        c.store("h2", &pw("other"));
        step(SUDO_IDLE);
        assert!(c.hosts().is_empty(), "listing drops expired entries too");
    }

    #[test]
    fn forget_drops_one_host_or_all() {
        let (c, _) = cache();
        c.store("h1", &pw("a"));
        c.store("h2", &pw("b"));
        c.forget(Some("h1"));
        assert_eq!(c.hosts(), ["h2"]);
        c.store("h1", &pw("a"));
        c.forget(None);
        assert!(c.hosts().is_empty());
    }

    #[test]
    fn debug_never_shows_a_password_or_a_host() {
        let (c, _) = cache();
        c.store("host-secret-id", &pw("hunter2"));
        let text = format!("{c:?}");
        assert_eq!(text, "SudoCache { hosts: 1 }");
        assert!(!text.contains("hunter2") && !text.contains("host-secret-id"));
    }
}
