use super::*;
use crate::{parse_facts, Catalog};

fn module(id: &str) -> Module {
    Catalog::bundled().unwrap().get(id).unwrap().clone()
}

fn health(state: HealthState, reason: Option<HealthReason>) -> Health {
    Health {
        state,
        detail: "said so".into(),
        reason,
    }
}

const DEBIAN: &str = "SV_FACT os_id debian\nSV_FACT os_version 12\nSV_FACT pkg apt\n";
const FEDORA: &str = "SV_FACT os_id fedora\nSV_FACT os_version 41\nSV_FACT pkg dnf\n";

#[test]
fn every_state_comes_from_facts_health_and_the_last_check() {
    let nginx = module("networking.nginx");
    let debian = parse_facts(DEBIAN);
    let at = |h: Option<Health>, check| derive_state(Some(&debian), &nginx, h.as_ref(), check).0;
    use HealthState::*;
    let table = [
        (Some(health(Running, None)), None, NodeState::Running),
        (
            Some(health(Running, None)),
            Some(CheckVerdict::UpToDate),
            NodeState::Running,
        ),
        (
            Some(health(Running, None)),
            Some(CheckVerdict::WillChange),
            NodeState::Misconfigured,
        ),
        (Some(health(Degraded, None)), None, NodeState::Degraded),
        (
            Some(health(Degraded, None)),
            Some(CheckVerdict::WillChange),
            NodeState::Degraded,
        ),
        (Some(health(Stopped, None)), None, NodeState::Stopped),
        (
            Some(health(Stopped, Some(HealthReason::Absent))),
            None,
            NodeState::NotInstalled,
        ),
        (
            Some(health(Stopped, Some(HealthReason::Failed))),
            None,
            NodeState::Failed,
        ),
        (Some(health(Unknown, None)), None, NodeState::Unknown),
        (None, None, NodeState::Unknown),
    ];
    for (h, check, want) in table {
        assert_eq!(at(h.clone(), check), want, "{h:?} {check:?}");
    }
    let (_, detail) = derive_state(
        Some(&debian),
        &nginx,
        Some(&health(Running, None)),
        Some(CheckVerdict::WillChange),
    );
    assert!(detail.starts_with("said so; the last check"), "{detail}");
    assert_eq!(
        derive_state(Some(&debian), &nginx, None, None).1,
        "not checked yet"
    );
}

#[test]
fn a_host_outside_the_modules_systems_is_unsupported_before_any_check() {
    // Redis is not ported to the RHEL family (ADR-035).
    let nginx = module("database.redis");
    let fedora = parse_facts(FEDORA);
    let (state, detail) = derive_state(
        Some(&fedora),
        &nginx,
        Some(&health(HealthState::Running, None)),
        None,
    );
    assert_eq!(state, NodeState::Unsupported);
    assert_eq!(
        detail,
        format!(
            "{} is written for Debian 12+, Ubuntu 22.04+; this host runs fedora 41",
            nginx.manifest.name
        )
    );
    // Unknown facts, or facts without the system, decide nothing.
    assert_eq!(derive_state(None, &nginx, None, None).0, NodeState::Unknown);
    let blank = parse_facts("SV_FACT pkg dnf\n");
    assert_eq!(
        derive_state(Some(&blank), &nginx, None, None).0,
        NodeState::Unknown
    );
    let go = module("runtime.go");
    assert_eq!(
        derive_state(None, &go, None, None).1,
        "this node has no health check"
    );
}

/// (action, enabled) of every action a service node offers in `state`.
fn offered(state: NodeState, m: &Module) -> Vec<(NodeAction, bool)> {
    actions_for(state, m)
        .iter()
        .map(|a| (a.action, a.enabled))
        .collect()
}

