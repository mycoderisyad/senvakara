//! What a run covers (WF-PROD-21): the whole workflow, its read-only checks, one node, a node
//! and what waits for it, the nodes of one frame, or what failed in an earlier run. Pure: the scope is turned into the
//! backend's run mode and into the steps of the plan it covers, which the confirmation names.

use std::collections::BTreeSet;

use senvakara_app::workflow::{covers, NodeAction, Plan, RunMode as Schedule};
use senvakara_app::RunMode;

/// What the user asked to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// Every action.
    Full,
    /// Only the read-only checks; nothing changes on a host.
    Check,
    /// This node alone.
    Only(String),
    /// This node and everything that waits for it.
    FromHere(String),
    /// The nodes of the frame titled `title` alone, in run order. The ids are taken when the run
    /// is asked for: the frame's own nodes and those of frames wholly inside it.
    Frame { title: String, nodes: Vec<String> },
    /// What failed in the run with this id, and what waits for it.
    Retry(String),
}

/// How a run was started, as the run bar names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Run,
    Check,
    Node,
    FromHere,
    Frame,
    Retry,
    /// A node action (ADR-038): Install, Start, Stop, Restart or Test of one node.
    Action(NodeAction),
}

impl Mode {
    /// The word the run bar starts with.
    pub fn word(self) -> &'static str {
        match self {
            Mode::Run => "Run",
            Mode::Check => "Check only",
            Mode::Node => "Node",
            Mode::FromHere => "From here",
            Mode::Frame => "Frame",
            Mode::Retry => "Retry",
            Mode::Action(_) => "Action",
        }
    }

    /// What the run bar starts with: the mode's word, and for a node action its name
    /// ("Action · Stop").
    pub fn label(self) -> String {
        match self {
            Mode::Action(action) => format!("Action · {}", action_word(action)),
            mode => mode.word().to_string(),
        }
    }

    /// The mode of a stored run (`full`, `dry_run`, `node`, `from_here`, `frame`, `retry`,
    /// `action`).
    pub fn of_stored(mode: &str) -> &'static str {
        match mode {
            "dry_run" => Mode::Check.word(),
            "node" => Mode::Node.word(),
            "from_here" => Mode::FromHere.word(),
            "frame" => Mode::Frame.word(),
            "retry" => Mode::Retry.word(),
            "action" => Mode::Action(NodeAction::Test).word(),
            _ => Mode::Run.word(),
        }
    }
}

/// The name of a node action as the run bar and the run tab say it.
pub fn action_word(action: NodeAction) -> &'static str {
    match action {
        NodeAction::Install => "Install",
        NodeAction::Start => "Start",
        NodeAction::Stop => "Stop",
        NodeAction::Restart => "Restart",
        NodeAction::Test => "Test",
    }
}

impl Scope {
    pub fn mode(&self) -> Mode {
        match self {
            Scope::Full => Mode::Run,
            Scope::Check => Mode::Check,
            Scope::Only(_) => Mode::Node,
            Scope::FromHere(_) => Mode::FromHere,
            Scope::Frame { .. } => Mode::Frame,
            Scope::Retry(_) => Mode::Retry,
        }
    }

    /// A dry run: nothing is changed on any host.
    pub fn dry(&self) -> bool {
        *self == Scope::Check
    }

    /// The node a node run starts at.
    pub fn node(&self) -> Option<&str> {
        match self {
            Scope::Only(id) | Scope::FromHere(id) => Some(id),
            _ => None,
        }
    }

    /// The backend's run mode.
    pub fn request(&self) -> RunMode {
        match self {
            Scope::Full => RunMode::Full,
            Scope::Check => RunMode::DryRun,
            Scope::Only(id) => RunMode::Only(id.clone()),
            Scope::FromHere(id) => RunMode::FromHere(id.clone()),
            Scope::Frame { nodes, .. } => RunMode::Frame(nodes.clone()),
            Scope::Retry(run_id) => RunMode::RetryFailed(run_id.clone()),
        }
    }

    /// For each step of `plan`, whether the run covers it. A retry covers what failed in
    /// `earlier` (node ids that failed, then those that succeeded) and what waits for it.
    pub fn covered(&self, plan: &Plan, earlier: (BTreeSet<String>, BTreeSet<String>)) -> Vec<bool> {
        let schedule = match self {
            Scope::Full => Schedule::Full,
            Scope::Check => Schedule::DryRun,
            Scope::Only(id) => Schedule::Only(id.clone()),
            Scope::FromHere(id) => Schedule::FromHere(id.clone()),
            Scope::Frame { nodes, .. } => Schedule::Steps(nodes.iter().cloned().collect()),
            Scope::Retry(_) => Schedule::RetryFailed {
                failed: earlier.0,
                done: earlier.1,
            },
        };
        covers(plan, &schedule)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_scope_names_its_mode_and_backend_mode() {
        let cases = [
            (Scope::Full, "Run", RunMode::Full),
            (Scope::Check, "Check only", RunMode::DryRun),
            (Scope::Only("n2".into()), "Node", RunMode::Only("n2".into())),
            (
                Scope::FromHere("n2".into()),
                "From here",
                RunMode::FromHere("n2".into()),
            ),
            (
                Scope::Frame {
                    title: "Web".into(),
                    nodes: vec!["n2".into(), "n4".into()],
                },
                "Frame",
                RunMode::Frame(vec!["n2".into(), "n4".into()]),
            ),
            (
                Scope::Retry("r1".into()),
                "Retry",
                RunMode::RetryFailed("r1".into()),
            ),
        ];
        for (scope, word, mode) in cases {
            assert_eq!(scope.mode().word(), word);
            assert_eq!(scope.request(), mode);
        }
        assert!(Scope::Check.dry() && !Scope::Full.dry());
        assert_eq!(Scope::FromHere("n3".into()).node(), Some("n3"));
        assert_eq!(Scope::Retry("r1".into()).node(), None);
    }

    #[test]
    fn a_stored_run_mode_reads_as_the_run_bar_word() {
        assert_eq!(Mode::of_stored("dry_run"), "Check only");
        assert_eq!(Mode::of_stored("from_here"), "From here");
        assert_eq!(Mode::of_stored("frame"), "Frame");
        // Removes and node actions are both one-step runs of mode "action".
        assert_eq!(Mode::of_stored("action"), "Action");
        assert_eq!(Mode::of_stored("full"), "Run");
        assert_eq!(Mode::of_stored("something new"), "Run");
    }

    #[test]
    fn a_node_action_names_itself_in_the_run_bar() {
        assert_eq!(Mode::Action(NodeAction::Stop).label(), "Action · Stop");
        assert_eq!(Mode::Action(NodeAction::Install).word(), "Action");
        assert_eq!(Mode::Check.label(), "Check only");
    }
}
