//! What a node is doing on its host, as the canvas says it (ADR-038, WF-PROD-29): each of the
//! eight node states as a word with a shape, the one action a card offers for a state, the
//! System line of an SSH host card (ADR-035) and the palette's "Not for" word. Pure: the
//! states, actions and host facts come from the backend; this only words and picks.

use senvakara_app::workflow::{ActionSpec, HostFacts, NodeAction, NodeState};

/// (tone, word) a card, the Outline and the inspector show for `state`. `system` names the
/// host's system ("Fedora 41") for Unsupported. The tone is one of the four shapes
/// (`StatusMark`): live a filled dot, idle a ring, attention a filled square; never colour alone.
pub fn state_mark(state: NodeState, system: &str) -> (&'static str, String) {
    match state {
        NodeState::NotInstalled => ("idle", "Not installed".into()),
        NodeState::Running => ("live", "Running".into()),
        NodeState::Degraded => ("attention", "Degraded".into()),
        NodeState::Stopped => ("attention", "Stopped".into()),
        NodeState::Failed => ("attention", "Failed".into()),
        NodeState::Misconfigured => ("attention", "Needs apply".into()),
        NodeState::Unknown => ("idle", "Unknown".into()),
        NodeState::Unsupported => ("idle", format!("Not supported on {system}")),
    }
}

/// Whether a card shows `state` at all: an Unknown that was never checked says nothing a card
/// does not already say ("Not run yet"), so it gives way to the last run's result.
pub fn state_shows(state: NodeState, checked: bool) -> bool {
    state != NodeState::Unknown || checked
}

/// The one action a card offers for `state`, when the node has it and it can be used now:
/// Install when not installed, Start when stopped or failed, Restart when running or degraded,
/// Apply when its settings drifted; nothing when the state is unknown or unsupported.
pub fn primary_action(state: NodeState, actions: &[ActionSpec]) -> Option<&ActionSpec> {
    let want = match state {
        NodeState::NotInstalled | NodeState::Misconfigured => NodeAction::Install,
        NodeState::Stopped | NodeState::Failed => NodeAction::Start,
        NodeState::Running | NodeState::Degraded => NodeAction::Restart,
        NodeState::Unknown | NodeState::Unsupported => return None,
    };
    actions.iter().find(|a| a.action == want && a.enabled)
}

/// The short word on a card's action pill.
pub fn pill_label(action: NodeAction, state: NodeState) -> &'static str {
    match action {
        NodeAction::Install if state == NodeState::Misconfigured => "Apply",
        NodeAction::Install => "Install",
        NodeAction::Start => "Start",
        NodeAction::Stop => "Stop",
        NodeAction::Restart => "Restart",
        NodeAction::Test => "Test",
    }
}

/// The id a card, the inspector and the menu use for an action.
pub fn action_id(action: NodeAction) -> &'static str {
    action.as_str()
}

/// The action an id names.
pub fn action_of(id: &str) -> Option<NodeAction> {
    [
        NodeAction::Install,
        NodeAction::Start,
        NodeAction::Stop,
        NodeAction::Restart,
        NodeAction::Test,
    ]
    .into_iter()
    .find(|a| a.as_str() == id)
}

/// A host's system in a few words ("Fedora 41"): the os id with its version, else the pretty
/// name, else "this system".
pub fn system_name(facts: &HostFacts) -> String {
    match facts.os() {
        Some((id, version)) => {
            let mut chars = id.chars();
            let id: String = match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            };
            format!("{id} {version}")
        }
        None => facts
            .os_pretty
            .clone()
            .unwrap_or_else(|| "this system".into()),
    }
}

/// The second line of an SSH host card: "<os pretty> · <package manager>", from what is known.
pub fn anchor_line(facts: &HostFacts) -> Option<String> {
    let system = facts.os_pretty.clone().or_else(|| {
        facts
            .os()
            .map(|_| system_name(facts))
            .filter(|s| !s.is_empty())
    });
    let pkg = facts.pkg.map(|p| p.as_str().to_string());
    match (system, pkg) {
        (Some(system), Some(pkg)) => Some(format!("{system} · {pkg}")),
        (Some(one), None) | (None, Some(one)) => Some(one),
        (None, None) => None,
    }
}

/// Why an unsupported node cannot do anything, as a sentence.
pub fn unsupported_text(module: &str, system: &str) -> String {
    format!("{module} does not support {system} yet.")
}

