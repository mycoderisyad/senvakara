//! Uploading and running one script on a host: the launchers, the exec with its timeout,
//! cancel and kill handling, and the module's extra files. A fixed, reviewed script with
//! arguments (a node action) goes through the same exec without an upload.

use super::super::log::NodeLog;
use super::super::record::text_sha256;
use super::super::runner::{Failure, StepCtx};
use super::super::secrets::{NodeSecrets, LAUNCHER_WITH_SECRETS};
use super::super::ScriptFacts;
use super::{never_cancelled, password_line, HostRun, SFTP_TIMEOUT, SUDO};
use crate::agentbin::{self, AgentBinary};
use senvakara_adapters_ssh::sftp::{ensure_private_dir, upload_bytes};
use senvakara_adapters_ssh::{command_was_sent, ExecEnd, ExecEvent, ExecLimits, Secret};
use senvakara_workflow::{
    shell_quote, CheckedNode, FailureKind, Module, ParamValue, ResolvedScript,
};
use sha2::{Digest, Sha256};
use std::path::Path;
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

/// The module whose apply and check take the agent binary this build ships.
const AGENT_MODULE: &str = "monitoring.agent";
/// The agent binary's name in the module folder (`$SV_MODULE_DIR`).
const AGENT_FILE: &str = "senvakara-agent";
/// The agent is a few MiB: more time than a script gets.
const BINARY_TIMEOUT: Duration = Duration::from_secs(120);

/// Uploads the module's other files (`compose.yml`, ...) into a folder of
/// its own in the run folder; returns the `export SV_MODULE_DIR=` line, or
/// nothing when the module has none. It runs before any script of the step,
/// so a host that does not take the files refused the step. With
/// `binaries`, the agent module also gets the agent binary for the host's
/// machine type, checked against the hash compiled into this build (a
/// Remove needs none).
pub(in crate::wfrun) async fn upload_module_files(
    host: &HostRun,
    node: &CheckedNode,
    module: &Module,
    binaries: bool,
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
    if binaries && module.manifest.id == AGENT_MODULE {
        let binary = agent_binary(host, node)?;
        upload_agent(host, &dir, &binary).await?;
    }
    Ok(format!("export SV_MODULE_DIR={}\n", shell_quote(&dir)))
}

/// The agent binary for `host`'s machine type; refused when this build
/// ships none, or when the step names another hash than the one shipped.
pub(in crate::wfrun) fn agent_binary(
    host: &HostRun,
    node: &CheckedNode,
) -> Result<AgentBinary, Failure> {
    let refused = |message: String| Failure::new(FailureKind::Refused, message);
    let machine = host
        .facts
        .as_ref()
        .and_then(|f| f.arch.clone())
        .ok_or_else(|| refused(format!("{} did not say its machine type", host.name)))?;
    let binary = agentbin::binary_for(&machine).map_err(|e| refused(e.message))?;
    if let Some(ParamValue::Text(wanted)) = node.params.get("agent_sha256") {
        if wanted != binary.sha256 {
            return Err(refused(format!(
                "the agent SHA-256 of this step is not the one this build ships for {machine}: \
                 set the agent up again from Monitoring"
            )));
        }
    }
    Ok(binary)
}

/// Reads `binary`, checks its hash in memory and uploads exactly the bytes
/// checked to `<dir>/senvakara-agent` (0600; `apply.sh` copies, hashes
/// again and installs it).
pub(in crate::wfrun) async fn upload_agent(
    host: &HostRun,
    dir: &str,
    binary: &AgentBinary,
) -> Result<(), Failure> {
    let refused = |message: String| Failure::new(FailureKind::Refused, message);
    let (path, expected) = (binary.path.clone(), binary.sha256);
    let bytes = tokio::task::spawn_blocking(move || read_verified(&path, expected))
        .await
        .map_err(|e| refused(format!("the agent binary could not be read ({e})")))?
        .map_err(refused)?;
    let target = format!("{dir}/{AGENT_FILE}");
    tokio::time::timeout(
        BINARY_TIMEOUT,
        upload_bytes(&host.sftp, &target, &bytes, 0o600),
    )
    .await
    .map_err(|_| {
        refused(format!(
            "{} did not answer while receiving the agent",
            host.name
        ))
    })?
    .map_err(|e| refused(crate::state::to_core("upload the agent", e).message))
}

/// The bytes at `path` when they hash to `expected`. Blocking.
fn read_verified(path: &Path, expected: &str) -> Result<Vec<u8>, String> {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let bytes =
        std::fs::read(path).map_err(|e| format!("the agent binary {name} cannot be read ({e})"))?;
    let actual: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual == expected {
        Ok(bytes)
    } else {
        Err(format!(
            "the agent binary {name} is not the one this build ships \
             (SHA-256 {actual}, expected {expected}); reinstall Senvakara"
        ))
    }
}

