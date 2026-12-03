use super::*;
use crate::graph::{EdgeKind, When};
use serde_json::json;
use std::collections::HashSet;

/// A graph as version 1 stored it: no `when`, no run settings, no groups.
fn v1_fixture() -> Value {
    json!({
        "version": 1,
        "nodes": [
            {"id": "h1", "module": "host.ssh", "title": "Web", "x": 10.0, "y": 20.0,
             "binding": {"kind": "host", "host_id": "host-1"}},
            {"id": "s1", "module": "automation.custom_script", "x": 300.0, "y": 20.0,
             "params": {"as_root": true}, "scripts": {"apply.sh": "echo hi"}},
            {"id": "s2", "module": "automation.wait", "x": 600.0, "y": 20.0,
             "params": {"seconds": 5}}
        ],
        "edges": [
            {"from": "s1", "to": "h1", "kind": "target"},
            {"from": "s1", "to": "s2", "kind": "after"}
        ],
        "permissions": {"root": true, "shell": true},
        "viewport": {"x": -5.0, "y": 7.0, "zoom": 1.5}
    })
}

fn ids(wf: &Workflow) -> Vec<&str> {
    wf.nodes.iter().map(|n| n.id.as_str()).collect()
}

#[test]
fn a_v1_graph_loads_with_the_same_nodes_and_edges() {
    let fixture = v1_fixture();
    let raw: Workflow = serde_json::from_value(fixture.clone()).unwrap();
    let loaded = load_graph(fixture).unwrap();
    assert_eq!(loaded.version, 2);
    assert_eq!(loaded.nodes, raw.nodes);
    assert_eq!(loaded.edges, raw.edges);
    assert_eq!(loaded.permissions, raw.permissions);
    assert_eq!(loaded.viewport, raw.viewport);
    assert!(loaded.edges.iter().all(|e| e.when == When::Success));
    assert!(loaded.groups.is_empty());

    // Saved again, it is a version 2 graph that loads back unchanged.
    let text = serde_json::to_string(&loaded).unwrap();
    assert!(text.contains(r#""version":2"#), "{text}");
    assert_eq!(load_graph_str(&text).unwrap(), loaded);
}

#[test]
fn a_graph_without_a_version_is_read_as_version_1() {
    let mut fixture = v1_fixture();
    fixture.as_object_mut().unwrap().remove("version");
    let loaded = load_graph(fixture).unwrap();
    assert_eq!(loaded.version, 2);
    assert_eq!(ids(&loaded), ["h1", "s1", "s2"]);
    assert_eq!(load_graph(json!({})).unwrap(), Workflow::default());
}

#[test]
fn a_graph_from_a_newer_senvakara_is_refused() {
    let mut fixture = v1_fixture();
    fixture["version"] = json!(3);
    let error = load_graph(fixture).unwrap_err();
    assert_eq!(error, LoadError::Newer);
    assert_eq!(
        error.to_string(),
        "this workflow was made by a newer Senvakara"
    );
    assert_eq!(
        load_graph_str(r#"{"version": 99, "nodes": 5}"#).unwrap_err(),
        LoadError::Newer
    );
}

#[test]
fn a_graph_that_is_not_a_workflow_is_unreadable() {
    assert!(matches!(
        load_graph_str("not json"),
        Err(LoadError::Unreadable(_))
    ));
    assert!(matches!(
        load_graph(json!({"version": "two"})),
        Err(LoadError::Unreadable(_))
    ));
    assert!(matches!(
        load_graph(json!({"version": 1, "nodes": [{"module": "x"}]})),
        Err(LoadError::Unreadable(_))
    ));
}

#[test]
fn a_v2_graph_is_read_as_it_is() {
    let wf = load_graph(json!({
        "version": 2,
        "nodes": [{"id": "a", "module": "automation.wait", "timeout_secs": 90,
                   "retry": {"max": 2, "backoff_secs": 10}, "continue_on_error": true}],
        "edges": [{"from": "a", "to": "b", "kind": "after", "when": "always"}],
        "groups": [{"id": "g", "title": "T", "color": 3, "x": 0, "y": 0, "w": 50, "h": 40}]
    }))
    .unwrap();
    assert_eq!(wf.nodes[0].timeout_secs, Some(90));
    assert!(wf.nodes[0].continue_on_error);
    assert_eq!(wf.edges[0].when, When::Always);
    assert_eq!(wf.groups.len(), 1);
}

#[test]
fn a_v2_graph_keeps_an_unsafe_id_for_validation_to_report() {
    let wf = load_graph(json!({
        "version": 2,
        "nodes": [{"id": "../x", "module": "automation.wait"}]
    }))
    .unwrap();
    assert_eq!(ids(&wf), ["../x"]);
}

#[test]
fn an_unsafe_id_is_renamed_and_its_connections_follow() {
    let wf = load_graph(json!({
        "version": 1,
        "nodes": [
            {"id": "h", "module": "host.ssh"},
            {"id": "../x", "module": "automation.wait"},
            {"id": "a b/c", "module": "automation.wait"}
        ],
        "edges": [
            {"from": "../x", "to": "h", "kind": "target"},
            {"from": "../x", "to": "a b/c", "kind": "after"},
            {"from": "a b/c", "to": "h", "kind": "target"}
        ]
    }))
    .unwrap();
    assert_eq!(ids(&wf), ["h", "___x", "a_b_c"]);
    assert!(wf.nodes.iter().all(|n| valid_id(&n.id)));
    let ends: Vec<(&str, &str, EdgeKind)> = wf
        .edges
        .iter()
        .map(|e| (e.from.as_str(), e.to.as_str(), e.kind))
        .collect();
    assert_eq!(
        ends,
        [
            ("___x", "h", EdgeKind::Target),
            ("___x", "a_b_c", EdgeKind::After),
            ("a_b_c", "h", EdgeKind::Target),
        ]
    );
}

#[test]
fn a_renamed_id_never_collides_with_another_node() {
    let wf = load_graph(json!({
        "nodes": [
            {"id": "a_b", "module": "automation.wait"},
            {"id": "a b", "module": "automation.wait"},
            {"id": "a/b", "module": "automation.wait"},
            {"id": "", "module": "automation.wait"},
            {"id": "node", "module": "automation.wait"},
            {"id": "é", "module": "automation.wait"}
        ]
    }))
    .unwrap();
    assert_eq!(ids(&wf), ["a_b", "a_b_2", "a_b_3", "node_2", "node", "_"]);
}

#[test]
fn an_overlong_id_is_cut_to_fit_even_with_a_suffix() {
    let long = "x".repeat(70);
    let cut = format!("{}/", "y".repeat(63));
    let wf = load_graph(json!({
        "nodes": [
            {"id": long, "module": "automation.wait"},
            {"id": cut, "module": "automation.wait"},
            {"id": "y".repeat(63) + "?", "module": "automation.wait"}
        ]
    }))
    .unwrap();
    assert!(wf.nodes.iter().all(|n| valid_id(&n.id)), "{:?}", ids(&wf));
    assert_eq!(wf.nodes[0].id, "x".repeat(64));
    let unique: HashSet<&str> = ids(&wf).into_iter().collect();
    assert_eq!(unique.len(), 3);
}

#[test]
fn two_nodes_that_share_an_unsafe_id_each_get_their_own() {
    let wf = load_graph(json!({
        "nodes": [
            {"id": "a.b", "module": "automation.wait"},
            {"id": "a.b", "module": "automation.wait"}
        ],
        "edges": [{"from": "a.b", "to": "a.b", "kind": "after"}]
    }))
    .unwrap();
    assert_eq!(ids(&wf), ["a_b", "a_b_2"]);
    // The connection follows the first node.
    assert_eq!(wf.edges[0].from, "a_b");
}

#[test]
fn review_marks_that_name_nothing_are_dropped_on_load() {
    let wf = load_graph(json!({
        "version": 2,
        "nodes": [{
            "id": "d",
            "module": "deployment.github_deploy",
            "scripts": {"apply.sh": "echo mine"},
            "params": {"command": "make"},
            "unreviewed": ["apply.sh", "check.sh", "param:command", "param:unit"]
        }]
    }))
    .unwrap();
    let marks: Vec<&str> = wf.nodes[0].unreviewed.iter().map(String::as_str).collect();
    assert_eq!(marks, ["apply.sh", "param:command"]);
}
