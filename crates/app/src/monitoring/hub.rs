//! The desktop's side of the monitoring hub (MON-IMPL-45, 47, 49, 50;
//! ADR-047, ADR-050 to ADR-052; `docs/API.md` §13).
//!
//! - The hub is the agent of one host with the roles `hub_uptime` and/or
//!   `hub_errors`. Which host it is, the public address of its intake and
//!   the settings it was set up with are kept in the database (schema v17);
//!   its roles come from the agent's `agent.info`, read when it is dialled.
//! - Every call reaches the hub the way the agent is reached
//!   ([`crate::monitoring::agent::reach`]): over the host's pooled SSH
//!   connection, never with a prompt, with the agent client's bounds on
//!   time and size. A call that cannot be made fails with one sentence: no
//!   hub chosen, the hub unreachable (and why), the role off, the write
//!   secret refused.
//! - Write calls carry the host's per-host write secret from Credential
//!   Manager; heartbeat and upload tokens are made or received here, shown
//!   once and never stored, logged or printed by `Debug`.
//! - Check definitions live on the hub: an edit reads the set, changes it
//!   and puts it back with the next version. A pause is the check's
//!   `paused` flag; a hub older than the flag gets the old maintenance
//!   window of the check's own instead, which is still read ([`checks`]).
//! - Text that came from the network (titles, messages, stack frames,
//!   URLs, causes) is passed on as plain data, cut to the caps of [`text`].
//! - Incidents and issues reach the alert engine twice: as `hub.*` events
//!   read from the agent's event log with the host's cursor (so what
//!   happened while the desktop was closed is seen once), and as the
//!   current values of `hub.signals` ([`signals`]).

mod checks;
mod errors;
mod event;
mod maps;
mod setup;
mod signals;
mod status;
pub(crate) mod text;
mod uptime;

#[cfg(test)]
mod tests;

pub use checks::{CheckDraft, HeartbeatToken};
pub use errors::{
    EventView, IssueDetailView, IssueFilter, IssuePage, ProjectCreated, ProjectView, MAX_ISSUE_PAGE,
};
pub use maps::{QuotaView, UploadTokenView};
pub use setup::{HubOptions, Publish};
pub use status::{HubState, HubStatus};
pub use uptime::{
    CheckSaved, CheckStatusView, CheckView, ChecksView, EndpointState, ResultsView,
    MAX_HOURS as MAX_CHECK_HOURS, MAX_RESULTS as MAX_CHECK_RESULTS,
};

pub(crate) use signals::{fold_events, sync_soon};

use std::sync::{Arc, Mutex};
use std::time::Duration;

use senvakara_core::{CoreError, ErrorCode};
use senvakara_monitor_core::protocol::{ErrorCode as WireCode, HubRequest, Request, WriteAuth};
use serde::de::DeserializeOwned;
use tokio::sync::watch;
use tokio::time::Instant;

use super::agent::{self, AgentClient, AgentError, CALL_TIMEOUT};
use crate::state::{db_err, CmdResult};
use crate::App;

/// Longest one streamed answer may take, chunks or not.
pub(crate) const STREAM_TIMEOUT: Duration = Duration::from_secs(60);

/// The hub side's state inside `monitoring::Service`.
#[derive(Default)]
pub(crate) struct State {
    /// When the hub was last synced or tried.
    last_sync: Mutex<Option<Instant>>,
    /// The last `hub.status` answer, for the All apps view.
    status: Mutex<Option<(Instant, Vec<CheckStatusView>)>>,
}

fn state(app: &App) -> &State {
    &app.monitor.service.hub
}

/// Which role a call needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Need {
    Uptime,
    Errors,
    /// `hub.signals`: either role.
    Either,
}

impl Need {
    fn met_by(self, roles: &[String]) -> bool {
        let has = |role: &str| roles.iter().any(|r| r == role);
        match self {
            Need::Uptime => has("hub_uptime"),
            Need::Errors => has("hub_errors"),
            Need::Either => has("hub_uptime") || has("hub_errors"),
        }
    }

    /// Why the call cannot be made without the role.
    fn missing(self) -> String {
        match self {
            Need::Uptime => "The hub does not run uptime checks: run the hub setup again with \
                             Uptime checks on"
                .into(),
            Need::Errors => "The hub does not take errors: run the hub setup again with Error \
                             intake on"
                .into(),
            Need::Either => "This host's agent has no hub role: set the hub up on it".into(),
        }
    }
}

/// An open connection to the hub.
pub(crate) struct Hub {
    pub client: Arc<AgentClient>,
    pub host_id: String,
    pub roles: Vec<String>,
}

