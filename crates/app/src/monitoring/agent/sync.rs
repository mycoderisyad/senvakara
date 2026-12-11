//! One sync with a host's agent: reach it, give it the app's rules for the
//! host, and read what it recorded since the last sync.
//!
//! A sync runs after a live read of the host, at most every
//! [`SYNC_EVERY`], and when the UI asks ([`sync_host`]).
//!
//! Live values stay agentless on purpose (`docs/MONITORING.md` §4.2): the
//! live window reads every 5 s while the agent samples every 15 s, the
//! live read also covers Compose projects, bare processes and sites that
//! have no agent series, and one exec per host per interval is already
//! the budget. The agent supplies what agentless reads cannot: rules
//! judged while the desktop is closed, and history beyond the live window.

use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use super::rules::push;
use super::secret;
use super::{events, reach, state, with_vault, AgentStatus};
use crate::App;

/// Least time between two automatic syncs of one host.
pub(crate) const SYNC_EVERY: Duration = Duration::from_secs(60);

/// Starts a sync of `host_id` in the background unless one ran or was
/// tried within [`SYNC_EVERY`].
pub(crate) fn sync_soon(app: &Arc<App>, host_id: &str) {
    {
        let mut last = state(app).last_sync.lock().unwrap();
        if last.get(host_id).is_some_and(|t| t.elapsed() < SYNC_EVERY) {
            return;
        }
        last.insert(host_id.to_string(), Instant::now());
    }
    let (app, host) = (app.clone(), host_id.to_string());
    app.rt.clone().spawn(async move {
        // A host without an agent is the common case: nothing to say.
        let _ = sync_host(&app, &host, false).await;
    });
}

/// Syncs `host_id`'s agent now. Fails with the host's status when no
/// agent answers; a rules or events problem is in the status's
/// `rules_note`.
pub(crate) async fn sync_host(
    app: &Arc<App>,
    host_id: &str,
    force: bool,
) -> Result<AgentStatus, Box<AgentStatus>> {
    state(app)
        .last_sync
        .lock()
        .unwrap()
        .insert(host_id.to_string(), Instant::now());
    let client = reach(app, host_id, force).await?;
    let first = state(app)
        .hosts
        .lock()
        .unwrap()
        .get(host_id)
        .is_none_or(|e| e.synced.is_none());
    let mut note = None;
    let mut pushed = None;
    match with_vault(app, |vault| secret::saved(vault, host_id)) {
        Ok(Some(secret)) => match push(app, host_id, &client, &secret).await {
            Ok(done) => pushed = Some(done),
            Err(why) => note = Some(format!("The rules stay on this computer: {why}")),
        },
        Ok(None) => {
            note = Some(
                "No write secret of this host is saved, so the rules stay on this computer: \
                 set the agent up again"
                    .to_string(),
            )
        }
        Err(e) => note = Some(e.message),
    }
    if let Err(why) = events::catch_up(app, host_id, &client, first).await {
        crate::logging::warn(&format!(
            "monitoring agent: events of host {host_id} were not read: {why}"
        ));
        note.get_or_insert(format!("Its alerts could not be read: {why}"));
    }
    let mut hosts = state(app).hosts.lock().unwrap();
    let Some(entry) = hosts.get_mut(host_id) else {
        drop(hosts);
        return Err(Box::new(super::status_of(
            app,
            host_id,
            super::AgentState::Unreachable,
            "The agent went away during the sync".into(),
        )));
    };
    entry.synced = Some(Instant::now());
    match pushed {
        Some(done) => {
            entry.status.rules_on_host = done.delegated.len();
            entry.status.rules_unsupported = done.unsupported;
            entry.delegated = done.delegated;
        }
        None => {
            entry.status.rules_on_host = 0;
            entry.status.rules_unsupported.clear();
            entry.delegated.clear();
        }
    }
    entry.status.rules_note = note;
    Ok(entry.status.clone())
}
