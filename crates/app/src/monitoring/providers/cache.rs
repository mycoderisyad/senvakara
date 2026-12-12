//! Provider answers kept in memory for a stated time, so a screen that
//! redraws, a second watcher and the alert polls share one call. Nothing
//! is written to disk. A rate-limit or budget refusal is kept for its wait,
//! "not connected" and "connect again" are never kept, so a new token
//! shows at once; changing a connection clears everything.

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::outcome::Fetched;

/// Deployments and workflow runs.
pub const DEPLOYS_SECS: u64 = 60;
/// Database health.
pub const HEALTH_SECS: u64 = 30;
/// Request counts and traffic.
pub const ANALYTICS_SECS: u64 = 120;
/// Log lines.
pub const LOGS_SECS: u64 = 30;
/// Security alerts.
pub const SECURITY_SECS: u64 = 300;
/// What a connection reaches (projects, workers, zones, repositories).
pub const DISCOVER_SECS: u64 = 300;

/// The most entries kept; the oldest go first past it.
const MAX_ENTRIES: usize = 512;

type Stored = Arc<dyn Any + Send + Sync>;

#[derive(Default)]
pub(crate) struct Cache {
    entries: Mutex<HashMap<String, (Instant, Stored)>>,
}

impl Cache {
    /// The answer under `key` if it is younger than its hold, else the
    /// answer of `fetch`, kept for `secs` (see [`super::Unavailable::hold_secs`]).
    /// The lock is not held during `fetch`.
    pub(crate) fn get_or<T: Clone + Send + Sync + 'static>(
        &self,
        key: &str,
        secs: u64,
        now: Instant,
        fetch: impl FnOnce() -> Fetched<T>,
    ) -> Fetched<T> {
        if let Some((until, stored)) = self.entries.lock().unwrap().get(key) {
            if now < *until {
                if let Some(value) = stored.downcast_ref::<Fetched<T>>() {
                    return value.clone();
                }
            }
        }
        let value = fetch();
        let hold = match &value {
            Ok(_) => secs,
            Err(gap) => gap.hold_secs(secs),
        };
        if hold > 0 {
            let mut entries = self.entries.lock().unwrap();
            entries.retain(|_, (until, _)| now < *until);
            if entries.len() >= MAX_ENTRIES {
                if let Some(oldest) = entries
                    .iter()
                    .min_by_key(|(_, (until, _))| *until)
                    .map(|(key, _)| key.clone())
                {
                    entries.remove(&oldest);
                }
            }
            let stored: Stored = Arc::new(value.clone());
            entries.insert(key.to_string(), (now + Duration::from_secs(hold), stored));
        }
        value
    }

    /// Forgets every answer: a connection was added, changed or removed.
    pub(crate) fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }
}