/// Uploads and runs one script; returns its exit status. With `stdout`, its
/// standard output is also kept there (bounded). Its output goes to the
/// step's log file. The uploaded file is named after the base file
/// whichever variant runs.
#[allow(clippy::too_many_arguments)]
pub(in crate::wfrun) async fn run_script(
    ctx: &StepCtx<'_>,
    host: &mut HostRun,
    node: &CheckedNode,
    script: &ResolvedScript,
    n: usize,
    head: &str,
    title: &str,
    timeout: Duration,
    secrets: &NodeSecrets,
    stdout: Option<&mut Vec<u8>>,
) -> Result<u32, Failure> {
    let file = script.base();
    let stem = format!("{}-{n}-{}", node.id, file.trim_end_matches(".sh"));
    let path = format!("{}/{stem}.sh", host.dir);
    let pidfile = format!("{}/{stem}.pgid", host.dir);
    let text = format!("{head}{}", script.text);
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
        variant: script.variant,
        source: script.source.as_str(),
        sha256: text_sha256(&text),
    });

    let root = node.needs_root;
    let password = if root {
        password_line(&ctx.sudo_for(&host.host_id))
    } else {
        None
    };
    let mut argv: Vec<&str> = Vec::new();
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

    ctx.log(format!("[{title}] {} on {}", script.file, host.name));
    let launch = Launch {
        root,
        argv: &argv,
        stdin,
        pidfile: &pidfile,
        timeout,
    };
    exec_logged(ctx, host, launch, title, &script.file, stdout).await
}

/// Runs a fixed, reviewed script that takes its values as arguments, as
/// root: `sudo ... setsid -w bash -c <script> sv-action <pidfile> <args>`.
/// The script writes its process group to `$1` first and reads no stdin.
/// Nothing is uploaded; cancel and the time limit stop its group like any
/// script's.
pub(in crate::wfrun) async fn run_fixed(
    ctx: &StepCtx<'_>,
    host: &mut HostRun,
    node: &CheckedNode,
    label: &str,
    script: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<u32, Failure> {
    let n = ctx.ordinal;
    let pidfile = format!("{}/{}-{n}-action.pgid", host.dir, node.id);
    let mut argv: Vec<&str> = vec!["setsid", "-w", "bash", "-c", script, "sv-action", &pidfile];
    argv.extend(args);
    let title = ctx.title(&node.id);
    ctx.log(format!("[{title}] {label} on {}", host.name));
    let launch = Launch {
        root: true,
        argv: &argv,
        stdin: password_line(&ctx.sudo_for(&host.host_id)),
        pidfile: &pidfile,
        timeout,
    };
    exec_logged(ctx, host, launch, &title, label, None).await
}

/// One exec of a script on a host.
struct Launch<'a> {
    /// Under `sudo -k -S`, with the password line first on stdin.
    root: bool,
    /// Everything after `sudo ... --`.
    argv: &'a [&'a str],
    stdin: Option<Secret>,
    /// Where the script wrote its process group, for a kill.
    pidfile: &'a str,
    timeout: Duration,
}

/// Starts `launch`, logs its output to the step's log and stops its process
/// group on cancel or timeout; returns its exit status.
async fn exec_logged(
    ctx: &StepCtx<'_>,
    host: &HostRun,
    launch: Launch<'_>,
    title: &str,
    file: &str,
    mut stdout: Option<&mut Vec<u8>>,
) -> Result<u32, Failure> {
    let mut argv: Vec<&str> = Vec::new();
    if launch.root {
        argv.extend(SUDO);
    }
    argv.extend(launch.argv);
    let stdin = launch.stdin;
    let timeout = launch.timeout;
    let log_dir = ctx.app.paths.data_dir.join("runs").join(&ctx.run_id);
    let mut log = NodeLog::new(&log_dir, ctx.ordinal, title, ctx.masks(), |line| {
        ctx.log(line)
    });
    let conn = host.conn.clone();
    let root = launch.root;
    let kill_pw = if root {
        password_line(&ctx.sudo_for(&host.host_id))
    } else {
        None
    };
    let kill_pidfile = launch.pidfile.to_string();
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
                    ctx.capture_stdout(&b);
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
            // Once the exec request went out the script may be running:
            // that failure is Lost, never a Refused that is tried again
            // (ADR-036, amended 2026-12-04).
            if command_was_sent(&e) {
                ctx.mark_started();
            }
            Failure::new(
                ctx.transport_kind(),
                crate::state::to_core("start the script", e).message,
            )
        })?;
    ctx.mark_started();
    ctx.capture_end();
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
