//! Health along `depends_on` connections (plan WF §5, WF-IMPL-09): a node
//! that uses a service which is not running is marked, apart from its own
//! health. The walk follows `depends_on` upstream to any depth; a service
//! never checked marks nothing, because nothing is known about it yet.

use crate::graph::{EdgeKind, Workflow};
use crate::health::HealthState;
use std::collections::{BTreeMap, HashSet, VecDeque};

/// A service upstream of a node that was not running when last checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    /// The upstream node.
    pub node_id: String,
    pub state: HealthState,
    /// Connections between the two: 1 for a direct `depends_on`.
    pub distance: usize,
}

/// For every node with at least one upstream service that is Stopped,
/// Degraded or Unknown, those services, worst first (Stopped, Degraded,
/// Unknown), then nearest, then in graph order. `health` gives a node's last
/// checked state, or `None` when it was never checked.
///
/// Cycles are refused by validation; the walk still visits a node once, so a
/// cyclic graph read from disk cannot loop.
pub fn upstream_issues(
    wf: &Workflow,
    health: impl Fn(&str) -> Option<HealthState>,
) -> BTreeMap<String, Vec<Upstream>> {
    let order: BTreeMap<&str, usize> = wf
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let mut out = BTreeMap::new();
    for node in &wf.nodes {
        let mut seen: HashSet<&str> = HashSet::from([node.id.as_str()]);
        let mut queue: VecDeque<(&str, usize)> = VecDeque::from([(node.id.as_str(), 0)]);
        let mut found = Vec::new();
        while let Some((at, depth)) = queue.pop_front() {
            for edge in &wf.edges {
                if edge.kind != EdgeKind::DependsOn || edge.to != at {
                    continue;
                }
                let from = edge.from.as_str();
                if !seen.insert(from) {
                    continue;
                }
                queue.push_back((from, depth + 1));
                if let Some(state) = health(from).filter(|s| *s != HealthState::Running) {
                    found.push(Upstream {
                        node_id: from.to_string(),
                        state,
                        distance: depth + 1,
                    });
                }
            }
        }
        if found.is_empty() {
            continue;
        }
        found.sort_by_key(|u| {
            (
                severity(u.state),
                u.distance,
                order.get(u.node_id.as_str()).copied().unwrap_or(usize::MAX),
            )
        });
        out.insert(node.id.clone(), found);
    }
    out
}

/// Whether a `depends_on` connection starts at a service that is not
/// running, so the canvas marks the connection itself.
pub fn upstream_edge_down(health: Option<HealthState>) -> bool {
    health.is_some_and(|s| s != HealthState::Running)
}

