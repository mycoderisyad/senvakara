//! Anti-lockout for guarded modules (plan WF §4, ADR-031): SSH hardening and
//! the firewall. Before `apply.sh` the host gets a systemd timer that runs the
//! module's `rollback.sh` after a few minutes. Senvakara stops that timer only
//! after it signed in again on a new connection (on the new port when the
//! port moved) and ran the disarm through it. If it cannot sign in, the host
//! restores its own previous settings; if the apply or its check fails while
//! the old session still works, the rollback runs at once.
//!
//! The three root scripts below are fixed, reviewed text; only the unit name
//! (checked here and again in the script) and a path are passed as arguments.

use super::remote::{password_line, HostRun};
use super::runner::{Failure, StepCtx};
use senvakara_adapters_ssh::{ExecEnd, ExecEvent, ExecLimits, Secret, SshConnection};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::FailureKind;
use std::time::Duration;
use tokio::sync::watch;

/// Root folder of guard state on the host; one folder per armed change.
const GUARD_ROOT: &str = "/var/lib/senvakara/guard";

/// Schedules the rollback. `$1` unit, `$2` seconds, `$3` the uploaded
/// rollback script. The timer runs `run.sh`, which leaves an empty
/// `<unit>.ran` marker (so the disarm can tell "stopped in time" from
/// "already undone"), restores, and removes the backup folder. Markers older
/// than a day are swept here.
const ARM: &str = r#"set -eu
unit=$1 secs=$2 src=$3
case $unit in sv-guard-*) ;; *) echo "bad unit name" >&2; exit 2 ;; esac
case $unit in *[!a-z0-9-]*) echo "bad unit name" >&2; exit 2 ;; esac
case $secs in '' | *[!0-9]*) echo "bad delay" >&2; exit 2 ;; esac
command -v systemd-run >/dev/null || { echo "systemd-run is missing" >&2; exit 3; }
dir=/var/lib/senvakara/guard/$unit
install -d -m 0700 /var/lib/senvakara /var/lib/senvakara/guard "$dir"
find /var/lib/senvakara/guard -maxdepth 1 -name 'sv-guard-*.ran' -mtime +1 -delete
install -m 0700 "$src" "$dir/rollback.sh"
printf '#!/bin/bash\ntouch %s.ran\n/bin/bash %s/rollback.sh\nrm -rf -- %s\n' "$dir" "$dir" "$dir" >"$dir/run.sh"
chmod 0700 "$dir/run.sh"
systemd-run --quiet --unit="$unit" --on-active="${secs}s" --timer-property=AccuracySec=1s /bin/bash "$dir/run.sh"
"#;

/// Stops the timer and forgets the backup. Exit 5: the rollback already ran.
const DISARM: &str = r#"set -u
unit=$1
case $unit in sv-guard-*) ;; *) echo "bad unit name" >&2; exit 2 ;; esac
case $unit in *[!a-z0-9-]*) echo "bad unit name" >&2; exit 2 ;; esac
dir=/var/lib/senvakara/guard/$unit
systemctl stop "$unit.timer" 2>/dev/null || true
if [ -e "$dir.ran" ]; then
  rm -f -- "$dir.ran"
  echo "the rollback already ran" >&2
  exit 5
fi
rm -rf -- "$dir"
"#;

/// Undoes the change now, through the session that still works. Exit 5: the
/// timer's rollback had run already, while the change was being made.
const UNDO: &str = r#"set -u
unit=$1
case $unit in sv-guard-*) ;; *) echo "bad unit name" >&2; exit 2 ;; esac
case $unit in *[!a-z0-9-]*) echo "bad unit name" >&2; exit 2 ;; esac
dir=/var/lib/senvakara/guard/$unit
systemctl stop "$unit.timer" 2>/dev/null || true
ran=0
if [ -e "$dir.ran" ]; then
  ran=1
elif [ -f "$dir/run.sh" ]; then
  /bin/bash "$dir/run.sh"
fi
rm -f -- "$dir.ran"
rm -rf -- "$dir"
if [ "$ran" = 1 ]; then
  echo "the rollback had already run" >&2
  exit 5
fi
"#;

/// How an undo through the old session went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Undo {
    /// The previous settings are back.
    Done,
    /// The timer's rollback had run already, before the apply ended.
    AlreadyRan,
    /// It could not be told; the timer stays as the fallback.
    Unknown,
}

/// How confirming a guarded change ended when signing in again worked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Disarmed {
    /// The rollback is cancelled; the change stays.
    Cancelled,
    /// The rollback had run already: it may have started while the change
    /// was still being made, so the host's state is not known.
    AlreadyRan,
}

