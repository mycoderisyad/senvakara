//! The Security tab of a host or an app (MON-IMPL-20), read agentless:
//! one exec per host runs monitor-core's combined read (listening ports,
//! accounts and groups, the SSH user's keys, pending updates, the SSH and
//! sudo journal, auth.log or secure, fail2ban.log) with a fresh random
//! nonce, and the output is split back into its parts.
//!
//! - Changes (a new listener, account or key) are the difference to the
//!   previous read of this desktop session, kept in memory per host.
//!   Without the agent, a change made while the desktop was closed shows
//!   only in the current state, not as an event.
//! - The journal is preferred; auth.log is counted only when the journal
//!   cannot be read, so no entry counts twice.
//! - The security posture is the one cached by `posture.rs`; it is not
//!   run again here.
//! - Certificate expiry of an app's web endpoints comes from one TLS
//!   handshake per endpoint made by `openssl s_client` on a host of the
//!   app ([`certs`]); its not-after date is read on the desktop.

mod certs;
mod read;
mod views;

#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use senvakara_core::{CoreError, ErrorCode};
use senvakara_monitor_core::model::ComponentKind;
use senvakara_monitor_core::security::{AccountSnapshot, KeySnapshot, ListenerSnapshot};

pub use certs::CERT_NO_HOST;
pub use views::{
    CertView, EventCount, HostSecurityView, PartView, SecurityScope, SecurityView, SummaryView,
};

use crate::state::{db_err, CmdResult};
use crate::App;
use certs::CertJob;

/// The previous snapshots of a host in this desktop session.
#[derive(Debug, Clone, Default)]
pub(crate) struct Previous {
    pub ports: Option<ListenerSnapshot>,
    pub accounts: Option<AccountSnapshot>,
    pub keys: Option<KeySnapshot>,
}

/// Longest one read of a scope's hosts and endpoints may take; past it
/// the reads still running are stopped, as when the section leaves the
/// screen. Sixteen hosts at a few seconds each fit with room; a host that
/// hangs no longer holds the call for its full per-host time-out.
const SECURITY_DEADLINE: Duration = Duration::from_secs(300);

#[derive(Default)]
pub struct State {
    previous: Mutex<HashMap<String, Previous>>,
    /// The nonce of every read, when a test fixes it.
    #[cfg(test)]
    pub(crate) nonce: Mutex<Option<String>>,
    /// The deadline of every read, when a test shortens it.
    #[cfg(test)]
    pub(crate) deadline: Mutex<Option<Duration>>,
}

impl State {
    fn nonce(&self) -> String {
        #[cfg(test)]
        if let Some(nonce) = self.nonce.lock().unwrap().clone() {
            return nonce;
        }
        uuid::Uuid::new_v4().simple().to_string()
    }

    fn deadline(&self) -> Duration {
        #[cfg(test)]
        if let Some(deadline) = *self.deadline.lock().unwrap() {
            return deadline;
        }
        SECURITY_DEADLINE
    }
}

/// The hosts of `scope` and the web endpoints of an app, each with the
/// host its certificate is read from: its own, else the app's first.
fn targets(app: &App, scope: &SecurityScope) -> CmdResult<(Vec<String>, Vec<CertJob>)> {
    let db = app.state.db.lock().unwrap();
    match scope {
        SecurityScope::Host { host_id } => {
            db.get_host(host_id).map_err(|e| db_err("monitoring", e))?;
            Ok((vec![host_id.clone()], Vec::new()))
        }
        SecurityScope::App { app_id } => {
            let components = db
                .list_components(app_id)
                .map_err(|e| db_err("monitoring", e))?;
            let hosts: BTreeSet<String> = components
                .iter()
                .filter_map(|c| c.host_id.clone())
                .collect();
            let first = hosts.first().cloned();
            let certs = components
                .iter()
                .filter(|c| ComponentKind::parse(&c.kind) == Some(ComponentKind::WebEndpoint))
                .map(|c| CertJob {
                    component_id: c.id.clone(),
                    endpoint: c.locator.clone(),
                    host_id: c.host_id.clone().or_else(|| first.clone()),
                })
                .collect();
            Ok((hosts.into_iter().collect(), certs))
        }
    }
}

impl App {
    /// The Security tab of a host or of every host of an app: one exec
    /// per host, none for a host that would need the user (skipped, never
    /// prompted). Read only while the section is on screen.
    pub async fn monitoring_security(
        self: &Arc<Self>,
        scope: SecurityScope,
    ) -> CmdResult<SecurityView> {
        let (hosts, jobs) = targets(self, &scope)?;
        if hosts.len() > read::MAX_HOSTS {
            return Err(CoreError::new(
                ErrorCode::InvalidInput,
                format!("At most {} hosts are read at once", read::MAX_HOSTS),
            ));
        }
        let postures = crate::posture::host_postures(self).unwrap_or_default();
        let (id, stop) = self.logs_start()?;
        let watcher = self.watch_hidden(&stop);
        let deadline = {
            let (stop, after) = (stop.clone(), self.monitor.service.security.deadline());
            self.rt
                .spawn(async move {
                    tokio::time::sleep(after).await;
                    stop.send_replace(true);
                })
                .abort_handle()
        };
        let app = self.clone();
        let cancel = stop.subscribe();
        let result = self
            .run(async move {
                let mut views = Vec::new();
                for host_id in hosts {
                    let posture = postures.iter().find(|p| p.host_id == host_id);
                    views.push(read::read_host(&app, &host_id, posture, cancel.clone()).await);
                }
                let certs = certs::read_all(&app, jobs, cancel).await;
                Ok(SecurityView {
                    hosts: views,
                    certs,
                    note: views::NO_AGENT_NOTE.to_string(),
                })
            })
            .await;
        watcher.abort();
        deadline.abort();
        self.logs_end(id);
        result
    }
}
