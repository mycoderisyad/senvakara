//! Health along "uses the service of" connections (WF-IMPL-09): a node whose upstream service
//! was not running at its last check says so on its card, in the inspector and in the Run
//! confirmation, apart from its own health; the connection from that service is marked too.
//! Nothing here checks anything: it reads the health already taken (ADR-033).

use std::collections::BTreeMap;

use senvakara_app::workflow::{
    upstream_edge_down, upstream_issues, EdgeKind, HealthState, Upstream,
};
use senvakara_app::{Catalog, Workflow};

use super::geometry::View;
use super::view::{edge_row, title_of};
use crate::{App, WfEdge};

/// The upstream state as the lower-case word used inside a sentence.
fn state_word(state: HealthState) -> &'static str {
    match state {
        HealthState::Running => "running",
        HealthState::Degraded => "degraded",
        HealthState::Stopped => "stopped",
        HealthState::Unknown => "unknown",
    }
}

fn name_of(wf: &Workflow, catalog: &Catalog, id: &str) -> String {
    wf.node(id)
        .map(|n| title_of(n, catalog))
        .unwrap_or_else(|| "a removed node".into())
}

/// What a card adds after its own state: the worst upstream service, and how many more.
pub fn card_text(wf: &Workflow, catalog: &Catalog, issues: &[Upstream]) -> String {
    let Some(first) = issues.first() else {
        return String::new();
    };
    let text = format!(
        "Upstream {} {}",
        name_of(wf, catalog, &first.node_id),
        state_word(first.state)
    );
    match issues.len() - 1 {
        0 => text,
        more => format!("{text} (+{more})"),
    }
}

/// The inspector's sentence: every upstream service that is not running, the worst first,
/// saying when one is reached through another service rather than used directly.
pub fn inspector_text(wf: &Workflow, catalog: &Catalog, issues: &[Upstream]) -> String {
    if issues.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = issues
        .iter()
        .map(|u| {
            let name = name_of(wf, catalog, &u.node_id);
            let state = state_word(u.state);
            if u.distance == 1 {
                format!("{name} is {state}")
            } else {
                format!("{name} is {state} (used through another service)")
            }
        })
        .collect();
    format!(
        "A service this node uses was not running at its last check: {}.",
        parts.join("; ")
    )
}

/// The Run confirmation's line for a step: each service it uses that was not running.
pub fn run_fact(wf: &Workflow, catalog: &Catalog, step: &str, issues: &[Upstream]) -> String {
    let names: Vec<String> = issues
        .iter()
        .map(|u| {
            format!(
                "{} was {}",
                name_of(wf, catalog, &u.node_id),
                state_word(u.state)
            )
        })
        .collect();
    format!(
        "{}: {} at the last check",
        name_of(wf, catalog, step),
        names.join(", ")
    )
}

impl App {
    /// The last checked state of a node, if it was checked.
    fn workflows_state_of(&self, node_id: &str) -> Option<HealthState> {
        self.wf.health.borrow().get(node_id).map(|(h, _)| h.state)
    }

    /// Upstream services that are not running, for every node of `wf` that has one.
    pub(super) fn workflows_upstream(&self, wf: &Workflow) -> BTreeMap<String, Vec<Upstream>> {
        upstream_issues(wf, |id| self.workflows_state_of(id))
    }

    /// A connection row, marked when it starts at a service that is not running.
    pub(super) fn workflows_edge_row(&self, wf: &Workflow, index: usize, view: &View) -> WfEdge {
        let mut row = edge_row(wf, index, view, self.wf.size.get());
        let edge = &wf.edges[index];
        row.down = edge.kind == EdgeKind::DependsOn
            && upstream_edge_down(self.workflows_state_of(&edge.from));
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use senvakara_app::workflow::Node;

    fn wf() -> Workflow {
        let node = |id: &str, title: &str| Node {
            id: id.into(),
            module: "automation.custom_script".into(),
            title: title.into(),
            x: 0.0,
            y: 0.0,
            params: Default::default(),
            binding: None,
            scripts: Default::default(),
        };
        Workflow {
            nodes: vec![
                node("db", "PostgreSQL"),
                node("cache", "Redis"),
                node("app", "Umami"),
            ],
            ..Workflow::default()
        }
    }

    fn up(id: &str, state: HealthState, distance: usize) -> Upstream {
        Upstream {
            node_id: id.into(),
            state,
            distance,
        }
    }

    #[test]
    fn a_card_names_the_worst_upstream_and_counts_the_rest() {
        let catalog = senvakara_app::catalog();
        let one = [up("db", HealthState::Stopped, 1)];
        assert_eq!(
            card_text(&wf(), catalog, &one),
            "Upstream PostgreSQL stopped"
        );
        let two = [
            up("db", HealthState::Stopped, 1),
            up("cache", HealthState::Unknown, 1),
        ];
        assert_eq!(
            card_text(&wf(), catalog, &two),
            "Upstream PostgreSQL stopped (+1)"
        );
        assert_eq!(card_text(&wf(), catalog, &[]), "");
    }

    #[test]
    fn the_run_confirmation_names_the_step_and_each_service() {
        let catalog = senvakara_app::catalog();
        let issues = [
            up("db", HealthState::Stopped, 1),
            up("cache", HealthState::Unknown, 1),
        ];
        assert_eq!(
            run_fact(&wf(), catalog, "app", &issues),
            "Umami: PostgreSQL was stopped, Redis was unknown at the last check"
        );
    }

    #[test]
    fn the_inspector_lists_each_service_worst_first() {
        let catalog = senvakara_app::catalog();
        let issues = [
            up("db", HealthState::Stopped, 2),
            up("cache", HealthState::Degraded, 1),
        ];
        assert_eq!(
            inspector_text(&wf(), catalog, &issues),
            "A service this node uses was not running at its last check: PostgreSQL is stopped \
             (used through another service); Redis is degraded."
        );
        assert_eq!(inspector_text(&wf(), catalog, &[]), "");
    }
}
