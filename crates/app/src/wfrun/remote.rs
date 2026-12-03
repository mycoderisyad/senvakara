//! Host actions over SSH (ADR-030). Per host and run: one private folder
//! `~/.cache/senvakara/run-<id>/` (0700), one sudo check. Per action: write
//! the settings as `export SV_*` lines plus the script into a new 0700 file,
//! start it in its own process group with stdin from /dev/null, stream its
//! output, and on cancel or timeout kill the whole group from a second exec.
//!
//! An action with `check.sh` is skipped when the check says nothing needs
//! doing (exit 0), applied when it says so (exit 10), and checked again after
//! `apply.sh`, which must leave it at exit 0.

mod node;
mod script;

pub(crate) use node::run_node;
pub(super) use script::{run_script, upload_module_files};

use super::RunCtx;
use crate::state::CmdResult;
use crate::workflows::catalog;
use senvakara_adapters_ssh::sftp::{ensure_private_dir, remove};
use senvakara_adapters_ssh::{ExecEnd, ExecLimits, Secret, SshConnection};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_storage::SshAuth;
use senvakara_workflow::Session;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// Longest wait for one SFTP step (open, folder, upload, cleanup).
const SFTP_TIMEOUT: Duration = Duration::from_secs(30);

const SUDO: [&str; 6] = ["sudo", "-k", "-S", "-p", "", "--"];

/// One host as prepared for this run.
pub(super) struct HostRun {
    pub conn: Arc<SshConnection>,
    pub sftp: senvakara_adapters_ssh::SftpSession,
    pub dir: String,
    /// `Some(true)` once the sudo password was accepted on this host.
    sudo_ok: Option<bool>,
    pub name: String,
    /// Who Senvakara signs in as and how, told to scripts as `SV_SESSION_*`.
    pub session: Session,
    /// `/etc/os-release` `ID` and `VERSION_ID`, read once when a module
    /// limits the systems it runs on (ADR-029).
    pub os: Option<(String, String)>,
}

#[derive(Default)]
pub(crate) struct Hosts {
    pub(super) by_id: HashMap<String, HostRun>,
    /// Scripts uploaded so far in this run, for unique file names.
    pub(super) scripts: usize,
    /// Guarded changes so far in this run, for unique timer names.
    guards: usize,
}

impl Hosts {
    /// Removes each host's run folder. Best effort: a folder left behind holds
    /// only scripts, never secrets.
    pub async fn clean_up(&mut self, ctx: &RunCtx) {
        for host in self.by_id.values() {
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
        self.by_id.clear();
    }
}

pub(super) fn err(code: ErrorCode, message: impl Into<String>) -> CoreError {
    CoreError::new(code, message)
}

pub(super) async fn prepare<'a>(
    ctx: &RunCtx,
    by_id: &'a mut HashMap<String, HostRun>,
    host_id: &str,
) -> CmdResult<&'a mut HostRun> {
    if !by_id.contains_key(host_id) {
        let conn = ctx.app.state.connection(host_id).await?;
        let record = ctx
            .app
            .state
            .db
            .lock()
            .unwrap()
            .get_host(host_id)
            .map_err(|e| crate::state::db_err("host", e))?;
        let name = record.display_name.clone();
        let ssh = record.ssh.ok_or_else(|| {
            err(
                ErrorCode::UnsupportedCapability,
                "this host has no SSH endpoint",
            )
        })?;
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
        let setup = async {
            let sftp = conn
                .sftp()
                .await
                .map_err(|e| crate::state::to_core("open SFTP", e))?;
            let home = sftp.canonicalize(".").await.map_err(|e| {
                err(
                    ErrorCode::InternalError,
                    format!("find the home folder: {e}"),
                )
            })?;
            let dir = format!("{home}/.cache/senvakara/run-{}", ctx.run_id);
            ensure_private_dir(&sftp, &dir, 0o700)
                .await
                .map_err(|e| crate::state::to_core("create the run folder", e))?;
            CmdResult::Ok((sftp, dir))
        };
        let (sftp, dir) = tokio::time::timeout(SFTP_TIMEOUT, setup)
            .await
            .map_err(|_| {
                err(
                    ErrorCode::Timeout,
                    format!("{name} did not answer while preparing the run folder"),
                )
            })??;
        by_id.insert(
            host_id.to_string(),
            HostRun {
                conn,
                sftp,
                dir,
                sudo_ok: None,
                name,
                session,
                os: None,
            },
        );
    }
    Ok(by_id.get_mut(host_id).expect("just inserted"))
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

/// Checks the sudo password once per host with a no-op.
pub(super) async fn check_sudo(ctx: &RunCtx, host: &mut HostRun) -> CmdResult<()> {
    if host.sudo_ok == Some(true) {
        return Ok(());
    }
    let line = password_line(&ctx.sudo).ok_or_else(|| {
        err(
            ErrorCode::Unauthorized,
            "enter the sudo password for this run",
        )
    })?;
    let mut argv: Vec<&str> = SUDO.to_vec();
    argv.push("true");
    let report = host
        .conn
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
        .await
        .map_err(|e| crate::state::to_core("check sudo", e))?;
    if report.end == ExecEnd::Exited(0) {
        host.sudo_ok = Some(true);
        Ok(())
    } else {
        host.sudo_ok = Some(false);
        Err(err(
            ErrorCode::Unauthorized,
            format!("{} did not accept the sudo password", host.name),
        ))
    }
}

/// The text of one script file: the node's edit, else the bundled file.
pub(super) fn script_text(node_id: &str, ctx: &RunCtx, module: &str, file: &str) -> Option<String> {
    let edited = ctx
        .graph
        .node(node_id)
        .and_then(|n| n.scripts.get(file))
        .filter(|s| !s.trim().is_empty())
        .cloned();
    edited.or_else(|| {
        catalog()
            .get(module)
            .and_then(|m| m.files.get(file))
            .cloned()
    })
}
