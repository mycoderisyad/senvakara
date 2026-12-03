//! The wording and rules of node actions that need no window: why an action cannot be used,
//! how the inspector's buttons are packed into lines, what a card's pill says to a screen reader
//! and what an action's confirmation asks.

use senvakara_app::workflow::{ActionSpec, NodeAction};
use senvakara_app::NodeState;

/// Why `spec` cannot be used now, or `None`: what stops the whole workflow first (a run going,
/// problems, unread scripts), then a system the module does not support, then the backend's
/// reason for the state.
pub fn action_reason(
    spec: &ActionSpec,
    state: NodeState,
    workflow_block: Option<&str>,
    unsupported: &str,
) -> Option<String> {
    if let Some(block) = workflow_block {
        return Some(block.to_string());
    }
    if state == NodeState::Unsupported {
        return Some(unsupported.to_string());
    }
    if spec.enabled {
        None
    } else {
        Some(spec.reason.clone().unwrap_or_else(|| "Not now.".into()))
    }
}

/// Packs buttons with `labels` into lines no wider than `width`, keeping their order. A
/// wrapped layout cannot be measured in Slint, so Rust does it from an estimate of each width.
pub fn pack(labels: &[&str], width: f32) -> Vec<Vec<usize>> {
    let estimate = |label: &str| label.chars().count() as f32 * 7.5 + 32.0;
    let mut lines: Vec<Vec<usize>> = Vec::new();
    let mut used = 0.0;
    for (i, label) in labels.iter().enumerate() {
        let w = estimate(label);
        match lines.last_mut() {
            Some(line) if used + 8.0 + w <= width => {
                line.push(i);
                used += 8.0 + w;
            }
            _ => {
                lines.push(vec![i]);
                used = w;
            }
        }
    }
    lines
}

/// The pill's accessible label: what it does, to which node, and that nothing else runs.
pub fn pill_label_for_reader(label: &str, title: &str) -> String {
    format!("{label} {title} (this node only)")
}

/// The confirmation of an action: (title, body, confirm label, danger).
pub fn confirm_words(
    action: NodeAction,
    label: &str,
    title: &str,
    host: &str,
) -> (String, String, String, bool) {
    match action {
        NodeAction::Stop => (
            format!("Stop {title} on {host}?"),
            "The service stops and stays stopped until it is started again. Only this node is affected; nothing is removed.".into(),
            "Stop".into(),
            true,
        ),
        NodeAction::Restart => (
            format!("Restart {title} on {host}?"),
            "The service stops and starts again, so it does not answer for a moment. Only this node is affected.".into(),
            "Restart".into(),
            false,
        ),
        _ => (
            format!("{label} {title} on {host}?"),
            "Only this node's script runs on the host (this node only); the steps before and after it do not run.".into(),
            label.to_string(),
            false,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::menu::RUN_GOING;
    use senvakara_app::workflow::Risk;

    fn spec(action: NodeAction, enabled: bool, reason: Option<&str>) -> ActionSpec {
        ActionSpec {
            action,
            label: "Start",
            risk: Risk::Low,
            needs_root: true,
            confirm: false,
            enabled,
            reason: reason.map(str::to_string),
        }
    }

    #[test]
    fn an_action_says_why_it_cannot_be_used_workflow_first() {
        let start = spec(NodeAction::Start, false, Some("It is already running."));
        assert_eq!(
            action_reason(&start, NodeState::Running, None, "x").as_deref(),
            Some("It is already running.")
        );
        assert_eq!(
            action_reason(&start, NodeState::Running, Some(RUN_GOING), "x").as_deref(),
            Some(RUN_GOING)
        );
        let open = spec(NodeAction::Start, true, None);
        assert_eq!(action_reason(&open, NodeState::Stopped, None, "x"), None);
        let unsupported = spec(
            NodeAction::Test,
            false,
            Some("This host's system is not supported."),
        );
        assert_eq!(
            action_reason(
                &unsupported,
                NodeState::Unsupported,
                None,
                "Redis does not support Fedora 41 yet."
            )
            .as_deref(),
            Some("Redis does not support Fedora 41 yet.")
        );
    }

    #[test]
    fn buttons_are_packed_into_lines_in_order() {
        let labels = ["Apply settings", "Start", "Stop", "Restart", "Test"];
        let lines = pack(&labels, 280.0);
        let flat: Vec<usize> = lines.iter().flatten().copied().collect();
        assert_eq!(flat, [0, 1, 2, 3, 4]);
        assert!(
            lines.len() >= 2,
            "five buttons do not fit one inspector line"
        );
        assert_eq!(pack(&["Test"], 280.0), vec![vec![0]]);
        assert!(pack(&[], 280.0).is_empty());
    }

    #[test]
    fn the_pill_tells_a_screen_reader_that_only_this_node_runs() {
        assert_eq!(
            pill_label_for_reader("Start", "nginx"),
            "Start nginx (this node only)"
        );
        let (title, _, confirm, danger) = confirm_words(NodeAction::Stop, "Stop", "nginx", "web-1");
        assert_eq!(
            (title.as_str(), confirm.as_str(), danger),
            ("Stop nginx on web-1?", "Stop", true)
        );
        let (title, body, confirm, _) =
            confirm_words(NodeAction::Install, "Install", "Redis", "web-1");
        assert_eq!(
            (title.as_str(), confirm.as_str()),
            ("Install Redis on web-1?", "Install")
        );
        assert!(body.contains("this node only"));
    }
}