/// A scheduled rollback on one host.
pub(super) struct Armed {
    pub unit: String,
    pub secs: u32,
}

/// The systemd unit of the `n`th guarded change of a run: lowercase letters,
/// digits and dashes only, short enough for any unit name limit.
pub(super) fn unit_name(run_id: &str, n: usize) -> String {
    let id: String = run_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .take(20)
        .collect();
    format!("sv-guard-{id}-{n}")
}

/// Where `apply.sh` keeps its backup for `unit` (`SV_GUARD_DIR`).
pub(super) fn guard_dir(unit: &str) -> String {
    format!("{GUARD_ROOT}/{unit}")
}

fn never_cancelled() -> watch::Receiver<bool> {
    watch::channel(false).1
}

/// Runs one of the fixed scripts above as root; returns its exit status and
/// what it printed on stderr (for the message). A host that cannot be reached
/// fails as `unreachable`.
async fn root_script(
    conn: &SshConnection,
    sudo: &Option<Secret>,
    script: &str,
    args: &[&str],
    unreachable: FailureKind,
) -> Result<(u32, String), Failure> {
    let line = password_line(sudo).ok_or_else(|| {
        Failure::new(
            FailureKind::SudoAuth,
            "enter the sudo password for this run",
        )
    })?;
    let mut argv: Vec<&str> = vec!["sudo", "-k", "-S", "-p", "", "--", "bash", "-c", script];
    argv.push("sv-guard");
    argv.extend(args);
    let mut stderr = Vec::new();
    let report = conn
        .exec_stream(
            &argv,
            Some(line.as_bytes()),
            ExecLimits {
                timeout: Duration::from_secs(60),
                drain: Duration::from_secs(2),
            },
            never_cancelled(),
            |event| {
                if let ExecEvent::Stderr(b) = event {
                    if stderr.len() < 4096 {
                        stderr.extend_from_slice(&b);
                    }
                }
            },
            || async {},
        )
        .await
        .map_err(|e| {
            Failure::new(
                unreachable,
                crate::state::to_core("run a guard step", e).message,
            )
        })?;
    let text = String::from_utf8_lossy(&stderr).trim().to_string();
    match report.end {
        ExecEnd::Exited(code) => Ok((code, text)),
        _ => Err(Failure::new(
            unreachable,
            "the host stopped answering during a guard step",
        )),
    }
}

/// Uploads the rollback script (with the same settings as the apply) and
/// schedules it. Nothing is applied when this fails.
pub(super) async fn arm(
    ctx: &StepCtx<'_>,
    host: &HostRun,
    unit: String,
    secs: u32,
    rollback: &str,
) -> Result<Armed, Failure> {
    let path = format!("{}/{unit}-rollback.sh", host.dir);
    tokio::time::timeout(
        Duration::from_secs(30),
        senvakara_adapters_ssh::sftp::upload_bytes(&host.sftp, &path, rollback.as_bytes(), 0o700),
    )
    .await
    .map_err(|_| {
        Failure::new(
            ctx.transport_kind(),
            "the host did not answer while receiving rollback.sh",
        )
    })?
    .map_err(|e| {
        Failure::new(
            ctx.transport_kind(),
            crate::state::to_core("upload the rollback script", e).message,
        )
    })?;
    let secs_text = secs.to_string();
    let args: [&str; 3] = [&unit, &secs_text, &path];
    let (code, why) = root_script(
        &host.conn,
        &ctx.sudo_for(&host.host_id),
        ARM,
        &args,
        ctx.transport_kind(),
    )
    .await?;
    if code != 0 {
        // Nothing changed: the step must not go on without its safety net.
        return Err(Failure::new(
            FailureKind::Precondition,
            format!("the safety rollback could not be scheduled, so nothing was changed ({why})"),
        ));
    }
    ctx.log(format!(
        "Safety net: {} undoes this change in {secs} s unless Senvakara signs in again.",
        host.name
    ));
    Ok(Armed { unit, secs })
}

/// The apply or its check failed while the old session still works: undo
/// at once instead of waiting for the timer. Best effort; the timer is the
/// fallback. Says when the timer's rollback had run already.
pub(super) async fn undo_now(ctx: &StepCtx<'_>, host: &HostRun, armed: &Armed) -> Undo {
    let unreachable = ctx.transport_kind();
    match root_script(
        &host.conn,
        &ctx.sudo_for(&host.host_id),
        UNDO,
        &[&armed.unit],
        unreachable,
    )
    .await
    {
        Ok((0, _)) => {
            ctx.log(format!("The previous settings on {} are back.", host.name));
            Undo::Done
        }
        Ok((5, _)) => Undo::AlreadyRan,
        _ => {
            ctx.log(format!(
                "Could not undo the change right away; {} undoes it by itself within {} s.",
                host.name, armed.secs
            ));
            Undo::Unknown
        }
    }
}

