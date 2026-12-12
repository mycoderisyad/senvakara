//! The flow of one SSH step: check, apply, check again, then the health look, with the
//! guard armed around a change that can cut the connection.

use super::super::guard::{self, Armed, Disarmed, Undo};
use super::super::host::{check_os, follow_port, moved_port};
use super::super::runner::{FailAs, Failure, StepCtx, StepResult};
use super::super::secrets as node_secrets;
use super::super::Outcome;
use super::script::{run_script, upload_module_files};
use super::{check_sudo, prepare, resolve, Hosts};
use crate::workflows::catalog;
use senvakara_workflow::{
    host_exports, input_exports, preamble, session_exports, without_secrets, Binding, CheckedNode,
    FailureKind, HealthState, AFTER_APPLY_WAIT_SECS,
};
use std::collections::BTreeMap;
use std::time::Duration;

/// Exit status of `check.sh` meaning "something needs doing".
const CHECK_NEEDS_APPLY: u32 = 10;

fn precondition(message: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Precondition, message)
}

/// The time limit of each script of `node`: its own when it set one, else
/// its module's.
pub(in crate::wfrun) fn time_limit(node: &CheckedNode, module_secs: u32) -> Duration {
    Duration::from_secs(node.timeout_secs.unwrap_or(module_secs).into())
}

pub(crate) async fn run_node(ctx: &StepCtx<'_>, hosts: &Hosts, node: &CheckedNode) -> StepResult {
    let Binding::Host { host_id } = &node.target else {
        return Err(precondition("this step runs on an SSH host"));
    };
    let module = catalog()
        .get(&node.module)
        .ok_or_else(|| precondition("this step's module is unknown"))?;
    // Inputs are read before anything reaches the host: a missing one stops
    // the step here (WF-PROD-34).
    let inputs = super::super::outputs::resolve_inputs(ctx, node)?;
    let inputs = input_exports(&inputs).map_err(precondition)?;
    // Secrets go to the launcher on stdin, never into the script file. Every
    // way reading them fails (gone from Credential Manager, no store) needs
    // the user before the step can run.
    let secrets = node_secrets::resolve(ctx, node)
        .await
        .fail_as(FailureKind::Precondition)?;
    let settings =
        preamble(&without_secrets(&node.params), &BTreeMap::new()).map_err(precondition)?;
    let source =
        super::super::source::source_head(&ctx.graph, node).fail_as(FailureKind::Precondition)?;
    let timeout = time_limit(node, module.manifest.timeout_secs);

    let lane = hosts.lane(host_id);
    let mut slot = lane.lock().await;
    let host = prepare(ctx, &mut slot, host_id).await?;
    check_os(ctx, host, module).await?;
    if module.is_monitor() {
        return super::super::health::monitor_step(ctx, host, node, &ctx.title(&node.id)).await;
    }
    let apply = resolve(ctx, host, &node.id, &node.module, "apply.sh")
        .ok_or_else(|| precondition("this step has no apply script"))?;
    let check = resolve(ctx, host, &node.id, &node.module, "check.sh");
    if node.needs_root {
        check_sudo(ctx, host).await?;
    }
    let module_dir = upload_module_files(host, node, module, true).await?;
    let guard = module.manifest.guard.clone();
    let unit = guard
        .as_ref()
        .map(|_| guard::unit_name(&ctx.run_id, hosts.next_guard()));
    let head = format!(
        "{settings}{inputs}{source}{}{}{module_dir}",
        session_exports(
            &host.session,
            unit.as_deref().map(guard::guard_dir).as_deref()
        ),
        host_exports(host.facts.as_ref()),
    );
    let title = ctx.title(&node.id);

    let key = resolve(ctx, host, &node.id, &node.module, "key.sh");
    if let (Some(key), Some(_)) = (key, &module.manifest.source) {
        let n = hosts.next_script();
        super::super::source::register_deploy_key(
            ctx, host, node, n, &head, &key, &title, timeout, &secrets,
        )
        .await?;
    }

    if let Some(check) = &check {
        let n = hosts.next_script();
        let code = run_script(
            ctx, host, node, check, n, &head, &title, timeout, &secrets, None,
        );
        match code.await? {
            0 => {
                return Ok(Outcome {
                    detail: "already up to date".into(),
                    changed: Some(false),
                    exit_code: Some(0),
                    verdict: None,
                })
            }
            CHECK_NEEDS_APPLY => {}
            code => {
                return Err(Failure::exit(
                    code,
                    format!("check.sh failed with exit status {code}"),
                ))
            }
        }
    }

    // Guarded, in two phases (ADR-031, amended 2026-12-04): prepare.sh does
    // the slow, harmless part (packages) first, so the safety window starts
    // when the risky change starts, and apply.sh gets the guard's own short
    // limit, well inside the window.
    let mut apply_limit = timeout;
    if let Some(g) = &guard {
        if let Some(prepare) = resolve(ctx, host, &node.id, &node.module, "prepare.sh") {
            let n = hosts.next_script();
            let code = run_script(
                ctx, host, node, &prepare, n, &head, &title, timeout, &secrets, None,
            )
            .await?;
            if code != 0 {
                return Err(Failure::exit(
                    code,
                    format!("prepare.sh failed with exit status {code}; nothing was changed under the guard"),
                ));
            }
        }
        apply_limit = timeout.min(Duration::from_secs(g.apply_secs.into()));
    }

    // Guarded: schedule the rollback before anything changes (plan WF §4).
    let armed: Option<Armed> = match (&guard, unit) {
        (Some(g), Some(unit)) => {
            let rollback = resolve(ctx, host, &node.id, &node.module, "rollback.sh")
                .ok_or_else(|| precondition("this step has no rollback script"))?;
            let text = format!("{head}{}", rollback.text);
            Some(guard::arm(ctx, host, unit, g.rollback_secs, &text).await?)
        }
        _ => None,
    };

    let mut applied = async {
        let n = hosts.next_script();
        let code = run_script(
            ctx,
            host,
            node,
            &apply,
            n,
            &head,
            &title,
            apply_limit,
            &secrets,
            None,
        )
        .await?;
        if code != 0 {
            return Err(Failure::exit(
                code,
                format!("apply.sh failed with exit status {code}"),
            ));
        }
        if let Some(check) = &check {
            let n = hosts.next_script();
            let code = run_script(
                ctx, host, node, check, n, &head, &title, timeout, &secrets, None,
            )
            .await?;
            if code != 0 {
                return Err(Failure::exit(
                    code,
                    format!(
                        "apply.sh finished but check.sh still reports work to do (exit {code})"
                    ),
                ));
            }
        }
        Ok(())
    }
    .await;

    if let Some(armed) = &armed {
        let fired = if applied.is_err() {
            guard::undo_now(ctx, host, armed).await == Undo::AlreadyRan
        } else {
            let port = moved_port(node, guard.as_ref(), host.recorded_port);
            match guard::prove_and_disarm(ctx, host_id, host, armed, port).await {
                Ok(Disarmed::Cancelled) => {
                    if let Some(port) = port {
                        follow_port(ctx, host_id, host, port);
                    }
                    false
                }
                Ok(Disarmed::AlreadyRan) => true,
                Err(failure) => {
                    applied = Err(failure);
                    false
                }
            }
        };
        if fired {
            if let Err(first) = &applied {
                ctx.log(format!("[{title}] {}", first.message));
            }
            let n = hosts.next_script();
            let found = match &check {
                Some(check) => {
                    run_script(
                        ctx, host, node, check, n, &head, &title, timeout, &secrets, None,
                    )
                    .await
                }
                None => Err(precondition("this module has no check.sh")),
            };
            return Err(fired_failure(&host.name, found));
        }
    }
    applied?;
    let detail =
        match super::super::health::health_after(ctx, host, node, &title, AFTER_APPLY_WAIT_SECS)
            .await
        {
            None => "applied".to_string(),
            Some(h) if h.state == HealthState::Stopped => {
                return Err(Failure::new(
                    FailureKind::Exit,
                    format!("applied, but the service is stopped: {}", h.detail),
                ))
            }
            Some(h) => format!("applied; {}: {}", h.state.label(), h.detail),
        };
    Ok(Outcome {
        detail,
        changed: Some(true),
        exit_code: Some(0),
        verdict: None,
    })
}

