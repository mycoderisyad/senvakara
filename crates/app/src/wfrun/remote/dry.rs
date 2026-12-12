//! One SSH step of a dry run (ADR-036): prepared like a real step (run
//! folder, system check, sudo check when its check runs as root, module
//! files), then only the read-only `check.sh` runs. No `key.sh`, `apply.sh`,
//! guard, rollback or health step: nothing on the host changes.

use super::super::event::DryVerdict;
use super::super::host::check_os;
use super::super::runner::{FailAs, Failure, StepCtx, StepResult};
use super::super::secrets as node_secrets;
use super::super::Outcome;
use super::node::time_limit;
use super::script::{run_script, upload_module_files};
use super::{check_sudo, prepare, resolve, Hosts};
use crate::workflows::catalog;
use senvakara_workflow::{
    host_exports, input_exports, preamble, session_exports, without_secrets, Binding, CheckedNode,
    FailureKind, OUT_MARK,
};
use std::collections::BTreeMap;

/// Exit status of `check.sh` meaning "something needs doing".
const CHECK_NEEDS_APPLY: u32 = 10;
/// Characters of the check's sentence kept in the step's detail.
const MAX_WHY: usize = 200;

fn precondition(message: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Precondition, message)
}

/// A finished check with `verdict`.
pub(in crate::wfrun) fn verdict(verdict: DryVerdict, detail: impl Into<String>) -> Outcome {
    Outcome {
        detail: detail.into(),
        changed: None,
        exit_code: None,
        verdict: Some(verdict),
    }
}

/// Runs the check of one SSH step and says what a real run would do.
pub(crate) async fn check_node(ctx: &StepCtx<'_>, hosts: &Hosts, node: &CheckedNode) -> StepResult {
    let Binding::Host { host_id } = &node.target else {
        return Err(precondition("this step runs on an SSH host"));
    };
    let module = catalog()
        .get(&node.module)
        .ok_or_else(|| precondition("this step's module is unknown"))?;
    let lane = hosts.lane(host_id);
    let mut slot = lane.lock().await;
    let host = prepare(ctx, &mut slot, host_id).await?;
    match check_os(ctx, host, module).await {
        Err(failure) if failure.kind == FailureKind::Unsupported => {
            return Ok(verdict(DryVerdict::Unsupported, failure.message));
        }
        other => other?,
    }
    if module.is_monitor() {
        return Ok(verdict(
            DryVerdict::Unknown,
            "a monitoring node only reports; its probe runs in a real run",
        ));
    }
    let Some(check) = resolve(ctx, host, &node.id, &node.module, "check.sh") else {
        let why = if module.manifest.user_scripts {
            "this custom script has no check, so what it would change is not known"
        } else {
            "this module has no check, so what it would change is not known"
        };
        return Ok(verdict(DryVerdict::Unknown, why));
    };
    // The check gets what it gets in a real run: settings, inputs (from an
    // earlier run: a dry run prints none), the source node's settings, the
    // session and the module files, and secrets on stdin. No guard folder:
    // nothing is armed.
    let inputs = match super::super::outputs::resolve_inputs(ctx, node) {
        Ok(values) => input_exports(&values).map_err(precondition)?,
        Err(missing) => return Ok(verdict(DryVerdict::Unknown, missing.message)),
    };
    let secrets = node_secrets::resolve(ctx, node)
        .await
        .fail_as(FailureKind::Precondition)?;
    let settings =
        preamble(&without_secrets(&node.params), &BTreeMap::new()).map_err(precondition)?;
    let source =
        super::super::source::source_head(&ctx.graph, node).fail_as(FailureKind::Precondition)?;
    if node.needs_root {
        check_sudo(ctx, host).await?;
    }
    let module_dir = upload_module_files(host, node, module, true).await?;
    let head = format!(
        "{settings}{inputs}{source}{}{}{module_dir}",
        session_exports(&host.session, None),
        host_exports(host.facts.as_ref()),
    );
    let title = ctx.title(&node.id);
    let timeout = time_limit(node, module.manifest.timeout_secs);
    let n = hosts.next_script();
    let mut said = Vec::new();
    let code = run_script(
        ctx,
        host,
        node,
        &check,
        n,
        &head,
        &title,
        timeout,
        &secrets,
        Some(&mut said),
    )
    .await?;
    // The check's own sentence says why, masked like every other line.
    let why = String::from_utf8_lossy(&said)
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with(OUT_MARK))
        // Masked before it is shortened, so no secret is cut in two.
        .map(|l| {
            node_secrets::apply_masks(l, &ctx.masks())
                .chars()
                .take(MAX_WHY)
                .collect::<String>()
        });
    let detail = |plain: &str| {
        why.clone()
            .map_or_else(|| plain.to_string(), |w| format!("{plain}: {w}"))
    };
    match code {
        0 => Ok(Outcome {
            exit_code: Some(0),
            ..verdict(DryVerdict::UpToDate, detail("up to date"))
        }),
        CHECK_NEEDS_APPLY => Ok(Outcome {
            exit_code: Some(i64::from(code)),
            ..verdict(DryVerdict::WillChange, detail("would change"))
        }),
        code => Err(Failure::exit(
            code,
            format!("check.sh failed with exit status {code}"),
        )),
    }
}