/// The palette's word for a module that no SSH host of the workflow supports ("Not for Fedora
/// 41"), or `None`. Said only when the workflow has SSH hosts, every one of them has known
/// facts, and the module supports none of them; such a module can still be added.
pub fn not_for(
    hosts: &[Option<&HostFacts>],
    supports: impl Fn(&HostFacts) -> bool,
) -> Option<String> {
    if hosts.is_empty() || hosts.iter().any(|f| f.is_none_or(|f| f.os().is_none())) {
        return None;
    }
    let facts: Vec<&HostFacts> = hosts.iter().flatten().copied().collect();
    if facts.iter().any(|f| supports(f)) {
        return None;
    }
    let mut names: Vec<String> = Vec::new();
    for f in facts {
        let name = system_name(f);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Some(format!("Not for {}", names.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use senvakara_app::workflow::{PackageManager, Risk};

    fn fedora() -> HostFacts {
        HostFacts {
            os_id: Some("fedora".into()),
            os_version: Some("41".into()),
            os_pretty: Some("Fedora Linux 41 (Server Edition)".into()),
            pkg: Some(PackageManager::Dnf),
            ..HostFacts::default()
        }
    }

    fn spec(action: NodeAction, enabled: bool) -> ActionSpec {
        ActionSpec {
            action,
            label: "",
            risk: Risk::Low,
            needs_root: true,
            confirm: false,
            enabled,
            reason: (!enabled).then(|| "It is already running.".to_string()),
        }
    }

    #[test]
    fn every_state_reads_as_a_word_with_a_shape() {
        let table = [
            (NodeState::NotInstalled, "idle", "Not installed"),
            (NodeState::Running, "live", "Running"),
            (NodeState::Degraded, "attention", "Degraded"),
            (NodeState::Stopped, "attention", "Stopped"),
            (NodeState::Failed, "attention", "Failed"),
            (NodeState::Misconfigured, "attention", "Needs apply"),
            (NodeState::Unknown, "idle", "Unknown"),
            (NodeState::Unsupported, "idle", "Not supported on Fedora 41"),
        ];
        for (state, tone, word) in table {
            let (t, w) = state_mark(state, "Fedora 41");
            assert_eq!((t, w.as_str()), (tone, word), "{state:?}");
            assert!(["live", "idle", "attention", "busy"].contains(&t));
        }
    }

    #[test]
    fn an_unknown_that_was_never_checked_is_not_shown() {
        assert!(!state_shows(NodeState::Unknown, false));
        assert!(state_shows(NodeState::Unknown, true));
        assert!(state_shows(NodeState::Unsupported, false));
        assert!(state_shows(NodeState::Running, false));
    }

    #[test]
    fn the_card_offers_the_action_that_fits_the_state() {
        let all = [
            spec(NodeAction::Install, true),
            spec(NodeAction::Start, true),
            spec(NodeAction::Stop, true),
            spec(NodeAction::Restart, true),
            spec(NodeAction::Test, true),
        ];
        let pick = |state| primary_action(state, &all).map(|a| a.action);
        assert_eq!(pick(NodeState::NotInstalled), Some(NodeAction::Install));
        assert_eq!(pick(NodeState::Misconfigured), Some(NodeAction::Install));
        assert_eq!(pick(NodeState::Stopped), Some(NodeAction::Start));
        assert_eq!(pick(NodeState::Failed), Some(NodeAction::Start));
        assert_eq!(pick(NodeState::Running), Some(NodeAction::Restart));
        assert_eq!(pick(NodeState::Degraded), Some(NodeAction::Restart));
        assert_eq!(pick(NodeState::Unknown), None);
        assert_eq!(pick(NodeState::Unsupported), None);
        // A node without that action, or with it disabled, offers nothing.
        let no_service = [
            spec(NodeAction::Install, true),
            spec(NodeAction::Test, true),
        ];
        assert!(primary_action(NodeState::Stopped, &no_service).is_none());
        let blocked = [spec(NodeAction::Start, false)];
        assert!(primary_action(NodeState::Stopped, &blocked).is_none());
        assert_eq!(
            pill_label(NodeAction::Install, NodeState::Misconfigured),
            "Apply"
        );
        assert_eq!(
            pill_label(NodeAction::Install, NodeState::NotInstalled),
            "Install"
        );
    }

    #[test]
    fn action_ids_go_both_ways() {
        for action in [
            NodeAction::Install,
            NodeAction::Start,
            NodeAction::Stop,
            NodeAction::Restart,
            NodeAction::Test,
        ] {
            assert_eq!(action_of(action_id(action)), Some(action));
        }
        assert_eq!(action_of("purge"), None);
    }

    #[test]
    fn a_host_card_names_its_system_and_package_manager() {
        assert_eq!(
            anchor_line(&fedora()).as_deref(),
            Some("Fedora Linux 41 (Server Edition) · dnf")
        );
        let bare = HostFacts {
            os_id: Some("debian".into()),
            os_version: Some("12".into()),
            ..HostFacts::default()
        };
        assert_eq!(anchor_line(&bare).as_deref(), Some("Debian 12"));
        assert_eq!(anchor_line(&HostFacts::default()), None);
        assert_eq!(system_name(&fedora()), "Fedora 41");
        assert_eq!(system_name(&HostFacts::default()), "this system");
        assert_eq!(
            unsupported_text("Redis", "Fedora 41"),
            "Redis does not support Fedora 41 yet."
        );
    }

    #[test]
    fn the_palette_says_not_for_only_when_every_host_is_known_and_none_fits() {
        let f = fedora();
        let debian = HostFacts {
            os_id: Some("debian".into()),
            os_version: Some("12".into()),
            ..HostFacts::default()
        };
        let debian_only = |h: &HostFacts| h.os_id.as_deref() == Some("debian");
        assert_eq!(
            not_for(&[Some(&f)], debian_only).as_deref(),
            Some("Not for Fedora 41")
        );
        assert_eq!(
            not_for(&[Some(&f), Some(&f)], debian_only).as_deref(),
            Some("Not for Fedora 41")
        );
        // One host that fits, a host not probed yet, or no host at all: nothing is said.
        assert_eq!(not_for(&[Some(&f), Some(&debian)], debian_only), None);
        assert_eq!(not_for(&[Some(&f), None], debian_only), None);
        assert_eq!(not_for(&[], debian_only), None);
        assert_eq!(not_for(&[Some(&HostFacts::default())], debian_only), None);
    }
}
