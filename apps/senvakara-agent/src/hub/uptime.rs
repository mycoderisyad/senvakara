//! What the hub does with check definitions and results.

use std::sync::atomic::Ordering;

use senvakara_monitor_core::protocol::{CheckSpec, ChecksList, ErrorCode, ErrorReply};

use super::checks::{spec, Measured};
use super::store::PutRefused;
use super::{log, Hub};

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

    /// Stores what one run found.
    pub(crate) fn record(&self, id: &str, measured: Measured) {
        let store = self.store.lock().unwrap();
        let saved = (|| {
            let Some(mut state) = store.stored_check(id)? else {
                // The check was removed while it ran.
                return Ok(());
            };
            if measured.days_left.is_some() {
                state.days_left = measured.days_left;
            }
            let tx = store.conn.unchecked_transaction()?;
            store.save_result(id, &measured.result, &state)?;
            tx.commit()?;
            Ok::<_, super::store::HubStoreError>(())
        })();
        if let Err(error) = saved {
            log(format_args!("cannot store a result of check {id}: {error}"));
        }
    }
}

pub(crate) fn store_failed(error: super::store::HubStoreError) -> ErrorReply {
    ErrorReply::new(
        ErrorCode::Internal,
        format!("the hub store failed: {error}"),
    )
}
