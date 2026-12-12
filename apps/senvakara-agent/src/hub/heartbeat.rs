//! Heartbeats (MON-IMPL-44): a job on any host calls
//! `https://<hub>/hb/<token>` after each run; the hub judges every
//! heartbeat once a minute and a silence past period plus grace is down.
//!
//! The token is the only secret of a heartbeat. The hub keeps its SHA-256
//! only, and compares the hash of a presented token with every stored
//! hash in constant time, so neither the answer nor its timing tells how
//! close a guess was.

use std::sync::atomic::Ordering;

use senvakara_monitor_core::protocol::Target;
use senvakara_monitor_core::uptime::{Heartbeat, HeartbeatState, Status};

use super::store::token_hash;
use super::uptime::HEARTBEAT_EVERY_SECS;
use super::{log, Hub};

/// Whether two hashes are equal, in time that does not depend on where
/// they differ.
fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// The heartbeat tokens, cached until the check set changes.
#[derive(Default)]
pub(crate) struct TokenTable {
    generation: Option<u64>,
    tokens: Vec<(String, [u8; 32])>,
}

impl TokenTable {
    /// The check whose token is `token`; every stored hash is compared.
    pub(crate) fn find(&mut self, hub: &Hub, token: &str) -> Option<String> {
        let generation = hub.generation();
        if self.generation != Some(generation) {
            match hub.store.lock().unwrap().heartbeat_tokens() {
                Ok(tokens) => self.tokens = tokens,
                Err(error) => {
                    log(format_args!("cannot read the heartbeat tokens: {error}"));
                    return None;
                }
            }
            self.generation = Some(generation);
        }
        let presented = token_hash(token);
        let mut found = None;
        for (id, hash) in &self.tokens {
            if same(hash, &presented) && found.is_none() {
                found = Some(id.clone());
            }
        }
        found
    }
}

fn heartbeat_of(target: &Target) -> Option<Heartbeat> {
    match *target {
        Target::Heartbeat {
            period_secs,
            grace_secs,
            ..
        } => Some(Heartbeat {
            period_secs,
            grace_secs,
        }),
        _ => None,
    }
}

impl Hub {
    /// Records a ping of heartbeat `id` at the hub's time. A heartbeat that
    /// is down is judged at once, so recovery shows without waiting for
    /// the next minute.
    pub(crate) fn ping(&self, id: &str) {
        let now = self.now_ms();
        self.record_with(id, |state| {
            let heartbeat = heartbeat_of(&state.spec.target)?;
            let watched = state
                .heartbeat
                .get_or_insert_with(|| HeartbeatState::new(now));
            watched.ping(now);
            (state.tracker.status() == Status::Down).then(|| heartbeat.check(watched, now))
        });
    }

    /// Judges every heartbeat that is not paused, at most once per
    /// [`HEARTBEAT_EVERY_SECS`].
    pub(crate) fn judge_heartbeats(&self, now_ms: i64) {
        let last = self.last_judged_ms.load(Ordering::SeqCst);
        let every = HEARTBEAT_EVERY_SECS as i64 * 1000;
        if now_ms >= last && now_ms.saturating_sub(last) < every {
            return;
        }
        self.last_judged_ms.store(now_ms, Ordering::SeqCst);
        let ids: Vec<String> = self
            .check_specs()
            .into_iter()
            .filter(|spec| !spec.paused && heartbeat_of(&spec.target).is_some())
            .map(|spec| spec.id)
            .collect();
        for id in ids {
            self.record_with(&id, |state| {
                let heartbeat = heartbeat_of(&state.spec.target)?;
                let watched = state
                    .heartbeat
                    .get_or_insert_with(|| HeartbeatState::new(now_ms));
                Some(heartbeat.check(watched, now_ms))
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_compare_equal_only_when_every_byte_is() {
        let a = token_hash("a".repeat(40).as_str());
        let mut b = a;
        assert!(same(&a, &b));
        b[31] ^= 1;
        assert!(!same(&a, &b));
    }
}
