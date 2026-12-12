//! The desktop side of the host agent (MON-IMPL-40, ADR-044, ADR-048,
//! `docs/API.md` §12).
//!
//! - Reach: over the host's pooled SSH connection, socket channel first,
//!   `senvakara-agent query` second ([`transport`]); never a prompt, a host
//!   that would need the user is skipped like the agentless reads.
//! - Detection: whether an agent answers is kept per host; a negative
//!   answer is asked again when the host's SSH connection changed (a
//!   reconnect) or after [`RECHECK`]. An open client is kept while its
//!   channel lives.
//! - Source choice: once a host's agent took the app's rules, the desktop
//!   leaves those rules to it ([`delegated`]) and reads its transitions with
//!   `events.since` from a cursor kept in the database; when the agent is
//!   gone the desktop evaluates them again. History beyond the live window
//!   comes from the agent's tiers ([`history`]). Live values stay agentless:
//!   see the module docs of [`sync`].
//! - The per-host write secret lives only in Credential Manager
//!   ([`secret`]).

mod api;
mod client;
mod events;
mod history;
mod rules;
mod secret;
mod setup;
mod status;
mod sync;
mod transport;

#[cfg(test)]
pub(crate) mod tests;

pub use history::{HistoryPoint, HistoryScope, HistorySeries, HistoryView};
pub use setup::{AgentOptions, AgentRun};
pub use status::{AgentState, AgentStatus};

pub(crate) use client::{AgentClient, AgentError, CALL_TIMEOUT};
pub(crate) use rules::{forward, Forward};
pub(crate) use sync::{sync_host, sync_soon};

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use senvakara_monitor_core::protocol::{AgentInfo, Request};
use tokio::time::Instant;

use super::connections::now_ms;
use super::connections::vault::Vault;
use crate::agentbin;
use crate::App;
use secret::AgentVault;
use status::{absent, answering, refused};
use transport::{Dialer, Route, SshDialer};

/// How long a host without an answering agent is not asked again, unless
/// its SSH connection changed.
pub(crate) const RECHECK: Duration = Duration::from_secs(600);

/// One host's agent as last seen.
struct Entry {
    status: AgentStatus,
    client: Option<Arc<AgentClient>>,
    /// The SSH connection the check rode on.
    generation: Option<usize>,
    checked: Instant,
    /// Rules the agent evaluates, with the agent subjects pushed for each
    /// (`None`: every subject that reports the signal).
    delegated: HashMap<String, Option<Vec<String>>>,
    /// When its events were last read in this session.
    synced: Option<Instant>,
}

