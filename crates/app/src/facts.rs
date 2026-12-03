//! Host facts (ADR-035): one read-only probe per host, as the signed-in
//! user, cached in `host_facts`. Probed again on every new connection
//! (`hosts::prepare_host`), after a workflow run that changed something on
//! the host, and when the user asks ([`host_facts_refresh`]). A host whose
//! machine id changed is another machine: what was known about its nodes
//! is dropped.

use crate::logging;
use crate::state::{db_err, to_core, CmdResult};
use crate::App;
use senvakara_adapters_ssh::{ExecEnd, ExecEvent, ExecLimits, SshConnection};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::{parse_facts, HostFacts, FACTS_SCRIPT};
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// Longest a probe may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Output kept from one probe; the facts are a few hundred bytes.
const MAX_OUTPUT: usize = 64 * 1024;

/// What the UI sees of a host's facts.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HostFactsView {
    pub host_id: String,
    /// When the host was probed (UTC, ISO 8601).
    pub probed_at: String,
    pub facts: HostFacts,
}

/// Runs the facts probe on `conn` in one exec (`bash -s`, the script on
/// stdin) and reads what it printed.
pub(crate) async fn probe(conn: &SshConnection) -> CmdResult<HostFacts> {
    let mut stdout: Vec<u8> = Vec::new();
    let report = conn
        .exec_stream(
            &["bash", "-s"],
            Some(FACTS_SCRIPT.as_bytes()),
            ExecLimits {
                timeout: PROBE_TIMEOUT,
                drain: Duration::from_secs(2),
            },
            watch::channel(false).1,
            |event| {
                if let ExecEvent::Stdout(bytes) = event {
                    if stdout.len() < MAX_OUTPUT {
                        stdout.extend_from_slice(&bytes);
                    }
                }
            },
            || async {},
        )
        .await
        .map_err(|e| to_core("read the host's system", e))?;
    let facts = parse_facts(&String::from_utf8_lossy(&stdout));
    if facts.is_empty() {
        let why = match report.end {
            ExecEnd::TimedOut => "the host did not say which system it runs in time",
            _ => "the host did not say which system it runs",
        };
        return Err(CoreError::new(ErrorCode::UnsupportedCapability, why));
    }
    Ok(facts)
}

/// Stores `facts` as the newest of `host_id`. When the machine id differs
/// from the one stored, the node health known for that host is dropped.
pub(crate) fn save(app: &App, host_id: &str, facts: &HostFacts) -> CmdResult<HostFactsView> {
    let json =
        serde_json::to_value(facts).map_err(|e| CoreError::internal(format!("host facts: {e}")))?;
    let db = app.state.db.lock().unwrap();
    let before = db
        .host_facts(host_id)
        .map_err(|e| db_err("host facts", e))?
        .and_then(|r| r.machine_id_sha256);
    let saved = db
        .save_host_facts(host_id, facts.machine_id_sha256.as_deref(), &json)
        .map_err(|e| db_err("host facts", e))?;
    drop(db);
    let moved = matches!(
        (&before, &facts.machine_id_sha256),
        (Some(old), Some(new)) if old != new
    );
    if moved {
        logging::info(&format!(
            "host {host_id} is another machine now; its node states were dropped"
        ));
        app.state.node_health.drop_host(host_id);
    }
    Ok(HostFactsView {
        host_id: saved.host_id,
        probed_at: saved.probed_at,
        facts: facts.clone(),
    })
}

/// The cached facts of `host_id`, if any; never connects.
pub(crate) fn cached(app: &App, host_id: &str) -> Option<HostFacts> {
    let record = app.state.db.lock().unwrap().host_facts(host_id).ok()??;
    serde_json::from_value(record.facts).ok()
}

/// Probes `host_id` over `conn` and stores the result.
pub(crate) async fn probe_and_save(
    app: &App,
    host_id: &str,
    conn: &SshConnection,
) -> CmdResult<HostFactsView> {
    let facts = probe(conn).await?;
    save(app, host_id, &facts)
}

/// What is cached about `host_id`; never connects.
pub(crate) fn host_facts(app: &App, host_id: &str) -> CmdResult<Option<HostFactsView>> {
    let record = app
        .state
        .db
        .lock()
        .unwrap()
        .host_facts(host_id)
        .map_err(|e| db_err("host facts", e))?;
    Ok(record.and_then(|r| {
        let facts = serde_json::from_value(r.facts).ok()?;
        Some(HostFactsView {
            host_id: r.host_id,
            probed_at: r.probed_at,
            facts,
        })
    }))
}

/// Probes `host_id` now (connecting when needed) and caches the result.
pub(crate) async fn host_facts_refresh(
    app: &Arc<App>,
    host_id: String,
) -> CmdResult<HostFactsView> {
    let conn = app.state.connection(&host_id).await?;
    probe_and_save(app, &host_id, &conn).await
}

/// Probes again, over their open connections only, the hosts a run changed.
/// Best effort: a host that does not answer keeps its older facts.
pub(crate) async fn refresh_changed(app: &App, hosts: Vec<String>) {
    for host_id in hosts {
        let Some(conn) = app.state.live(&host_id) else {
            continue;
        };
        if let Err(e) = probe_and_save(app, &host_id, &conn).await {
            logging::warn(&format!(
                "facts of host {host_id} after a run: {}",
                e.message
            ));
        }
    }
}