#[test]
fn a_service_node_offers_actions_by_state() {
    use NodeAction::*;
    let nginx = module("networking.nginx");
    let table: [(NodeState, [bool; 5]); 8] = [
        // Install, Start, Stop, Restart, Test
        (NodeState::NotInstalled, [true, false, false, false, true]),
        (NodeState::Running, [true, false, true, true, true]),
        (NodeState::Degraded, [true, false, true, true, true]),
        (NodeState::Stopped, [true, true, false, false, true]),
        (NodeState::Failed, [true, true, false, true, true]),
        (NodeState::Misconfigured, [true, false, true, true, true]),
        (NodeState::Unknown, [true, true, true, true, true]),
        (NodeState::Unsupported, [false, false, false, false, false]),
    ];
    for (state, enabled) in table {
        let want: Vec<(NodeAction, bool)> = [Install, Start, Stop, Restart, Test]
            .into_iter()
            .zip(enabled)
            .collect();
        assert_eq!(offered(state, &nginx), want, "{state:?}");
        for spec in actions_for(state, &nginx) {
            assert_eq!(spec.enabled, spec.reason.is_none(), "{state:?} {spec:?}");
            if let Some(reason) = &spec.reason {
                assert!(reason.ends_with('.'), "{reason}");
            }
        }
    }
    let labels: Vec<&str> = [
        NodeState::NotInstalled,
        NodeState::Misconfigured,
        NodeState::Running,
    ]
    .iter()
    .map(|s| actions_for(*s, &nginx)[0].label)
    .collect();
    assert_eq!(labels, ["Install", "Apply settings", "Apply again"]);
}

#[test]
fn service_actions_run_as_root_and_stop_and_restart_need_a_confirmation() {
    let nginx = module("networking.nginx");
    let specs = actions_for(NodeState::Running, &nginx);
    let by = |a: NodeAction| specs.iter().find(|s| s.action == a).unwrap();
    for a in [NodeAction::Start, NodeAction::Stop, NodeAction::Restart] {
        assert!(by(a).needs_root, "{a:?}");
    }
    assert!(!by(NodeAction::Test).needs_root);
    assert_eq!(by(NodeAction::Test).risk, Risk::Low);
    assert!(by(NodeAction::Stop).risk >= Risk::Medium);
    assert!(by(NodeAction::Restart).risk >= Risk::Medium);
    assert!(by(NodeAction::Stop).confirm && by(NodeAction::Restart).confirm);
    assert!(!by(NodeAction::Start).confirm && !by(NodeAction::Test).confirm);
    // A guarded service can cut the session off when it stops.
    let tailscale = module("networking.tailscale");
    let stop = actions_for(NodeState::Running, &tailscale)
        .into_iter()
        .find(|s| s.action == NodeAction::Stop)
        .unwrap();
    assert_eq!(stop.risk, Risk::High);
}

#[test]
fn nodes_without_a_service_offer_only_what_they_have() {
    use NodeAction::*;
    // No [service] and no health.sh: only Install.
    let go = module("runtime.go");
    for state in [
        NodeState::Running,
        NodeState::Unknown,
        NodeState::NotInstalled,
    ] {
        assert_eq!(offered(state, &go), [(Install, true)], "{state:?}");
    }
    // A monitoring node installs nothing: only Test.
    let http = module("monitoring.http");
    assert_eq!(offered(NodeState::Stopped, &http), [(Test, true)]);
    assert_eq!(offered(NodeState::Unsupported, &http), [(Test, false)]);
    // A machine anchor offers nothing.
    assert!(actions_for(NodeState::Unknown, &module("host.ssh")).is_empty());
}

#[test]
fn states_and_actions_have_stable_names() {
    for (state, name) in [
        (NodeState::NotInstalled, "not_installed"),
        (NodeState::Misconfigured, "misconfigured"),
        (NodeState::Unsupported, "unsupported"),
    ] {
        assert_eq!(state.as_str(), name);
        assert_eq!(serde_json::to_value(state).unwrap(), name);
        assert!(!state.label().is_empty());
    }
    assert_eq!(
        serde_json::to_value(NodeAction::Restart).unwrap(),
        "restart"
    );
    assert!(NodeAction::Stop.controls_service() && !NodeAction::Test.controls_service());
}
