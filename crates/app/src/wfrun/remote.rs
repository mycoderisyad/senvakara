//! Host actions over SSH (ADR-030). Per host and run: one private folder
//! `~/.cache/senvakara/run-<id>/` (0700), one sudo check. Per action: write
//! the settings as `export SV_*` lines plus the script into a new 0700 file,
//! start it in its own process group with stdin from /dev/null, stream its
//! output, and on cancel or timeout kill the whole group from a second exec.
//!
//! An action with `check.sh` is skipped when the check says nothing needs
//! doing (exit 0), applied when it says so (exit 10), and checked again after
//! `apply.sh`, which must leave it at exit 0.

mod dry;
mod node;
mod script;

#[cfg(test)]
mod tests;

pub(crate) use dry::check_node;
pub(super) use dry::verdict as dry_verdict;
pub(crate) use node::run_node;
pub(super) use node::time_limit;
pub(super) use script::{run_fixed, run_script, upload_module_files};

use super::runner::{connect_kind, Failure, StepCtx};
use super::RunCtx;
use crate::workflows::catalog;
use senvakara_adapters_ssh::sftp::{ensure_private_dir, remove};
use senvakara_adapters_ssh::{ExecEnd, ExecLimits, Secret, SshConnection};
use senvakara_storage::SshAuth;
use senvakara_workflow::{
    resolve_script, FailureKind, HostFacts, Module, ResolvedScript, Session, Workflow,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

/// Longest wait for one SFTP step (open, folder, upload, cleanup).
const SFTP_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) const SUDO: [&str; 6] = ["sudo", "-k", "-S", "-p", "", "--"];

/// One host as prepared for this run.
pub(super) struct HostRun {
    pub host_id: String,
    pub conn: Arc<SshConnection>,
    pub sftp: senvakara_adapters_ssh::SftpSession,
    pub dir: String,
    /// `Some(true)` once the sudo password was accepted on this host.
    sudo_ok: Option<bool>,
    pub name: String,
    /// Who Senvakara signs in as and how, told to scripts as `SV_SESSION_*`.
    pub session: Session,
    /// The SSH port Hosts names for the host. A guarded port move compares
    /// with it, not with the port the run's connection uses: after an
    /// earlier move that connection may still be on the old port.
    pub recorded_port: u16,
    /// What the host's facts say (ADR-035): read from the cache, or probed
    /// once by the first step that needs them.
    pub facts: Option<HostFacts>,
}

/// The lane of one host: its state in this run, prepared by the first step
/// that needs it. A step holds the lane's lock while it runs, so one host is
/// never used by two steps at once and two hosts never share state.
pub(super) type Lane = Arc<tokio::sync::Mutex<Option<HostRun>>>;

/// The hosts of one run, one lane each.
#[derive(Default)]
pub(crate) struct Hosts {
    lanes: Mutex<HashMap<String, Lane>>,
    /// Scripts uploaded so far in this run, for unique file names.
    scripts: AtomicUsize,
    /// Guarded changes so far in this run, for unique timer names. Counted
    /// over the whole run, so two Hosts entries for one machine never share
    /// a timer name either.
    guards: AtomicUsize,
}

impl Hosts {
    /// The lane of `host_id`, created empty the first time.
    pub(super) fn lane(&self, host_id: &str) -> Lane {
        self.lanes
            .lock()
            .unwrap()
            .entry(host_id.to_string())
            .or_default()
            .clone()
    }

