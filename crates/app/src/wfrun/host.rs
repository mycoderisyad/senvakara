//! What a run learns about and changes on a host besides running scripts:
//! the system it runs (modules refuse other systems, ADR-029; facts,
//! ADR-035) and, after a guarded SSH port change, the port Hosts reaches it
//! on.

use super::remote::HostRun;
use super::runner::{Failure, StepCtx};
use senvakara_workflow::{CheckedNode, FailureKind, Guard, Module, ParamValue};

/// The SSH port a guarded module moves to, when it differs from `current`,
/// the port Hosts names for the host ([`HostRun::recorded_port`]): the run's
/// connection may still be on the port of an earlier move.
pub(super) fn moved_port(node: &CheckedNode, guard: Option<&Guard>, current: u16) -> Option<u16> {
    let name = guard?.port_param.as_ref()?;
    match node.params.get(name) {
        Some(ParamValue::Int(n)) => u16::try_from(*n).ok().filter(|p| *p != current),
        _ => None,
    }
}

/// sshd moved and Senvakara signed in on the new port: Hosts follows (the
/// run's confirmation named the change), and later steps see the new port.
pub(super) fn follow_port(ctx: &StepCtx<'_>, host_id: &str, host: &mut HostRun, port: u16) {
    let from = host.recorded_port;
    match ctx
        .app
        .state
        .db
        .lock()
        .unwrap()
        .move_ssh_port(host_id, from, port)
    {
        Ok(_) => ctx.log(format!(
            "Hosts now reaches {} on port {port} (was {from}).",
            host.name
        )),
        Err(e) => ctx.log(format!(
            "SSH on {} moved to port {port}, but Hosts could not be updated ({e}); change the port in Hosts.",
            host.name
        )),
    }
    host.session.port = port;
    host.recorded_port = port;
}

/// The host's facts for this run: the cached ones, else probed once over
/// the run's connection and cached (ADR-035).
pub(super) async fn ensure_facts(ctx: &StepCtx<'_>, host: &mut HostRun) -> Result<(), Failure> {
    if host.facts.is_some() {
        return Ok(());
    }
    if let Some(facts) = crate::facts::cached(&ctx.app, &host.host_id) {
        host.facts = Some(facts);
        return Ok(());
    }
    let facts = crate::facts::probe(&host.conn).await.map_err(|e| {
        let kind = if e.code == senvakara_core::ErrorCode::UnsupportedCapability {
            FailureKind::Unsupported
        } else {
            ctx.transport_kind()
        };
        Failure::new(kind, format!("{}: {}", host.name, e.message))
    })?;
    if let Err(e) = crate::facts::save(&ctx.app, &host.host_id, &facts) {
        ctx.log(format!(
            "The facts of {} were not cached ({}).",
            host.name, e.message
        ));
    }
    host.facts = Some(facts);
    Ok(())
}

/// Reads the host's facts, then refuses a module on a system it was not
/// written for (ADR-029).
pub(super) async fn check_os(
    ctx: &StepCtx<'_>,
    host: &mut HostRun,
    module: &Module,
) -> Result<(), Failure> {
    ensure_facts(ctx, host).await?;
    if module.manifest.os.is_empty() {
        return Ok(());
    }
    let Some((id, version)) = host.facts.as_ref().and_then(|f| f.os()) else {
        return Err(Failure::new(
            FailureKind::Unsupported,
            format!(
                "{} has no readable /etc/os-release, so it is not known to be a supported system",
                host.name
            ),
        ));
    };
    if module.manifest.supports_os(id, version) {
        Ok(())
    } else {
        Err(Failure::new(
            FailureKind::Unsupported,
            format!(
                "{} is written for {}; {} runs {id} {version}",
                module.manifest.name,
                module.manifest.os_text(),
                host.name
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use senvakara_workflow::Binding;

    #[test]
    fn only_a_port_that_differs_from_the_one_in_use_counts_as_moved() {
        let mut node = CheckedNode {
            id: "n1".into(),
            module: "security.ssh_hardening".into(),
            target: Binding::Host {
                host_id: "h".into(),
            },
            params: Default::default(),
            needs_root: true,
            source: None,
            timeout_secs: None,
            retry: None,
            continue_on_error: false,
            inputs: Default::default(),
        };
        let guard = Guard {
            rollback_secs: 180,
            apply_secs: 120,
            port_param: Some("port".into()),
        };
        assert_eq!(moved_port(&node, Some(&guard), 22), None);
        node.params.insert("port".into(), ParamValue::Int(2222));
        assert_eq!(moved_port(&node, Some(&guard), 22), Some(2222));
        assert_eq!(moved_port(&node, Some(&guard), 2222), None);
        assert_eq!(moved_port(&node, None, 22), None);
        let firewall = Guard {
            rollback_secs: 180,
            apply_secs: 120,
            port_param: None,
        };
        assert_eq!(moved_port(&node, Some(&firewall), 22), None);
    }
}
