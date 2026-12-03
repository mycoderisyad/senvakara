use senvakara_app::workflow::Binding;

use super::*;
use crate::workflows::edit::{add_node, connect};

fn catalog() -> Catalog {
    Catalog::bundled().unwrap()
}

/// n1 a host; n2, n3 and n4 custom scripts on it; n2 runs before n3, n3 before n4; n5 is a
/// script that waits for nothing.
fn graph(c: &Catalog) -> Workflow {
    let mut wf = Workflow::default();
    add_node(&mut wf, "host.ssh", 0.0, 0.0);
    for i in 0..4 {
        add_node(&mut wf, "automation.custom_script", 300.0, 100.0 * i as f32);
    }
    wf.nodes[0].binding = Some(Binding::Host {
        host_id: "h1".into(),
    });
    for id in ["n2", "n3", "n4", "n5"] {
        connect(&mut wf, c, id, "n1").unwrap();
    }
    connect(&mut wf, c, "n2", "n3").unwrap();
    connect(&mut wf, c, "n3", "n4").unwrap();
    wf
}

fn taken(names: &[&str]) -> BTreeMap<String, String> {
    names
        .iter()
        .map(|n| (n.to_string(), "n2.version".to_string()))
        .collect()
}

#[test]
fn the_script_reads_an_input_as_its_name_in_capitals_after_sv_in() {
    assert_eq!(variable("version"), "SV_IN_VERSION");
    assert_eq!(variable("db_url2"), "SV_IN_DB_URL2");
}

#[test]
fn a_good_name_has_no_problem_and_each_bad_one_says_why() {
    let none = taken(&[]);
    assert_eq!(name_problem("db_url2", &none), None);
    let long = "a".repeat(32);
    assert_eq!(name_problem(&long, &none), None);
    for (name, word) in [
        ("", "Give the input a name"),
        ("2fast", "Start the name with a lowercase letter"),
        ("Upper", "Start the name with a lowercase letter"),
        ("has space", "Use only lowercase letters, digits and _"),
        ("a-b", "Use only lowercase letters, digits and _"),
        (&"a".repeat(33), "Use at most 32 characters"),
    ] {
        let problem = name_problem(name, &none).unwrap_or_else(|| panic!("{name:?} passed"));
        assert!(problem.starts_with(word), "{name:?}: {problem}");
        assert!(problem.ends_with('.'));
    }
}

#[test]
fn a_name_the_node_already_uses_is_refused() {
    let problem = name_problem("version", &taken(&["version"])).unwrap();
    assert_eq!(problem, "This node already has an input named version.");
    assert_eq!(name_problem("address", &taken(&["version"])), None);
}

#[test]
fn a_value_name_follows_the_rule_of_what_a_script_can_print() {
    assert_eq!(key_problem("version"), None);
    assert!(key_problem("").unwrap().starts_with("Choose a value"));
    assert!(key_problem("Version").is_some());
    assert!(key_problem("a b").is_some());
    assert!(key_problem(&"k".repeat(33)).is_some());
}

#[test]
fn only_nodes_this_one_waits_for_are_offered_directly_or_not() {
    let c = catalog();
    let wf = graph(&c);
    let ids = |id: &str| -> Vec<String> {
        upstream_nodes(&wf, &c, id)
            .into_iter()
            .map(|(n, _)| n)
            .collect()
    };
    assert_eq!(ids("n4"), ["n2", "n3"]);
    assert_eq!(ids("n3"), ["n2"]);
    assert!(ids("n2").is_empty());
    // A node that waits for nothing has no one to read from, and the host never counts.
    assert!(ids("n5").is_empty());
    let (_, label) = &upstream_nodes(&wf, &c, "n3")[0];
    assert_eq!(label, "Custom script (Automation)");
}

#[test]
fn a_node_that_runs_after_this_one_is_not_offered_and_a_removed_node_is_named_as_such() {
    let c = catalog();
    let wf = graph(&c);
    assert!(!upstream_nodes(&wf, &c, "n2").iter().any(|(n, _)| n == "n3"));
    assert_eq!(
        source_text(&wf, &c, "n2.version"),
        "Custom script, value version"
    );
    assert_eq!(
        source_text(&wf, &c, "gone.version"),
        "a removed node, value version"
    );
}

#[test]
fn an_input_is_stored_as_node_dot_value_and_removed_again() {
    let c = catalog();
    let mut wf = graph(&c);
    add_input(&mut wf, &c, "n4", "version", "n2", "version").unwrap();
    assert_eq!(wf.node("n4").unwrap().inputs["version"], "n2.version");
    remove_input(&mut wf, "n4", "version");
    assert!(wf.node("n4").unwrap().inputs.is_empty());
}

#[test]
fn an_input_from_a_node_that_does_not_run_first_is_refused_and_nothing_changes() {
    let c = catalog();
    let mut wf = graph(&c);
    let before = wf.clone();
    let problem = add_input(&mut wf, &c, "n2", "version", "n4", "version").unwrap_err();
    assert_eq!(problem, "Choose a node that runs before this one.");
    assert!(add_input(&mut wf, &c, "n4", "Bad", "n2", "version").is_err());
    assert!(add_input(&mut wf, &c, "n4", "version", "n2", "").is_err());
    assert!(add_input(&mut wf, &c, "gone", "version", "n2", "version").is_err());
    assert_eq!(wf, before);
}

#[test]
fn a_second_input_with_the_same_name_is_refused() {
    let c = catalog();
    let mut wf = graph(&c);
    add_input(&mut wf, &c, "n4", "version", "n2", "version").unwrap();
    assert!(add_input(&mut wf, &c, "n4", "version", "n3", "other").is_err());
    assert_eq!(wf.node("n4").unwrap().inputs["version"], "n2.version");
}

#[test]
fn a_copy_node_that_takes_its_source_path_from_an_input_forgets_the_typed_path() {
    let c = catalog();
    let mut wf = graph(&c);
    let copy = add_node(&mut wf, "automation.copy_files", 600.0, 0.0);
    connect(&mut wf, &c, &copy, "n1").unwrap();
    connect(&mut wf, &c, "n2", &copy).unwrap();
    wf.nodes
        .iter_mut()
        .find(|n| n.id == copy)
        .unwrap()
        .params
        .insert("from_path".into(), serde_json::json!("/srv/a"));
    add_input(&mut wf, &c, &copy, "from_path", "n2", "path").unwrap();
    let node = wf.node(&copy).unwrap();
    assert_eq!(node.inputs["from_path"], "n2.path");
    assert!(!node.params.contains_key("from_path"));
}

#[test]
fn declared_outputs_come_from_the_manifest_in_order() {
    let c = catalog();
    let mut wf = graph(&c);
    let copy = add_node(&mut wf, "automation.copy_files", 600.0, 0.0);
    let found = declared_outputs(&wf, &c, &copy);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].key, "path");
    assert!(found[0].last_value.is_none());
    assert!(declared_outputs(&wf, &c, "gone").is_empty());
}