    /// The number of the next script uploaded in this run, from 1.
    pub(super) fn next_script(&self) -> usize {
        self.scripts.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// The number of the next guarded change in this run, from 1.
    pub(super) fn next_guard(&self) -> usize {
        self.guards.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Removes each host's run folder. Best effort: a folder left behind holds
    /// only scripts, never secrets.
    pub async fn clean_up(&self, ctx: &RunCtx) {
        let lanes: Vec<Lane> = self
            .lanes
            .lock()
            .unwrap()
            .drain()
            .map(|(_, lane)| lane)
            .collect();
        for lane in lanes {
            let Some(host) = lane.lock().await.take() else {
                continue;
            };
            match tokio::time::timeout(SFTP_TIMEOUT, remove(&host.sftp, &host.dir)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => ctx.log(format!(
                    "Could not remove {} on {}: {e}",
                    host.dir, host.name
                )),
                Err(_) => ctx.log(format!(
                    "{} did not answer; {} was left behind",
                    host.name, host.dir
                )),
            }
        }
    }
}

/// The host of a lane, connected and with its run folder made on first use.
/// A lane whose connection has closed (a dropped host, or a step that was
/// refused and is tried again) starts over on a new connection from the
/// app's pool: the SFTP session, the sudo check and the facts of the old one
/// are not reused.
pub(super) async fn prepare<'a>(
    ctx: &StepCtx<'_>,
    slot: &'a mut Option<HostRun>,
    host_id: &str,
) -> Result<&'a mut HostRun, Failure> {
    if let Some(old) = slot.as_ref().filter(|h| h.conn.is_closed()) {
        ctx.log(format!(
            "The connection to {} was closed; connecting again.",
            old.name
        ));
        *slot = None;
    }
    if slot.is_none() {
        *slot = Some(open_host(ctx, host_id).await?);
    }
    Ok(slot.as_mut().expect("set just above"))
}

async fn open_host(ctx: &StepCtx<'_>, host_id: &str) -> Result<HostRun, Failure> {
    let conn = ctx
        .app
        .state
        .connection(host_id)
        .await
        .map_err(|e| Failure::new(connect_kind(e.code), e.message))?;
    let record = ctx
        .app
        .state
        .db
        .lock()
        .unwrap()
        .get_host(host_id)
        .map_err(|e| {
            let e = crate::state::db_err("host", e);
            Failure::new(FailureKind::Precondition, e.message)
        })?;
    let name = record.display_name.clone();
    let ssh = record
        .ssh
        .ok_or_else(|| Failure::new(FailureKind::Unsupported, "this host has no SSH endpoint"))?;
    let port = ctx
        .app
        .state
        .paths
        .lock()
        .unwrap()
        .get(host_id)
        .map_or(ssh.port, |p| p.port);
    let session = Session {
        user: ssh.username.clone(),
        port,
        key_login: !matches!(ssh.auth, SshAuth::Password),
    };
    // A stalled connection must fail the step, not hold the run.
    let unreachable = |message: String| Failure::new(ctx.transport_kind(), message);
    let setup = async {
        let sftp = conn
            .sftp()
            .await
            .map_err(|e| unreachable(crate::state::to_core("open SFTP", e).message))?;
        let home = sftp
            .canonicalize(".")
            .await
            .map_err(|e| unreachable(format!("find the home folder: {e}")))?;
        let dir = format!("{home}/.cache/senvakara/run-{}", ctx.run_id);
        ensure_private_dir(&sftp, &dir, 0o700)
            .await
            .map_err(|e| unreachable(crate::state::to_core("create the run folder", e).message))?;
        Ok::<_, Failure>((sftp, dir))
    };
    let (sftp, dir) = tokio::time::timeout(SFTP_TIMEOUT, setup)
        .await
        .map_err(|_| {
            unreachable(format!(
                "{name} did not answer while preparing the run folder"
            ))
        })??;
    Ok(HostRun {
        host_id: host_id.to_string(),
        conn,
        sftp,
        dir,
        sudo_ok: None,
        name,
        session,
        recorded_port: ssh.port,
        facts: None,
    })
}

pub(super) fn password_line(sudo: &Option<Secret>) -> Option<Secret> {
    sudo.as_ref()
        .map(|p| Secret::new(format!("{}\n", p.as_str())))
}