/// The sentence for a rollback that ran before the change was confirmed
/// (ADR-031, amended 2026-12-04). It is never reported as a clean restore:
/// the timer may have fired while the change was still being made.
pub(super) fn fired_message(host: &str) -> String {
    format!(
        "The safety rollback on {host} ran while the change was still being applied, before Senvakara could confirm it, so the host may be left half changed: check its state before running this again."
    )
}

/// Signs in again on a new connection (on `port` when the SSH port moved)
/// and stops the rollback through it. Fails, leaving the rollback to run,
/// when the new sign-in does not work. After a port move the new connection
/// becomes the app's pooled one, so the next use of the host is on the new
/// port (finding of 2026-12-04).
pub(super) async fn prove_and_disarm(
    ctx: &StepCtx<'_>,
    host_id: &str,
    host: &HostRun,
    armed: &Armed,
    port: Option<u16>,
) -> Result<Disarmed, Failure> {
    let where_ = port.map(|p| format!(" on port {p}")).unwrap_or_default();
    ctx.log(format!(
        "Signing in to {}{where_} again to confirm the change...",
        host.name
    ));
    let fresh = tokio::time::timeout(
        Duration::from_secs(45),
        ctx.app.state.connect_fresh(host_id, port),
    )
    .await
    .map_err(|_| CoreError::new(ErrorCode::Timeout, "no answer"))
    .and_then(|r| r);
    let fresh = match fresh {
        Ok(conn) => conn,
        Err(e) => {
            // The change is on the host and its own rollback is due: what
            // the host ends up with is not known from here.
            return Err(Failure::new(
                FailureKind::Lost,
                format!(
                    "Senvakara could not sign in to {}{where_} again after the change ({}). The host restores its previous settings by itself within {} s; run Preview again after that.",
                    host.name, e.message, armed.secs
                ),
            ));
        }
    };
    // A script of the step ran already, so an unreachable host is Lost.
    let unreachable = ctx.transport_kind();
    let result = root_script(
        &fresh,
        &ctx.sudo_for(&host.host_id),
        DISARM,
        &[&armed.unit],
        unreachable,
    )
    .await;
    match (port, &result) {
        (Some(port), Ok((0, _))) => ctx.app.state.replace_connection(host_id, fresh, port),
        _ => {
            let _ = fresh.close().await;
        }
    }
    let (code, why) = match result {
        Ok(done) => done,
        // Signing in worked; the old session can stop the timer as well.
        Err(_) => {
            root_script(
                &host.conn,
                &ctx.sudo_for(&host.host_id),
                DISARM,
                &[&armed.unit],
                unreachable,
            )
            .await?
        }
    };
    match code {
        0 => {
            ctx.log(format!("Signed in again; the safety rollback on {} is cancelled.", host.name));
            Ok(Disarmed::Cancelled)
        }
        5 => Ok(Disarmed::AlreadyRan),
        _ => Err(Failure::exit(
            code,
            format!("the safety rollback could not be cancelled ({why}); {} undoes the change within {} s", host.name, armed.secs),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_names_are_safe_for_systemd_and_the_scripts() {
        let name = unit_name("run-3F2a_9b/../x;rm -rf ~ 0123456789abcdef", 12);
        assert_eq!(name, "sv-guard-run3f2a9bxrmrf012345-12");
        assert!(name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
        assert_eq!(guard_dir(&name), format!("/var/lib/senvakara/guard/{name}"));
    }

    #[test]
    fn the_guard_scripts_check_the_unit_name_themselves() {
        for script in [ARM, DISARM, UNDO] {
            assert!(script.contains("case $unit in *[!a-z0-9-]*)"));
            assert!(script.contains("case $unit in sv-guard-*)"));
        }
        // The timer marks that it ran before restoring anything.
        assert!(ARM.contains("touch %s.ran"));
    }

    #[test]
    fn a_rollback_that_already_ran_is_told_apart_and_never_called_a_restore() {
        // Both the disarm and the undo say so with exit 5.
        for script in [DISARM, UNDO] {
            assert!(script.contains("exit 5"), "{script}");
        }
        let text = fired_message("web-1");
        assert!(text.contains("ran while the change was still being applied"));
        assert!(text.contains("check its state"));
        assert!(!text.contains("restored"));
    }
}