/// Sort key: the worst state first.
fn severity(state: HealthState) -> u8 {
    match state {
        HealthState::Stopped => 0,
        HealthState::Degraded => 1,
        HealthState::Unknown => 2,
        HealthState::Running => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Edge, Node};
    use std::collections::HashMap;

    fn node(id: &str) -> Node {
        Node {
            id: id.into(),
            module: "automation.custom_script".into(),
            title: String::new(),
            x: 0.0,
            y: 0.0,
            params: BTreeMap::new(),
            binding: None,
            scripts: BTreeMap::new(),
            ..Default::default()
        }
    }

    fn uses(from: &str, to: &str) -> Edge {
        Edge {
            from: from.into(),
            to: to.into(),
            kind: EdgeKind::DependsOn,
            when: Default::default(),
        }
    }

    fn graph(ids: &[&str], edges: Vec<Edge>) -> Workflow {
        Workflow {
            nodes: ids.iter().map(|id| node(id)).collect(),
            edges,
            ..Workflow::default()
        }
    }

    fn issues(
        wf: &Workflow,
        states: &[(&str, HealthState)],
    ) -> BTreeMap<String, Vec<(String, HealthState, usize)>> {
        let map: HashMap<&str, HealthState> = states.iter().copied().collect();
        upstream_issues(wf, |id| map.get(id).copied())
            .into_iter()
            .map(|(k, v)| {
                let v = v
                    .into_iter()
                    .map(|u| (u.node_id, u.state, u.distance))
                    .collect();
                (k, v)
            })
            .collect()
    }

    #[test]
    fn a_stopped_service_marks_every_node_down_the_chain() {
        // db -> api -> web: web uses api, api uses db.
        let wf = graph(
            &["db", "api", "web"],
            vec![uses("db", "api"), uses("api", "web")],
        );
        let got = issues(
            &wf,
            &[("db", HealthState::Stopped), ("api", HealthState::Running)],
        );
        assert_eq!(got["api"], vec![("db".into(), HealthState::Stopped, 1)]);
        assert_eq!(got["web"], vec![("db".into(), HealthState::Stopped, 2)]);
        assert!(!got.contains_key("db"), "its own health is not an upstream");
    }

    #[test]
    fn a_node_using_several_services_lists_the_worst_first() {
        // Fan-in: app uses cache, db and queue.
        let wf = graph(
            &["cache", "db", "queue", "app"],
            vec![
                uses("cache", "app"),
                uses("db", "app"),
                uses("queue", "app"),
            ],
        );
        let got = issues(
            &wf,
            &[
                ("cache", HealthState::Unknown),
                ("db", HealthState::Stopped),
                ("queue", HealthState::Degraded),
            ],
        );
        let names: Vec<_> = got["app"].iter().map(|u| u.0.as_str()).collect();
        assert_eq!(names, ["db", "queue", "cache"]);
    }

    #[test]
    fn one_stopped_service_marks_every_node_that_uses_it() {
        // Fan-out: a and b both use db; c uses nothing.
        let wf = graph(
            &["db", "a", "b", "c"],
            vec![uses("db", "a"), uses("db", "b")],
        );
        let got = issues(&wf, &[("db", HealthState::Degraded)]);
        assert_eq!(got.keys().collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn unknown_marks_but_never_checked_does_not() {
        let wf = graph(&["db", "app"], vec![uses("db", "app")]);
        assert_eq!(
            issues(&wf, &[("db", HealthState::Unknown)])["app"],
            vec![("db".into(), HealthState::Unknown, 1)]
        );
        assert!(issues(&wf, &[]).is_empty(), "nothing known, nothing marked");
        assert!(issues(&wf, &[("db", HealthState::Running)]).is_empty());
    }

    #[test]
    fn a_nearer_stopped_service_comes_before_a_farther_one() {
        let wf = graph(
            &["far", "near", "app"],
            vec![uses("far", "near"), uses("near", "app")],
        );
        let got = issues(
            &wf,
            &[
                ("far", HealthState::Stopped),
                ("near", HealthState::Stopped),
            ],
        );
        let names: Vec<_> = got["app"].iter().map(|u| u.0.as_str()).collect();
        assert_eq!(names, ["near", "far"]);
    }

    #[test]
    fn only_uses_connections_carry_health() {
        let mut wf = graph(&["db", "app"], vec![uses("db", "app")]);
        wf.edges[0].kind = EdgeKind::After;
        assert!(issues(&wf, &[("db", HealthState::Stopped)]).is_empty());
    }

    #[test]
    fn a_cycle_read_from_disk_does_not_loop() {
        let wf = graph(&["a", "b"], vec![uses("a", "b"), uses("b", "a")]);
        let got = issues(
            &wf,
            &[("a", HealthState::Stopped), ("b", HealthState::Stopped)],
        );
        assert_eq!(got["a"], vec![("b".into(), HealthState::Stopped, 1)]);
        assert_eq!(got["b"], vec![("a".into(), HealthState::Stopped, 1)]);
    }

    #[test]
    fn a_connection_is_marked_only_when_its_service_is_not_running() {
        assert!(upstream_edge_down(Some(HealthState::Stopped)));
        assert!(upstream_edge_down(Some(HealthState::Unknown)));
        assert!(!upstream_edge_down(Some(HealthState::Running)));
        assert!(!upstream_edge_down(None));
    }
}
