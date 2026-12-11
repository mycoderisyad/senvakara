//! The SSH side of the Monitoring section: the plan of what to read from
//! the database, the check that a host can be read without the user, the
//! usage read of the scheduler and the scan of a host.
//!
//! Both scripts run as `sh -c SCRIPT` in one exec as the signed-in user,
//! never with sudo, over the pooled connection; a connect uses only saved
//! credentials and the pinned host key, so it never asks the user.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use senvakara_adapters_ssh::keys::is_encrypted_private_key;
use senvakara_adapters_ssh::{ExecEvent, ExecLimits, SshConnection};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_monitor_core::model::ComponentKind;
use senvakara_monitor_core::scan::Locator;
use senvakara_storage::{ComponentRecord, KeyKind, SshAuth};
use tokio::sync::watch;

use super::scheduler::{Access, Collector, HostPlan, ReadError, ReadFuture};
use super::views::WatchScope;
use crate::state::{to_core, CmdResult};
use crate::App;

/// Longest the scan may take; it reads a few hundred lines.
const SCAN_TIMEOUT: Duration = Duration::from_secs(60);
/// Output kept from one exec. A usage read of 500 processes is about
/// 150 KiB.
const MAX_OUTPUT: usize = 2 * 1024 * 1024;

/// The locator of a stored component, when it is one the usage script can
/// read: a host service or a site on a host, with a locator that parses.
pub(crate) fn locator(component: &ComponentRecord) -> Option<(String, Locator)> {
    let kind = ComponentKind::parse(&component.kind)?;
    let host = component.host_id.clone()?;
    if !kind.runs_on_host() {
        return None;
    }
    Some((host, Locator::parse(kind, &component.locator)?))
}

/// What to read for `scope`, grouped by host. A host view reads its host
/// even with no component on it, for the host's metrics.
pub(crate) fn plan(app: &App, scope: &WatchScope) -> CmdResult<Vec<HostPlan>> {
    let db = app.state.db.lock().unwrap();
    let components = match scope {
        WatchScope::App { app_id } => db.list_components(app_id),
        WatchScope::AllApps | WatchScope::Host { .. } => db.list_host_components(),
    }
    .map_err(|e| crate::state::db_err("monitoring", e))?;
    drop(db);
    let mut hosts: BTreeMap<String, Vec<(String, Locator)>> = BTreeMap::new();
    if let WatchScope::Host { host_id } = scope {
        hosts.insert(host_id.clone(), Vec::new());
    }
    for component in &components {
        let Some((host, locator)) = locator(component) else {
            continue;
        };
        if let WatchScope::Host { host_id } = scope {
            if *host_id != host {
                continue;
            }
        }
        hosts
            .entry(host)
            .or_default()
            .push((component.id.clone(), locator));
    }
    Ok(hosts
        .into_iter()
        .map(|(host_id, components)| HostPlan {
            host_id,
            components,
        })
        .collect())
}

/// Whether `host_id` can be read with no question to the user.
pub(crate) fn access(app: &App, host_id: &str) -> Access {
    if app.state.live(host_id).is_some() {
        return Access::Ready;
    }
    let host = match app.state.db.lock().unwrap().get_host(host_id) {
        Ok(host) => host,
        Err(_) => return Access::NeedsUser("The host is no longer in Hosts".into()),
    };
    if host.is_local {
        return Access::NeedsUser("This PC is shown on Home; Monitoring reads SSH hosts".into());
    }
    let Some(ssh) = host.ssh else {
        return Access::NeedsUser("The host has no SSH endpoint".into());
    };
    if ssh.fingerprint.is_none() {
        return Access::NeedsUser(
            "Connect once and trust the host key: Monitoring never asks".into(),
        );
    }
    match &ssh.auth {
        SshAuth::Password if ssh.password_ref.is_none() => Access::NeedsUser(
            "No saved password: connect once and save it, Monitoring never asks for one".into(),
        ),
        SshAuth::KeyFile { path } if ssh.passphrase_ref.is_none() => {
            match std::fs::read_to_string(path) {
                Ok(text) if is_encrypted_private_key(&text) => Access::NeedsUser(
                    "The key needs its passphrase: save it, Monitoring never asks for one".into(),
                ),
                _ => Access::Ready,
            }
        }
        SshAuth::Keychain { key_id } => {
            let kind = app.state.db.lock().unwrap().get_key(key_id).map(|k| k.kind);
            match kind {
                Ok(KeyKind::Fido2) => Access::NeedsUser(
                    "The security key would need a touch: connect the host first".into(),
                ),
                _ => Access::Ready,
            }
        }
        _ => Access::Ready,
    }
}