fn never_cancelled() -> watch::Receiver<bool> {
    // The sender lives in the returned receiver's channel only as long as the
    // receiver: `exec_stream` treats a closed switch as "never cancelled".
    watch::channel(false).1
}

/// Checks the sudo password once per host with a no-op. A password sudo
/// accepted is kept in the sudo cache for this host (ADR-037); one it
/// refused is dropped from it.
pub(super) async fn check_sudo(ctx: &StepCtx<'_>, host: &mut HostRun) -> Result<(), Failure> {
    if host.sudo_ok == Some(true) {
        return Ok(());
    }
    let password = ctx.sudo_for(&host.host_id);
    let line = password_line(&password).ok_or_else(|| {
        Failure::new(
            FailureKind::SudoAuth,
            format!("enter the sudo password for {}", host.name),
        )
    })?;
    let end = sudo_check(&host.conn, &line).await.map_err(|e| {
        Failure::new(
            ctx.transport_kind(),
            crate::state::to_core("check sudo", e).message,
        )
    })?;
    if end == ExecEnd::Exited(0) {
        host.sudo_ok = Some(true);
        if let Some(password) = &password {
            ctx.app.state.sudo_cache.store(&host.host_id, password);
        }
        return Ok(());
    }
    host.sudo_ok = Some(false);
    if matches!(end, ExecEnd::Exited(_)) {
        ctx.app.state.sudo_cache.forget(Some(&host.host_id));
    }
    // Only an answer from sudo says the password was refused; a check that
    // never finished says nothing about the password.
    let kind = match end {
        ExecEnd::Exited(_) => FailureKind::SudoAuth,
        _ => ctx.transport_kind(),
    };
    Err(Failure::new(
        kind,
        format!("{} did not accept the sudo password", host.name),
    ))
}

/// Runs `sudo -k -S -p '' -- true` with the password line on stdin: exit 0
/// means sudo accepted it. The same check for a run and for preflight.
pub(super) async fn sudo_check(conn: &SshConnection, line: &Secret) -> anyhow::Result<ExecEnd> {
    let mut argv: Vec<&str> = SUDO.to_vec();
    argv.push("true");
    let report = conn
        .exec_stream(
            &argv,
            Some(line.as_bytes()),
            ExecLimits {
                timeout: Duration::from_secs(20),
                drain: Duration::from_secs(2),
            },
            never_cancelled(),
            |_| {},
            || async {},
        )
        .await?;
    Ok(report.end)
}

/// Whether node `node_id` of `graph` has `file` to run: its own edit, or the
/// module's bundled file when its scripts are not the user's.
pub(super) fn has_script(graph: &Workflow, node_id: &str, module: &Module, file: &str) -> bool {
    edited(graph, node_id, file).is_some()
        || (!module.manifest.user_scripts && module.files.contains_key(file))
}

fn edited<'a>(graph: &'a Workflow, node_id: &str, file: &str) -> Option<&'a String> {
    graph
        .node(node_id)
        .and_then(|n| n.scripts.get(file))
        .filter(|s| !s.trim().is_empty())
}

/// The script node `node_id` of module `module` runs for the base `file`
/// (`apply.sh`, ...) on `host`: the variant for the host's package manager
/// when there is one, the node's edit before the bundled text (ADR-035).
/// A passed-over edit is said in the run log.
pub(super) fn resolve(
    ctx: &StepCtx<'_>,
    host: &HostRun,
    node_id: &str,
    module: &str,
    file: &str,
) -> Option<ResolvedScript> {
    let module = catalog().get(module)?;
    let empty = Default::default();
    let edits = ctx.graph.node(node_id).map_or(&empty, |n| &n.scripts);
    let pkg = host.facts.as_ref().and_then(|f| f.pkg);
    let script = resolve_script(module, edits, file, pkg)?;
    if let Some(warning) = &script.warning {
        ctx.log(format!("[{}] {warning}", ctx.title(node_id)));
    }
    Some(script)
}
