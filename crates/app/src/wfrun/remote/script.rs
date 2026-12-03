//! Uploading and running one script on a host: the launchers, the exec with its timeout,
//! cancel and kill handling, and the module's extra files.

use super::super::log::NodeLog;
use super::super::record::text_sha256;
use super::super::runner::{Failure, StepCtx};
use super::super::secrets::{NodeSecrets, LAUNCHER_WITH_SECRETS};
use super::super::ScriptFacts;
use super::{never_cancelled, password_line, HostRun, SFTP_TIMEOUT, SUDO};
use senvakara_adapters_ssh::sftp::{ensure_private_dir, upload_bytes};
use senvakara_adapters_ssh::{ExecEnd, ExecEvent, ExecLimits, Secret};
use senvakara_workflow::{shell_quote, CheckedNode, FailureKind, Module};
use std::time::Duration;

/// Starts the script in a new session (its pid is the process group), writes
/// that group to the pidfile, and runs the script with stdin from /dev/null,
/// so whatever sudo did not read (the password, when it asked for none)
/// never reaches the script. `$1` pidfile, `$2` script. Reviewed text, not
/// built from input (ADR-030).
const LAUNCHER: &str = r#"echo $$ > "$1" || exit 97; exec bash -euo pipefail "$2" </dev/null"#;

/// Ends a run's process group: TERM, up to 3 s, then KILL. Refuses a pgid
/// that is not a plain number > 1 (`kill -- -1` would reach every process).
const KILL_GROUP: &str = r#"pg=$(cat -- "$1" 2>/dev/null)
case $pg in ''|*[!0-9]*) echo "no process group" >&2; exit 2;; esac
[ "$pg" -gt 1 ] || { echo "bad process group" >&2; exit 2; }
kill -TERM -- "-$pg" 2>/dev/null || exit 0
for i in $(seq 1 30); do
  kill -0 -- "-$pg" 2>/dev/null || exit 0
  sleep 0.1
done
kill -KILL -- "-$pg" 2>/dev/null || true
"#;

/// Output is still collected this long after a stop.
const DRAIN: Duration = Duration::from_secs(10);
/// Standard output kept when a caller wants it (`key.sh`); the log has all.
const MAX_CAPTURE: usize = 64 * 1024;

/// Uploads the module's other files (`compose.yml`, ...) into a folder of
/// its own in the run folder; returns the `export SV_MODULE_DIR=` line, or
/// nothing when the module has none. It runs before any script of the step,
/// so a host that does not take the files refused the step.
pub(in crate::wfrun) async fn upload_module_files(
    host: &HostRun,
    node: &CheckedNode,
    module: &Module,
) -> Result<String, Failure> {
    let refused = |message: String| Failure::new(FailureKind::Refused, message);
    let files: Vec<(&str, &str)> = module.extra_files().collect();
    if files.is_empty() {
        return Ok(String::new());
    }
    let dir = format!("{}/{}-files", host.dir, node.id);
    let upload = async {
        ensure_private_dir(&host.sftp, &dir, 0o700)
            .await
            .map_err(|e| refused(crate::state::to_core("create the module folder", e).message))?;
        for (name, text) in &files {
            let path = format!("{dir}/{name}");
            upload_bytes(&host.sftp, &path, text.as_bytes(), 0o600)
                .await
                .map_err(|e| refused(crate::state::to_core("upload a module file", e).message))?;
        }
        Ok::<_, Failure>(())
    };
    tokio::time::timeout(SFTP_TIMEOUT, upload)
        .await
        .map_err(|_| {
            refused(format!(
                "{} did not answer while receiving the module files",
                host.name
            ))
        })??;
    Ok(format!("export SV_MODULE_DIR={}\n", shell_quote(&dir)))
}