/// The agent side's state inside `monitoring::Service`.
#[derive(Default)]
pub(crate) struct State {
    /// In-memory pipes in the tests; SSH otherwise.
    dialer: OnceLock<Arc<dyn Dialer>>,
    /// A fake credential store in the tests; Credential Manager otherwise.
    vault: OnceLock<Arc<dyn Vault>>,
    hosts: Mutex<HashMap<String, Entry>>,
    /// When each host's agent was last synced or tried.
    last_sync: Mutex<HashMap<String, Instant>>,
    /// One dial per host at a time.
    dialing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl State {
    #[cfg(test)]
    pub(crate) fn set_dialer(&self, dialer: Arc<dyn Dialer>) {
        let _ = self.dialer.set(dialer);
    }

    #[cfg(test)]
    pub(crate) fn set_vault(&self, vault: Arc<dyn Vault>) {
        let _ = self.vault.set(vault);
    }

    fn lock_of(&self, host_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.dialing
            .lock()
            .unwrap()
            .entry(host_id.to_string())
            .or_default()
            .clone()
    }
}

fn state(app: &App) -> &State {
    &app.monitor.service.agent
}

fn dialer(app: &Arc<App>) -> Arc<dyn Dialer> {
    state(app)
        .dialer
        .get_or_init(|| {
            Arc::new(SshDialer {
                app: Arc::downgrade(app),
            })
        })
        .clone()
}

/// Runs `work` with the credential store of the agent's secrets.
pub(crate) fn with_vault<T>(app: &App, work: impl FnOnce(&dyn Vault) -> T) -> T {
    match state(app).vault.get() {
        Some(vault) => work(vault.as_ref()),
        None => work(&AgentVault(app.state.secrets.as_ref())),
    }
}

/// The name and version the desktop says in HELLO.
fn client_name() -> String {
    format!("senvakara/{}", agentbin::VERSION)
}

fn status_of(app: &App, host_id: &str, state: AgentState, sentence: String) -> AgentStatus {
    let version = app
        .state
        .db
        .lock()
        .unwrap()
        .agent_record(host_id)
        .ok()
        .flatten()
        .and_then(|r| r.agent_version);
    let secret_saved = with_vault(app, |vault| {
        matches!(secret::saved(vault, host_id), Ok(Some(_)))
    });
    AgentStatus {
        host_id: host_id.to_string(),
        state,
        version,
        offered: agentbin::VERSION.to_string(),
        sentence,
        roles: Vec::new(),
        secret_saved,
        route: None,
        rules_on_host: 0,
        rules_unsupported: Vec::new(),
        rules_note: None,
        checked_at_ms: now_ms(),
    }
}

/// The open client of `host_id`'s agent, dialling when there is none.
/// Without `force`, a host found without an agent is not dialled again
/// within [`RECHECK`] unless its SSH connection changed.
///
/// Fails with the host's status when no agent answers.
pub(crate) async fn reach(
    app: &Arc<App>,
    host_id: &str,
    force: bool,
) -> Result<Arc<AgentClient>, Box<AgentStatus>> {
    let lock = state(app).lock_of(host_id);
    let _one = lock.lock().await;
    let dialer = dialer(app);
    let now_gen = dialer.generation(host_id);
    {
        let hosts = state(app).hosts.lock().unwrap();
        if let Some(entry) = hosts.get(host_id) {
            if let Some(client) = entry.client.as_ref().filter(|c| c.ended().is_none()) {
                return Ok(client.clone());
            }
            let same = now_gen.is_none() || now_gen == entry.generation;
            if !force && entry.client.is_none() && same && entry.checked.elapsed() < RECHECK {
                return Err(Box::new(entry.status.clone()));
            }
        }
    }
    let outcome = dial(app, &dialer, host_id).await;
    let mut hosts = state(app).hosts.lock().unwrap();
    let delegated = hosts
        .remove(host_id)
        .map(|e| e.delegated)
        .unwrap_or_default();
    let (status, client, generation) = match outcome {
        Ok((client, status, generation)) => (status, Some(client), Some(generation)),
        Err((status, generation)) => (*status, None, generation),
    };
    hosts.insert(
        host_id.to_string(),
        Entry {
            status: status.clone(),
            client: client.clone(),
            generation,
            checked: Instant::now(),
            // A host without an answering agent evaluates its rules here
            // again.
            delegated: if client.is_some() {
                delegated
            } else {
                HashMap::new()
            },
            synced: None,
        },
    );
    client.ok_or_else(|| Box::new(status))
}

type Dialled = Result<(Arc<AgentClient>, AgentStatus, usize), (Box<AgentStatus>, Option<usize>)>;

async fn dial(app: &Arc<App>, dialer: &Arc<dyn Dialer>, host_id: &str) -> Dialled {
    let (stream, route, generation) = match dialer.dial(host_id).await {
        Ok(dialled) => dialled,
        Err(finding) => {
            let status = status_of(app, host_id, absent(&finding), finding.sentence());
            return Err((Box::new(status), dialer.generation(host_id)));
        }
    };
    let client = match AgentClient::connect(stream, &client_name()).await {
        Ok(client) => client,
        Err(error) => {
            let (state, sentence) = refused(&error, route);
            let status = status_of(app, host_id, state, sentence);
            return Err((Box::new(status), Some(generation)));
        }
    };
    let info: AgentInfo = match client.call(&Request::AgentInfo, CALL_TIMEOUT).await {
        Ok(info) => info,
        Err(error) => {
            let status = status_of(app, host_id, AgentState::Unreachable, error.sentence());
            return Err((Box::new(status), Some(generation)));
        }
    };
    let (state, sentence) = answering(&info, route, agentbin::VERSION);
    let version = status::bare_version(&info.version);
    if let Err(e) = app
        .state
        .db
        .lock()
        .unwrap()
        .save_agent_seen(host_id, &version, now_ms())
    {
        crate::logging::warn(&format!("monitoring agent: {e}"));
    }
    let mut status = status_of(app, host_id, state, sentence);
    status.version = Some(version);
    status.roles = info.roles.iter().map(|r| r.name().to_string()).collect();
    status.route = Some(
        match route {
            Route::Socket => "socket",
            Route::Exec => "exec",
        }
        .to_string(),
    );
    Ok((Arc::new(client), status, generation))
}

/// The status last found for `host_id`, without dialling.
pub(crate) fn cached(app: &App, host_id: &str) -> Option<AgentStatus> {
    let hosts = state(app).hosts.lock().unwrap();
    hosts.get(host_id).map(|e| e.status.clone())
}

/// Rule ids an answering agent evaluates; the desktop's engine skips them.
pub(crate) fn delegated(app: &App) -> HashSet<String> {
    let hosts = state(app).hosts.lock().unwrap();
    hosts
        .values()
        .filter(|e| e.client.as_ref().is_some_and(|c| c.ended().is_none()))
        .flat_map(|e| e.delegated.keys().cloned())
        .collect()
}

/// The write secret of `host_id`'s agent as a write request carries it.
/// Fails with a sentence when none is saved.
pub(crate) fn write_auth(
    app: &App,
    host_id: &str,
) -> crate::state::CmdResult<senvakara_monitor_core::protocol::WriteAuth> {
    match with_vault(app, |vault| secret::saved(vault, host_id))? {
        Some(secret) => Ok(secret.auth()),
        None => Err(senvakara_core::CoreError::new(
            senvakara_core::ErrorCode::Unauthorized,
            "No write secret of this host is saved: set the agent up again on it",
        )),
    }
}

/// Drops what is known of `host_id`'s agent (after a remove).
pub(crate) fn forget_host(app: &App, host_id: &str) {
    state(app).hosts.lock().unwrap().remove(host_id);
}
