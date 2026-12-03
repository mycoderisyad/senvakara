//! The flow of one SSH step: check, apply, check again, then the health look, with the
//! guard armed around a change that can cut the connection.

use super::super::guard::{self, Armed};
use super::super::host::{check_os, follow_port, moved_port};
use super::super::secrets as node_secrets;
use super::super::{Outcome, RunCtx};
use super::script::{run_script, upload_module_files};
use super::{check_sudo, err, prepare, script_text, Hosts};
use crate::state::CmdResult;
use crate::workflows::catalog;
use senvakara_core::ErrorCode;
use senvakara_workflow::{
    preamble, session_exports, without_secrets, Binding, CheckedNode, HealthState,
    AFTER_APPLY_WAIT_SECS,
};
use std::collections::BTreeMap;
use std::time::Duration;

/// Exit status of `check.sh` meaning "something needs doing".
const CHECK_NEEDS_APPLY: u32 = 10;

pub(crate) async fn run_node(
    ctx: &RunCtx,
    hosts: &mut Hosts,
    node: &CheckedNode,
) -> CmdResult<Outcome> {
    let Binding::Host { host_id } = &node.target else {
        return Err(err(
            ErrorCode::InvalidInput,
            "this step runs on an SSH host",
        ));
    };
    let module = catalog()
        .get(&node.module)
        .ok_or_else(|| err(ErrorCode::InvalidInput, "this step's module is unknown"))?;
    // Secrets go to the launcher on stdin, never into the script file.
    let secrets = node_secrets::resolve(ctx, node).await?;
    let settings = preamble(&without_secrets(&node.params), &BTreeMap::new())
        .map_err(|e| err(ErrorCode::InvalidInput, e))?;
    let source = super::super::source::source_head(&ctx.graph, node)?;
    let timeout = Duration::from_secs(module.manifest.timeout_secs.into());

    let Hosts {
        by_id,
        scripts,
        guards,
    } = hosts;
    let host = prepare(ctx, by_id, host_id).await?;
    check_os(host, module).await?;
    if module.is_monitor() {
        return super::super::health::monitor_step(ctx, host, node, &ctx.title(&node.id)).await;
    }
    let apply = script_text(&node.id, ctx, &node.module, "apply.sh")
        .ok_or_else(|| err(ErrorCode::InvalidInput, "this step has no apply script"))?;
    let check = script_text(&node.id, ctx, &node.module, "check.sh");
    if node.needs_root {
        check_sudo(ctx, host).await?;
    }
    let module_dir = upload_module_files(host, node, module).await?;
    let guard = module.manifest.guard.clone();
    let unit = guard.as_ref().map(|_| {
        *guards += 1;
        guard::unit_name(&ctx.run_id, *guards)
    });
    let head = format!(
        "{settings}{source}{}{module_dir}",
        session_exports(
            &host.session,
            unit.as_deref().map(guard::guard_dir).as_deref()
        )
    );
    let title = ctx.title(&node.id);
    let mut script = |file: &'static str| {
        *scripts += 1;
        (file, *scripts)
    };

    let key = script_text(&node.id, ctx, &node.module, "key.sh");
    if let (Some(key), Some(_)) = (key, &module.manifest.source) {
        let (_, n) = script("key.sh");
        super::super::source::register_deploy_key(
            ctx, host, node, n, &head, &key, &title, timeout, &secrets,
        )
        .await?;
    }

    if let Some(check) = &check {
        let (file, n) = script("check.sh");
        let code = run_script(
            ctx, host, node, file, n, &head, check, &title, timeout, &secrets, None,
        );
        match code.await? {
            0 => {
                return Ok(Outcome {
                    detail: "already up to date".into(),
                    changed: Some(false),
                    exit_code: Some(0),
                })
            }
            CHECK_NEEDS_APPLY => {}
            code => {
                return Err(err(
                    ErrorCode::InternalError,
                    format!("check.sh failed with exit status {code}"),
                ))
            }
        }
    }

    // Guarded: schedule the rollback before anything changes (plan WF §4).
    let armed: Option<Armed> = match (&guard, unit) {
        (Some(g), Some(unit)) => {
            let rollback = script_text(&node.id, ctx, &node.module, "rollback.sh")
                .ok_or_else(|| err(ErrorCode::InvalidInput, "this step has no rollback script"))?;
            let text = format!("{head}{rollback}");
            Some(guard::arm(ctx, host, unit, g.rollback_secs, &text).await?)
        }
        _ => None,
    };

    let mut applied = async {
        let (file, n) = script("apply.sh");
        let code = run_script(
            ctx, host, node, file, n, &head, &apply, &title, timeout, &secrets, None,
        )
        .await?;
        if code != 0 {
            return Err(err(
                ErrorCode::InternalError,
                format!("apply.sh failed with exit status {code}"),
            ));
        }
        if let Some(check) = &check {
            let (file, n) = script("check.sh");
            let code = run_script(
                ctx, host, node, file, n, &head, check, &title, timeout, &secrets, None,
            )
            .await?;
            if code != 0 {
                return Err(err(
                    ErrorCode::InternalError,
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
        if applied.is_err() {
            guard::undo_now(ctx, host, armed).await;
        } else {
            let port = moved_port(node, guard.as_ref(), host.session.port);
            applied = guard::prove_and_disarm(ctx, host_id, host, armed, port).await;
            if let (Ok(()), Some(port)) = (&applied, port) {
                follow_port(ctx, host_id, host, port);
            }
        }
    }
    applied?;
    let detail =
        match super::super::health::health_after(ctx, host, node, &title, AFTER_APPLY_WAIT_SECS)
            .await
        {
            None => "applied".to_string(),
            Some((HealthState::Stopped, detail)) => {
                return Err(err(
                    ErrorCode::InternalError,
                    format!("applied, but the service is stopped: {detail}"),
                ))
            }
            Some((state, detail)) => format!("applied; {}: {detail}", state.label()),
        };
    Ok(Outcome {
        detail,
        changed: Some(true),
        exit_code: Some(0),
    })
}