/// Uploads and runs one script; returns its exit status. With `stdout`, its
/// standard output is also kept there (bounded). Its output goes to the
/// step's log file.
#[allow(clippy::too_many_arguments)]
pub(in crate::wfrun) async fn run_script(
    ctx: &StepCtx<'_>,
    host: &mut HostRun,
    node: &CheckedNode,
    file: &str,
    n: usize,
    head: &str,
    body: &str,
    title: &str,
    timeout: Duration,
    secrets: &NodeSecrets,
    mut stdout: Option<&mut Vec<u8>>,
) -> Result<u32, Failure> {
    let stem = format!("{}-{n}-{}", node.id, file.trim_end_matches(".sh"));
    let path = format!("{}/{stem}.sh", host.dir);
    let pidfile = format!("{}/{stem}.pgid", host.dir);
    let text = format!("{head}{body}");
    tokio::time::timeout(
        SFTP_TIMEOUT,
        upload_bytes(&host.sftp, &path, text.as_bytes(), 0o700),
    )
    .await
    .map_err(|_| {
        Failure::new(
            ctx.transport_kind(),
            format!("{} did not answer while receiving {file}", host.name),
        )
    })?
    .map_err(|e| {
        Failure::new(
            ctx.transport_kind(),
            crate::state::to_core("upload the script", e).message,
        )
    })?;
    ctx.note_script(ScriptFacts {
        file: file.to_string(),
        source: super::script_source(ctx, &node.id, file),
        sha256: text_sha256(&text),
    });

    let mut argv: Vec<&str> = Vec::new();
    if node.needs_root {
        argv.extend(SUDO);
    }
    let password = if node.needs_root {
        password_line(&ctx.sudo)
    } else {
        None
    };
    let stdin = match &secrets.block {
        // The block follows the password line, which sudo reads first.
        Some(block) => {
            argv.extend([
                "setsid",
                "-w",
                "bash",
                "-c",
                LAUNCHER_WITH_SECRETS,
                "sv-run",
                &pidfile,
                &path,
                &secrets.nonce,
            ]);
            let pw = password.as_ref().map_or("", |p| p.as_str());
            Some(Secret::new(format!("{pw}{}", block.as_str())))
        }
        None => {
            argv.extend([
                "setsid", "-w", "bash", "-c", LAUNCHER, "sv-run", &pidfile, &path,
            ]);
            password
        }
    };

    ctx.log(format!("[{title}] {file} on {}", host.name));
    let log_dir = ctx.app.paths.data_dir.join("runs").join(&ctx.run_id);
    let mut log = NodeLog::new(&log_dir, ctx.ordinal, title, ctx.masks(), |line| {
        ctx.log(line)
    });
    let conn = host.conn.clone();
    let kill_pw = if node.needs_root {
        password_line(&ctx.sudo)
    } else {
        None
    };
    let root = node.needs_root;
    let kill_pidfile = pidfile.clone();
    let report = host
        .conn
        .exec_stream(
            &argv,
            stdin.as_ref().map(|s| s.as_bytes()),
            ExecLimits {
                timeout,
                drain: DRAIN,
            },
            ctx.cancel_rx.clone(),
            |event| match event {
                ExecEvent::Stdout(b) => {
                    if let Some(out) = stdout.as_deref_mut().filter(|o| o.len() < MAX_CAPTURE) {
                        out.extend_from_slice(&b);
                    }
                    log.push(false, &b)
                }
                ExecEvent::Stderr(b) => log.push(true, &b),
            },
            move || async move {
                let mut argv: Vec<&str> = Vec::new();
                if root {
                    argv.extend(SUDO);
                }
                argv.extend(["bash", "-c", KILL_GROUP, "sv-kill", &kill_pidfile]);
                let _ = conn
                    .exec_stream(
                        &argv,
                        kill_pw.as_ref().map(|s| s.as_bytes()),
                        ExecLimits {
                            timeout: Duration::from_secs(15),
                            drain: Duration::from_secs(2),
                        },
                        never_cancelled(),
                        |_| {},
                        || async {},
                    )
                    .await;
            },
        )
        .await
        .map_err(|e| {
            Failure::new(
                ctx.transport_kind(),
                crate::state::to_core("start the script", e).message,
            )
        })?;
    ctx.mark_started();
    log.finish();
    script_end(report.end, file, timeout, &host.name)
}

/// The exit status of a script that ended with `end`, or why it failed.
fn script_end(end: ExecEnd, file: &str, timeout: Duration, host: &str) -> Result<u32, Failure> {
    match end {
        ExecEnd::Exited(code) => Ok(code),
        ExecEnd::Signalled(signal) => Err(Failure::new(
            FailureKind::Exit,
            format!("{file} was stopped by signal {signal}"),
        )),
        ExecEnd::TimedOut => Err(Failure::new(
            FailureKind::Timeout,
            format!("{file} took longer than {} s and was stopped", timeout.as_secs()),
        )),
        ExecEnd::Cancelled => Err(Failure::new(FailureKind::Cancelled, "cancelled by user")),
        ExecEnd::Lost => Err(Failure::new(
            FailureKind::Lost,
            format!(
                "the connection to {host} was lost during {file}; what happened on the host is unknown, so it is not retried"
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_a_script_ended_maps_to_a_failure_kind() {
        let end = |e| script_end(e, "apply.sh", Duration::from_secs(900), "web-1");
        assert_eq!(end(ExecEnd::Exited(10)), Ok(10));
        let kind = |e| end(e).unwrap_err().kind;
        assert_eq!(kind(ExecEnd::Signalled("KILL".into())), FailureKind::Exit);
        assert_eq!(kind(ExecEnd::TimedOut), FailureKind::Timeout);
        assert_eq!(kind(ExecEnd::Cancelled), FailureKind::Cancelled);
        assert_eq!(kind(ExecEnd::Lost), FailureKind::Lost);
        let lost = end(ExecEnd::Lost).unwrap_err().message;
        assert!(
            lost.contains("web-1") && lost.contains("not retried"),
            "{lost}"
        );
        let late = end(ExecEnd::TimedOut).unwrap_err().message;
        assert_eq!(late, "apply.sh took longer than 900 s and was stopped");
    }
}