/// The failure of a step whose safety rollback ran before the change was
/// confirmed, with what `check.sh` found afterwards (`found`). Lost, so it is
/// never tried again by itself: the host's state has to be looked at first.
fn fired_failure(host: &str, found: Result<u32, Failure>) -> Failure {
    let state = match found {
        Ok(0) => "check.sh now says the change is in place".to_string(),
        Ok(CHECK_NEEDS_APPLY) => "check.sh now says the change is not in place".to_string(),
        Ok(code) => format!("check.sh could not tell (exit status {code})"),
        Err(e) => format!("check.sh could not run ({})", e.message),
    };
    Failure::new(
        FailureKind::Lost,
        format!("{} {state}.", guard::fired_message(host)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fired_rollback_fails_as_lost_and_says_what_check_found() {
        let in_place = fired_failure("web-1", Ok(0));
        assert_eq!(in_place.kind, FailureKind::Lost);
        assert!(in_place
            .message
            .contains("ran while the change was still being applied"));
        assert!(in_place
            .message
            .ends_with("check.sh now says the change is in place."));
        let gone = fired_failure("web-1", Ok(10)).message;
        assert!(gone.ends_with("the change is not in place."), "{gone}");
        let unknown = fired_failure("web-1", Ok(3)).message;
        assert!(
            unknown.ends_with("could not tell (exit status 3)."),
            "{unknown}"
        );
    }

    #[test]
    fn a_node_time_limit_replaces_the_modules() {
        let mut node = crate::wfrun::tests::checked("n1", "database.redis");
        assert_eq!(time_limit(&node, 900), Duration::from_secs(900));
        node.timeout_secs = Some(60);
        assert_eq!(time_limit(&node, 900), Duration::from_secs(60));
    }
}
