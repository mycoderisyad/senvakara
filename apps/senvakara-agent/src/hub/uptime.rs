//! What the hub does with check definitions and results: the status
//! window, incidents and their events, and the periodic roll-up and
//! pruning of `hub.db` (MON-IMPL-43).

mod maintenance;
mod read;

pub(crate) use read::stream_results;

use std::sync::atomic::Ordering;

use senvakara_monitor_core::protocol::{
    CheckSpec, ChecksList, ErrorCode, ErrorReply, IncidentRow, Target,
};
use senvakara_monitor_core::uptime::{CheckResult, Heartbeat, IncidentEvent, StatusWindow};
use serde_json::json;

use super::checks::{spec, Measured};
use super::store::{HubStoreError, PutRefused, RollCheck, StoredCheck};
use super::{log, Hub};

/// How often the roll-up and pruning run.
pub(crate) const MAINTAIN_EVERY_MS: i64 = 10 * 60 * 1000;

/// Event kinds appended to the agent's event log.
pub(crate) const INCIDENT_OPENED: &str = "hub.incident.opened";
pub(crate) const INCIDENT_CLOSED: &str = "hub.incident.closed";

/// Heartbeats are judged once a minute, whatever their interval says.
pub(crate) const HEARTBEAT_EVERY_SECS: u64 = 60;

/// Seconds between two results of a check.
pub(crate) fn interval_of(spec: &CheckSpec) -> u64 {
    match spec.target {
        Target::Heartbeat { .. } => HEARTBEAT_EVERY_SECS,
        _ => u64::from(spec.interval_secs),
    }
}

/// The status window a check is judged by: a heartbeat's grace already
/// absorbs one late run, so its first failure is an outage.
pub(crate) fn window_of(spec: &CheckSpec) -> StatusWindow {
    match spec.target {
        Target::Heartbeat { .. } => Heartbeat::status_window(),
        _ => spec.window,
    }
}

impl Hub {
    /// Replaces the check set (`hub.checks.put`).
    pub(crate) fn put_checks(
        &self,
        version: u64,
        checks: &[CheckSpec],
    ) -> Result<ChecksList, ErrorReply> {
        if let Some(problem) = spec::set_problem(checks) {
            return Err(ErrorReply::new(ErrorCode::BadParams, problem));
        }
        let now = self.now_ms();
        let stored = self
            .store
            .lock()
            .unwrap()
            .put_checks(version, checks, now)
            .map_err(store_failed)?;
        match stored {
            Ok(()) => {}
            Err(PutRefused::Older(held)) => {
                return Err(ErrorReply::new(
                    ErrorCode::BadParams,
                    format!("the hub holds version {held} of the checks, newer than {version}"),
                ))
            }
            Err(PutRefused::NoToken(id)) => {
                return Err(ErrorReply::new(
                    ErrorCode::BadParams,
                    format!("the new heartbeat {id:?} needs a token"),
                ))
            }
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.checks_list()
    }

    /// The stored check set without heartbeat tokens (`hub.checks.get`).
    pub(crate) fn checks_list(&self) -> Result<ChecksList, ErrorReply> {
        let store = self.store.lock().unwrap();
        let version = store.checks_version().map_err(store_failed)?;
        let checks = store.stored_checks().map_err(store_failed)?;
        Ok(ChecksList {
            version,
            checks: checks.into_iter().map(|check| check.spec).collect(),
        })
    }

    /// Stores what one run found, feeds the status window, and stores and
    /// announces the incident it opened or closed.
    pub(crate) fn record(&self, id: &str, measured: Measured) {
        self.record_with(id, |state| {
            if measured.days_left.is_some() {
                state.days_left = measured.days_left;
            }
            Some(measured.result)
        });
    }

    /// Loads check `id`, lets `make` change its state and give the result
    /// to record (or none), and stores both, all under the store lock so
    /// a ping and a judgement never undo each other.
    pub(crate) fn record_with(
        &self,
        id: &str,
        make: impl FnOnce(&mut StoredCheck) -> Option<CheckResult>,
    ) {
        let store = self.store.lock().unwrap();
        let saved = (|| {
            let Some(mut state) = store.stored_check(id)? else {
                // The check was removed while it ran.
                return Ok(None);
            };
            let Some(result) = make(&mut state) else {
                store.save_state(id, &state)?;
                return Ok(None);
            };
            let windows = store.maintenance_for(id)?;
            let window = window_of(&state.spec);
            let event = state.tracker.record(window, &result, &windows);
            let tx = store.conn.unchecked_transaction()?;
            store.save_result(id, &result, &state)?;
            let notice = match event {
                Some(IncidentEvent::Opened(incident)) => {
                    Some((INCIDENT_OPENED, store.insert_incident(id, &incident)?))
                }
                Some(IncidentEvent::Closed(incident)) => store
                    .close_incident(id, &incident)?
                    .map(|row| (INCIDENT_CLOSED, row)),
                None => None,
            };
            tx.commit()?;
            Ok::<_, HubStoreError>(
                notice.map(|(kind, row)| (kind, row, state.spec.name, result.at_ms)),
            )
        })();
        // The event log has its own lock; never hold both.
        drop(store);
        match saved {
            Ok(Some((kind, row, name, at_ms))) => self.announce(kind, &row, &name, at_ms),
            Ok(None) => {}
            Err(error) => log(format_args!("cannot store a result of check {id}: {error}")),
        }
    }

    fn announce(&self, kind: &str, row: &IncidentRow, name: &str, at_ms: i64) {
        let body = json!({"check_id": row.check_id, "name": name, "incident": row});
        self.sink.append(at_ms.div_euclid(1000), kind, &body);
    }

    /// Rolls up complete hours and prunes `hub.db`, at most every
    /// [`MAINTAIN_EVERY_MS`].
    pub(crate) fn maintain(&self, now_ms: i64) {
        let last = self.last_maintained_ms.load(Ordering::SeqCst);
        if now_ms >= last && now_ms.saturating_sub(last) < MAINTAIN_EVERY_MS {
            return;
        }
        self.last_maintained_ms.store(now_ms, Ordering::SeqCst);
        let store = self.store.lock().unwrap();
        let done = (|| {
            let mut checks = Vec::new();
            for check in store.stored_checks()? {
                checks.push(RollCheck {
                    maintenance: store.maintenance_for(&check.spec.id)?,
                    interval_secs: interval_of(&check.spec),
                    id: check.spec.id,
                });
            }
            store.roll_up(now_ms, &checks)?;
            store.prune(now_ms)
        })();
        if let Err(error) = done {
            log(format_args!("cannot maintain the hub store: {error}"));
        }
    }
}

pub(crate) fn store_failed(error: HubStoreError) -> ErrorReply {
    ErrorReply::new(
        ErrorCode::Internal,
        format!("the hub store failed: {error}"),
    )
}

#[cfg(test)]
mod tests;
