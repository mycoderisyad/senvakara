//! Health along "uses the service of" connections (WF-IMPL-09): a node whose upstream service
//! was not running at its last check says so on its card, in the inspector and in the Run
//! confirmation, apart from its own health; the connection from that service is marked too.
//! Nothing here checks anything: it reads the health already taken (ADR-033). An upstream
//! GitHub repository (WF-IMPL-17) is worded by its CI result ("CI failed"), which the caller
//! passes as `ci` (node id to word); a service keeps the words of its state.

use std::collections::{BTreeMap, HashMap, HashSet};

use senvakara_app::workflow::{
    upstream_edge_down, upstream_issues, EdgeKind, Health, HealthState, Upstream,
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

/// Nodes whose last checked state marks their outgoing "uses the service of" connections.
fn down_nodes<T>(health: &HashMap<String, (Health, T)>) -> HashSet<String> {
    health
        .iter()
        .filter(|(_, (h, _))| upstream_edge_down(Some(h.state)))
        .map(|(id, _)| id.clone())
        .collect()
}

/// What a card adds after its own state: the worst upstream service, and how many more.
pub fn card_text(
    wf: &Workflow,
    catalog: &Catalog,
    issues: &[Upstream],
    ci: &HashMap<String, String>,
) -> String {
    let Some(first) = issues.first() else {
        return String::new();
    };
    let name = name_of(wf, catalog, &first.node_id);
    let text = match ci.get(&first.node_id) {
        Some(word) => format!("Upstream {name}: {word}"),
        None => format!("Upstream {name} {}", state_word(first.state)),
    };
    match issues.len() - 1 {
        0 => text,
        more => format!("{text} (+{more})"),
    }
}

/// The inspector's sentence: every upstream service that is not running, the worst first,
/// saying when one is reached through another service rather than used directly.
pub fn inspector_text(
    wf: &Workflow,
    catalog: &Catalog,
    issues: &[Upstream],
    ci: &HashMap<String, String>,
) -> String {
    if issues.is_empty() {
        return String::new();
    }
    let repos = issues
        .iter()
        .filter(|u| ci.contains_key(&u.node_id))
        .count();
    let parts: Vec<String> = issues
        .iter()
        .map(|u| {
            let name = name_of(wf, catalog, &u.node_id);
            if let Some(word) = ci.get(&u.node_id) {
                return format!("{name} ({word})");
            }
            let state = state_word(u.state);
            if u.distance == 1 {
                format!("{name} is {state}")
            } else {
                format!("{name} is {state} (used through another service)")
            }
        })
        .collect();
    let lead = if repos == issues.len() {
        "A repository this node uses did not have passing CI at its last check"
    } else if repos > 0 {
        "A service or repository this node uses was not healthy at its last check"
    } else {
        "A service this node uses was not running at its last check"
    };
    format!("{lead}: {}.", parts.join("; "))
}

/// The Run confirmation's line for a step: each service it uses that was not running.
pub fn run_fact(
    wf: &Workflow,
    catalog: &Catalog,
    step: &str,
    issues: &[Upstream],
    ci: &HashMap<String, String>,
) -> String {
    let names: Vec<String> = issues
        .iter()
        .map(|u| {
            let name = name_of(wf, catalog, &u.node_id);
            match ci.get(&u.node_id) {
                Some(word) => format!("{name} ({word})"),
                None => format!("{name} was {}", state_word(u.state)),
            }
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

    /// A connection row, marked when it starts at a service that is not running. A card being
    /// dragged takes its end of the curve along (WF-PROD-10).
    pub(super) fn workflows_edge_row(&self, wf: &Workflow, index: usize, view: &View) -> WfEdge {
        let drag = self.wf.drag.borrow();
        let shift = |id: &str| drag.shift(id, view.zoom);
        let mut row = edge_row(wf, index, view, self.wf.size.get(), shift);
        let edge = &wf.edges[index];
        row.down = edge.kind == EdgeKind::DependsOn && self.workflows_is_down(&edge.from);
        row
    }

    /// Whether node `id`'s service was not running at its last check. Read from a set built
    /// once from `health`, so a drag does not look the state up per connection and move.
    fn workflows_is_down(&self, id: &str) -> bool {
        let mut down = self.wf.down.borrow_mut();
        down.get_or_insert_with(|| down_nodes(&self.wf.health.borrow()))
            .contains(id)
    }

    /// The health of some node changed: the dotted connections are worked out again.
    pub(super) fn workflows_health_changed(&self) {
        self.wf.down.take();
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
            ..Default::default()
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
    fn only_services_checked_and_not_running_mark_their_connections() {
        let health = |state| {
            let h = Health {
                state,
                ..Health::unknown("")
            };
            (h, ())
        };
        let map = HashMap::from([
            ("db".to_string(), health(HealthState::Stopped)),
            ("cache".to_string(), health(HealthState::Running)),
            ("queue".to_string(), health(HealthState::Degraded)),
            ("app".to_string(), health(HealthState::Unknown)),
        ]);
        let down = down_nodes(&map);
        assert!(down.contains("db") && down.contains("queue") && down.contains("app"));
        // Running, or never checked: drawn as usual.
        assert!(!down.contains("cache") && !down.contains("web"));
    }

    #[test]
    fn a_card_names_the_worst_upstream_and_counts_the_rest() {
        let catalog = senvakara_app::catalog();
        let one = [up("db", HealthState::Stopped, 1)];
        assert_eq!(
            card_text(&wf(), catalog, &one, &HashMap::new()),
            "Upstream PostgreSQL stopped"
        );
        let two = [
            up("db", HealthState::Stopped, 1),
            up("cache", HealthState::Unknown, 1),
        ];
        assert_eq!(
            card_text(&wf(), catalog, &two, &HashMap::new()),
            "Upstream PostgreSQL stopped (+1)"
        );
        assert_eq!(card_text(&wf(), catalog, &[], &HashMap::new()), "");
    }

    #[test]
    fn the_run_confirmation_names_the_step_and_each_service() {
        let catalog = senvakara_app::catalog();
        let issues = [
            up("db", HealthState::Stopped, 1),
            up("cache", HealthState::Unknown, 1),
        ];
        assert_eq!(
            run_fact(&wf(), catalog, "app", &issues, &HashMap::new()),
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
            inspector_text(&wf(), catalog, &issues, &HashMap::new()),
            "A service this node uses was not running at its last check: PostgreSQL is stopped \
             (used through another service); Redis is degraded."
        );
        assert_eq!(inspector_text(&wf(), catalog, &[], &HashMap::new()), "");
    }

    /// "db" stands for a repository whose CI failed in these tests.
    fn ci() -> HashMap<String, String> {
        HashMap::from([("db".to_string(), "CI failed".to_string())])
    }

    #[test]
    fn a_repository_upstream_is_worded_by_its_ci_not_as_stopped() {
        let catalog = senvakara_app::catalog();
        let one = [up("db", HealthState::Stopped, 1)];
        assert_eq!(
            card_text(&wf(), catalog, &one, &ci()),
            "Upstream PostgreSQL: CI failed"
        );
        let two = [
            up("db", HealthState::Stopped, 1),
            up("cache", HealthState::Unknown, 1),
        ];
        assert_eq!(
            card_text(&wf(), catalog, &two, &ci()),
            "Upstream PostgreSQL: CI failed (+1)"
        );
        assert_eq!(
            run_fact(&wf(), catalog, "app", &two, &ci()),
            "Umami: PostgreSQL (CI failed), Redis was unknown at the last check"
        );
    }

    #[test]
    fn the_inspector_leads_with_what_was_wrong_for_repositories_and_services() {
        let catalog = senvakara_app::catalog();
        let repo_only = [up("db", HealthState::Stopped, 1)];
        assert_eq!(
            inspector_text(&wf(), catalog, &repo_only, &ci()),
            "A repository this node uses did not have passing CI at its last check: PostgreSQL (CI failed)."
        );
        let both = [
            up("db", HealthState::Stopped, 1),
            up("cache", HealthState::Degraded, 1),
        ];
        assert_eq!(
            inspector_text(&wf(), catalog, &both, &ci()),
            "A service or repository this node uses was not healthy at its last check: PostgreSQL (CI failed); Redis is degraded."
        );
    }
}
