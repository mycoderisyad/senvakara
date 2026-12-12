//! Remove (ADR-033): the user asked, and confirmed, that one installed node
//! be taken off its host. Its `remove.sh` runs as a one-step run; data the
//! module created is left on the host by the script's contract.

use super::host::check_os;
use super::remote::{
    check_sudo, prepare, resolve, run_script, time_limit, upload_module_files, Hosts,
};
use super::runner::{FailAs, Failure, StepCtx, StepResult};
use super::{secrets, Outcome};
use crate::state::CmdResult;
use crate::workflows::catalog;
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::{
    host_exports, preamble, session_exports, without_secrets, Binding, CheckedNode, Executor,
    FailureKind, Plan,
};
use std::collections::BTreeMap;

fn precondition(message: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Precondition, message)
}

/// Runs the node's `remove.sh` after the user confirmed it, then reports
/// what health says is left.
pub(super) async fn remove_node(
    ctx: &StepCtx<'_>,
    hosts: &Hosts,
    node: &CheckedNode,
) -> StepResult {
    let Binding::Host { host_id } = &node.target else {
        return Err(precondition("this step runs on an SSH host"));
    };
    let module = catalog()
        .get(&node.module)
        .ok_or_else(|| precondition("this step's module is unknown"))?;
    if !super::remote::has_script(&ctx.graph, &node.id, module, "remove.sh") {
        return Err(precondition("this node has nothing to remove"));
    }
    let secrets = secrets::resolve(ctx, node)
        .await
        .fail_as(FailureKind::Precondition)?;
    let settings =
        preamble(&without_secrets(&node.params), &BTreeMap::new()).map_err(precondition)?;
    let timeout = time_limit(node, module.manifest.timeout_secs);
    let lane = hosts.lane(host_id);
    let mut slot = lane.lock().await;
    let host = prepare(ctx, &mut slot, host_id).await?;
    check_os(ctx, host, module).await?;
    let body = resolve(ctx, host, &node.id, &node.module, "remove.sh")
        .ok_or_else(|| precondition("this node has nothing to remove"))?;
    if node.needs_root {
        check_sudo(ctx, host).await?;
    }
    let module_dir = upload_module_files(host, node, module, false).await?;
    // The bundled remove.sh of a deploy needs no source, so a source node that
    // is not set up does not block a Remove; an edited remove.sh may use it.
    let source = super::source::source_head(&ctx.graph, node).unwrap_or_default();
    let head = format!(
        "{settings}{source}{}{}{module_dir}",
        session_exports(&host.session, None),
        host_exports(host.facts.as_ref()),
    );
    let title = ctx.title(&node.id);
    let n = hosts.next_script();
    let code = run_script(
        ctx, host, node, &body, n, &head, &title, timeout, &secrets, None,
    )
    .await?;
    if code != 0 {
        return Err(Failure::exit(
            code,
            format!("remove.sh failed with exit status {code}"),
        ));
    }
    let detail = match super::health::health_after(ctx, host, node, &title, 0).await {
        Some(h) => format!("removed; health now: {}", h.state.label()),
        None => "removed".to_string(),
    };
    Ok(Outcome {
        detail,
        changed: Some(true),
        exit_code: Some(0),
        verdict: None,
    })
}

/// The run plan of a Remove: only `node_id`, which must be a host action
/// whose module ships `remove.sh`.
pub(super) fn plan_for(plan: Plan, node_id: &str) -> CmdResult<Plan> {
    let invalid = |m: &str| CoreError::new(ErrorCode::InvalidInput, m);
    let step = plan
        .steps
        .into_iter()
        .find(|s| s.id == node_id)
        .ok_or_else(|| invalid("this node is not an action of the workflow"))?;
    let module = catalog()
        .get(&step.module)
        .ok_or_else(|| invalid("this step's module is unknown"))?;
    if module.manifest.executor != Executor::SshScript || !module.files.contains_key("remove.sh") {
        return Err(invalid("this node has nothing to remove"));
    }
    Ok(Plan {
        steps: vec![step],
        waits_for: vec![Vec::new()],
        incoming: vec![Vec::new()],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use senvakara_workflow::{Binding, CheckedNode, When};
    use std::collections::BTreeMap;

    fn step(id: &str, module: &str) -> CheckedNode {
        CheckedNode {
            id: id.into(),
            module: module.into(),
            target: Binding::Host {
                host_id: "h".into(),
            },
            params: BTreeMap::new(),
            needs_root: true,
            source: None,
            timeout_secs: None,
            retry: None,
            continue_on_error: false,
            inputs: Default::default(),
        }
    }

    #[test]
    fn only_a_node_with_a_remove_script_can_be_removed() {
        let plan = Plan {
            steps: vec![step("a", "security.fail2ban"), step("b", "app.adminer")],
            waits_for: vec![Vec::new(), vec![0]],
            incoming: vec![Vec::new(), vec![(0, When::Success)]],
        };
        let one = plan_for(plan.clone(), "b").unwrap();
        assert_eq!(one.steps.len(), 1);
        assert_eq!(one.steps[0].id, "b");
        assert_eq!(one.waits_for, vec![Vec::<usize>::new()]);
        assert!(
            plan_for(plan.clone(), "a").is_err(),
            "fail2ban has no remove.sh"
        );
        assert!(plan_for(plan, "missing").is_err());
    }
}