/// The host chosen as the hub, `None` before one was chosen.
pub(crate) fn chosen(app: &App) -> CmdResult<Option<senvakara_storage::HubRecord>> {
    app.state
        .db
        .lock()
        .unwrap()
        .hub_record()
        .map_err(|e| db_err("monitoring hub", e))
}

fn not_set_up() -> CoreError {
    CoreError::new(
        ErrorCode::InvalidInput,
        "No hub is set up: choose the host that runs it, then press Set up the hub",
    )
}

/// Reaches the hub and checks that it has the role `need` asks for.
///
/// Fails with a sentence when no hub is chosen, its agent does not answer
/// (the sentence of the agent's status), or the role is off.
pub(crate) async fn open(app: &Arc<App>, need: Need) -> CmdResult<Hub> {
    let host_id = chosen(app)?.ok_or_else(not_set_up)?.host_id;
    let client = agent::reach(app, &host_id, false).await.map_err(|status| {
        CoreError::new(
            ErrorCode::HostOffline,
            format!("The hub cannot be reached: {}", status.sentence),
        )
    })?;
    let roles = agent::cached(app, &host_id)
        .map(|status| status.roles)
        .unwrap_or_default();
    if !need.met_by(&roles) {
        return Err(CoreError::new(
            ErrorCode::UnsupportedCapability,
            need.missing(),
        ));
    }
    Ok(Hub {
        client,
        host_id,
        roles,
    })
}

/// The `auth` of a write request to the hub.
pub(crate) fn auth(app: &App, hub: &Hub) -> CmdResult<WriteAuth> {
    agent::write_auth(app, &hub.host_id).map_err(|_| {
        CoreError::new(
            ErrorCode::Unauthorized,
            "No write secret of the hub's host is saved: set the agent up again on it",
        )
    })
}

/// What a failed hub call says to the user.
pub(crate) fn refusal(error: &AgentError, need: Need) -> CoreError {
    let said = |message: &str| text::line(message, 200);
    match error {
        AgentError::Remote { code, message } => match code {
            WireCode::UnknownMethod => {
                CoreError::new(ErrorCode::UnsupportedCapability, need.missing())
            }
            WireCode::Unauthorized => CoreError::new(
                ErrorCode::Unauthorized,
                "The hub refused the saved write secret: set the agent up again on its host",
            ),
            WireCode::NotFound => CoreError::new(
                ErrorCode::InvalidInput,
                format!("The hub does not have it ({})", said(message)),
            ),
            WireCode::BadParams => CoreError::new(
                ErrorCode::InvalidInput,
                format!("The hub refused the request ({})", said(message)),
            ),
            WireCode::Busy => CoreError::new(
                ErrorCode::HostOffline,
                "The hub is busy: try again in a moment",
            ),
            _ => CoreError::new(
                ErrorCode::HostOffline,
                format!("The hub failed to answer ({})", said(message)),
            ),
        },
        AgentError::Timeout => CoreError::new(ErrorCode::Timeout, error.sentence()),
        other => CoreError::new(ErrorCode::HostOffline, text::line(&other.sentence(), 300)),
    }
}

/// Sends one request to the hub and reads its answer as `T`.
pub(crate) async fn call<T: DeserializeOwned>(
    hub: &Hub,
    request: HubRequest,
    need: Need,
) -> CmdResult<T> {
    hub.client
        .call(&Request::Hub(request), CALL_TIMEOUT)
        .await
        .map_err(|error| refusal(&error, need))
}

/// Sends a streamed request and hands each chunk to `on_chunk` until the
/// END, [`STREAM_TIMEOUT`], or `on_chunk` returning false (then the
/// stream is cancelled and what came counts as complete).
pub(crate) async fn stream<T: DeserializeOwned>(
    hub: &Hub,
    request: HubRequest,
    need: Need,
    on_chunk: impl FnMut(T) -> bool,
) -> CmdResult<()> {
    let (stop, cancel) = watch::channel(false);
    let timer = tokio::spawn(async move {
        tokio::time::sleep(STREAM_TIMEOUT).await;
        let _ = stop.send(true);
    });
    let read = hub
        .client
        .stream(&Request::Hub(request), cancel, on_chunk)
        .await;
    let timed_out = timer.is_finished();
    timer.abort();
    match read {
        Ok(_) => Ok(()),
        Err(AgentError::Cancelled) if timed_out => Err(CoreError::new(
            ErrorCode::Timeout,
            "The hub took too long to send this list",
        )),
        Err(error) => Err(refusal(&error, need)),
    }
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

/// Drops what the hub side keeps in memory (after the hub changed).
fn forget(app: &App) {
    *state(app).status.lock().unwrap() = None;
    *state(app).last_sync.lock().unwrap() = None;
}