/// Runs `script` as `sh -c` and returns what it printed (at most
/// [`MAX_OUTPUT`]). Ends at `timeout` or when `cancel` turns true.
pub(crate) async fn run_script(
    conn: &SshConnection,
    script: &str,
    timeout: Duration,
    cancel: watch::Receiver<bool>,
) -> anyhow::Result<String> {
    let mut stdout: Vec<u8> = Vec::new();
    conn.exec_stream(
        &["sh", "-c", script],
        None,
        ExecLimits {
            timeout,
            drain: Duration::from_secs(1),
        },
        cancel,
        |event| {
            if let ExecEvent::Stdout(bytes) = event {
                let room = MAX_OUTPUT.saturating_sub(stdout.len());
                stdout.extend_from_slice(&bytes[..bytes.len().min(room)]);
            }
        },
        // The scripts only read and end by themselves: nothing to kill.
        || async {},
    )
    .await?;
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

/// The collector of the app: the database for the plan, SSH for reads.
pub(crate) struct SshCollector {
    app: Weak<App>,
}

impl SshCollector {
    pub(crate) fn new(app: &Arc<App>) -> Self {
        SshCollector {
            app: Arc::downgrade(app),
        }
    }
}

impl Collector for SshCollector {
    fn plan(&self, scope: &WatchScope) -> Vec<HostPlan> {
        let Some(app) = self.app.upgrade() else {
            return Vec::new();
        };
        match plan(&app, scope) {
            Ok(plan) => plan,
            Err(e) => {
                crate::logging::warn(&format!("monitoring plan: {}", e.message));
                Vec::new()
            }
        }
    }

    fn access(&self, host_id: &str) -> Access {
        match self.app.upgrade() {
            Some(app) => access(&app, host_id),
            None => Access::NeedsUser("The app is closing".into()),
        }
    }

    fn read(&self, host_id: &str, script: String, cancel: watch::Receiver<bool>) -> ReadFuture {
        let app = self.app.clone();
        let host_id = host_id.to_string();
        Box::pin(async move {
            let app = app
                .upgrade()
                .ok_or_else(|| ReadError::Failed("The app is closing".into()))?;
            let conn = app.state.connection(&host_id).await.map_err(read_error)?;
            let timeout = app.monitor.service.budget(&app).read_timeout;
            run_script(&conn, &script, timeout, cancel)
                .await
                .map_err(|e| read_error(to_core("monitoring read", e)))
        })
    }
}

fn read_error(e: CoreError) -> ReadError {
    if e.code == ErrorCode::Unauthenticated {
        ReadError::NeedsUser(e.message)
    } else {
        ReadError::Failed(e.message)
    }
}

/// Runs the scan of MON-IMPL-12 on `host_id`.
pub(crate) async fn scan(app: &Arc<App>, host_id: &str) -> CmdResult<String> {
    let conn = app.state.connection(host_id).await?;
    run_script(
        &conn,
        senvakara_monitor_core::scan::SCAN_SCRIPT,
        SCAN_TIMEOUT,
        watch::channel(false).1,
    )
    .await
    .map_err(|e| to_core("scan the host", e))
}
