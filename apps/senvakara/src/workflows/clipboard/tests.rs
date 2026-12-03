//! Tests of copy and paste: fresh ids, kept connections, machines left unbound, secrets left out.

use senvakara_app::workflow::When;

use super::*;
use crate::workflows::edit::{add_node, connect};

fn catalog() -> Catalog {
    Catalog::bundled().unwrap()
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// n1 a host bound to "h1", n2 and n3 scripts that run on it, n2 before n3.
fn graph(c: &Catalog) -> Workflow {
    let mut wf = Workflow::default();
    add_node(&mut wf, "host.ssh", 0.0, 0.0);
    add_node(&mut wf, "automation.custom_script", 300.0, 40.0);
    add_node(&mut wf, "automation.custom_script", 600.0, 80.0);
    wf.nodes[0].binding = Some(Binding::Host {
        host_id: "h1".into(),
    });
    connect(&mut wf, c, "n2", "n1").unwrap();
    connect(&mut wf, c, "n3", "n1").unwrap();
    connect(&mut wf, c, "n2", "n3").unwrap();
    wf
}

#[test]
fn nothing_to_copy_gives_no_fragment() {
    let c = catalog();
    assert!(Fragment::copy(&graph(&c), &c, &ids(&["gone"])).is_none());
    assert!(Fragment::copy(&graph(&c), &c, &[]).is_none());
}

#[test]
fn a_paste_gets_fresh_ids_and_keeps_the_layout_at_the_new_place() {
    let c = catalog();
    let mut wf = graph(&c);
    let fragment = Fragment::copy(&wf, &c, &ids(&["n2", "n3"])).unwrap();
    assert_eq!(fragment.origin(), (300.0, 40.0));
    let added = fragment.paste(&mut wf, (332.0, 72.0)).unwrap();
    assert_eq!(added, ["n4", "n5"]);
    let n4 = wf.node("n4").unwrap();
    let n5 = wf.node("n5").unwrap();
    assert_eq!((n4.x, n4.y, n5.x, n5.y), (332.0, 72.0, 632.0, 112.0));
    // The originals are untouched, and pasting again gives other ids.
    assert_eq!(wf.node("n2").unwrap().x, 300.0);
    assert_eq!(fragment.paste(&mut wf, (0.0, 0.0)).unwrap(), ["n6", "n7"]);
}

#[test]
fn connections_inside_the_copy_follow_it_and_others_stay_behind() {
    let c = catalog();
    let mut wf = graph(&c);
    let fragment = Fragment::copy(&wf, &c, &ids(&["n2", "n3"])).unwrap();
    let before = wf.edges.len();
    fragment.paste(&mut wf, (0.0, 300.0)).unwrap();
    let new: Vec<(&str, &str, EdgeKind)> = wf.edges[before..]
        .iter()
        .map(|e| (e.from.as_str(), e.to.as_str(), e.kind))
        .collect();
    // n4 runs before n5 like n2 before n3, and both run on the original host again.
    assert_eq!(
        new,
        [
            ("n4", "n5", EdgeKind::After),
            ("n4", "n1", EdgeKind::Target),
            ("n5", "n1", EdgeKind::Target),
        ]
    );
}

#[test]
fn an_edge_keeps_its_condition_in_the_copy() {
    let c = catalog();
    let mut wf = graph(&c);
    wf.edges[2].when = When::Failure;
    let fragment = Fragment::copy(&wf, &c, &ids(&["n2", "n3"])).unwrap();
    fragment.paste(&mut wf, (0.0, 300.0)).unwrap();
    let copy = wf
        .edges
        .iter()
        .find(|e| e.from == "n4" && e.to == "n5")
        .unwrap();
    assert_eq!(copy.when, When::Failure);
}

#[test]
fn a_machine_that_is_gone_by_the_paste_is_not_attached() {
    let c = catalog();
    let mut wf = graph(&c);
    let fragment = Fragment::copy(&wf, &c, &ids(&["n2"])).unwrap();
    crate::workflows::edit::delete_node(&mut wf, "n1");
    fragment.paste(&mut wf, (0.0, 300.0)).unwrap();
    assert!(wf.edges.iter().all(|e| e.kind != EdgeKind::Target));
}

#[test]
fn a_copied_host_or_phone_is_not_bound_to_a_machine_but_this_pc_stays_this_pc() {
    let c = catalog();
    let mut wf = graph(&c);
    let phone = add_node(&mut wf, "android.device", 0.0, 200.0);
    wf.nodes.last_mut().unwrap().binding = Some(Binding::Device {
        route_id: "r1".into(),
    });
    let pc = add_node(&mut wf, "host.this_pc", 0.0, 400.0);
    let fragment = Fragment::copy(&wf, &c, &ids(&["n1", phone.as_str(), pc.as_str()])).unwrap();
    let added = fragment.paste(&mut wf, (900.0, 0.0)).unwrap();
    let bindings: Vec<Option<Binding>> = added
        .iter()
        .map(|id| wf.node(id).unwrap().binding.clone())
        .collect();
    assert_eq!(bindings, [None, None, Some(Binding::LocalPc)]);
    // The originals keep theirs.
    assert!(wf.node("n1").unwrap().binding.is_some());
}

#[test]
fn a_secret_setting_is_never_copied_but_the_other_settings_are() {
    let c = catalog();
    let mut wf = Workflow::default();
    let id = add_node(&mut wf, "app.meilisearch", 0.0, 0.0);
    let node = wf.nodes.last_mut().unwrap();
    node.params
        .insert("master_key".into(), "secret-1234".into());
    node.params.insert("port".into(), serde_json::json!(7701));
    let fragment = Fragment::copy(&wf, &c, &ids(&[id.as_str()])).unwrap();
    let added = fragment.paste(&mut wf, (0.0, 200.0)).unwrap();
    let copy = wf.node(&added[0]).unwrap();
    assert!(!copy.params.contains_key("master_key"));
    assert_eq!(copy.params["port"], serde_json::json!(7701));
    // Not even inside the clipboard.
    assert!(!format!("{fragment:?}").contains("secret-1234"));
    // The original keeps its reference.
    assert_eq!(wf.node(&id).unwrap().params["master_key"], "secret-1234");
}

#[test]
fn a_module_the_catalog_no_longer_knows_loses_values_that_look_like_secrets() {
    let c = catalog();
    let mut wf = Workflow::default();
    let id = add_node(&mut wf, "gone.module", 0.0, 0.0);
    let node = wf.nodes.last_mut().unwrap();
    node.params.insert("key".into(), "secret-9".into());
    node.params.insert("name".into(), "web".into());
    let fragment = Fragment::copy(&wf, &c, &ids(&[id.as_str()])).unwrap();
    let added = fragment.paste(&mut wf, (0.0, 0.0)).unwrap();
    let params = &wf.node(&added[0]).unwrap().params;
    assert_eq!(params.keys().collect::<Vec<_>>(), ["name"]);
}

#[test]
fn edited_and_unreviewed_scripts_are_copied_as_they_are() {
    let c = catalog();
    let mut wf = graph(&c);
    let n2 = wf.nodes.iter_mut().find(|n| n.id == "n2").unwrap();
    n2.scripts.insert("apply.sh".into(), "echo hi\n".into());
    n2.unreviewed.insert("apply.sh".into());
    let fragment = Fragment::copy(&wf, &c, &ids(&["n2"])).unwrap();
    let added = fragment.paste(&mut wf, (0.0, 300.0)).unwrap();
    let copy = wf.node(&added[0]).unwrap();
    assert_eq!(copy.scripts["apply.sh"], "echo hi\n");
    assert!(copy.unreviewed.contains("apply.sh"));
}

#[test]
fn values_taken_from_a_copied_node_point_at_its_copy() {
    let c = catalog();
    let mut wf = graph(&c);
    let n3 = wf.nodes.iter_mut().find(|n| n.id == "n3").unwrap();
    n3.inputs.insert("tag".into(), "n2.version".into());
    n3.inputs.insert("host".into(), "n1.address".into());
    let fragment = Fragment::copy(&wf, &c, &ids(&["n2", "n3"])).unwrap();
    let added = fragment.paste(&mut wf, (0.0, 300.0)).unwrap();
    let inputs = &wf.node(&added[1]).unwrap().inputs;
    assert_eq!(inputs["tag"], format!("{}.version", added[0]));
    // n1 was not copied: the copy still reads the original.
    assert_eq!(inputs["host"], "n1.address");
}

#[test]
fn a_paste_that_would_pass_the_node_limit_changes_nothing() {
    let c = catalog();
    let mut wf = Workflow::default();
    for i in 0..MAX_NODES {
        add_node(&mut wf, "automation.custom_script", i as f32, 0.0);
    }
    let fragment = Fragment::copy(&wf, &c, &ids(&["n1"])).unwrap();
    let error = fragment.paste(&mut wf, (0.0, 0.0)).unwrap_err();
    assert!(error.contains("at most 500 nodes"), "{error}");
    assert_eq!(wf.nodes.len(), MAX_NODES);
}

/// n1 and n2 SSH host nodes, n3 a Copy files node on n2 that copies from n1.
fn copy_graph(c: &Catalog) -> Workflow {
    let mut wf = Workflow::default();
    add_node(&mut wf, "host.ssh", 0.0, 0.0);
    add_node(&mut wf, "host.ssh", 0.0, 200.0);
    add_node(&mut wf, "automation.copy_files", 300.0, 200.0);
    connect(&mut wf, c, "n3", "n2").unwrap();
    wf.nodes[2]
        .params
        .insert("from_host".into(), serde_json::json!("n1"));
    wf
}

#[test]
fn a_copied_host_setting_follows_the_copy_of_the_host_node() {
    let c = catalog();
    let mut wf = copy_graph(&c);
    let fragment = Fragment::copy(&wf, &c, &ids(&["n1", "n2", "n3"])).unwrap();
    let added = fragment.paste(&mut wf, (900.0, 0.0)).unwrap();
    let copy = wf.node(&added[2]).unwrap();
    assert_eq!(copy.params["from_host"], serde_json::json!(added[0]));
    // The original still names the original.
    assert_eq!(wf.node("n3").unwrap().params["from_host"], "n1");
}

#[test]
fn a_host_setting_is_cleared_when_its_host_node_was_not_copied() {
    let c = catalog();
    let mut wf = copy_graph(&c);
    // A duplicate of the Copy node alone, as Ctrl+D does.
    let fragment = Fragment::copy(&wf, &c, &ids(&["n3"])).unwrap();
    let added = fragment.paste(&mut wf, (900.0, 0.0)).unwrap();
    assert!(!wf.node(&added[0]).unwrap().params.contains_key("from_host"));
    assert_eq!(wf.node("n3").unwrap().params["from_host"], "n1");
    // Other settings of the node stay.
    wf.nodes[2]
        .params
        .insert("dest_path".into(), serde_json::json!("/srv"));
    let fragment = Fragment::copy(&wf, &c, &ids(&["n3"])).unwrap();
    let added = fragment.paste(&mut wf, (900.0, 300.0)).unwrap();
    assert_eq!(wf.node(&added[0]).unwrap().params["dest_path"], "/srv");
}

#[test]
fn a_host_setting_naming_a_node_that_is_not_copied_never_lands_on_a_reused_id() {
    let c = catalog();
    let wf = copy_graph(&c);
    let fragment = Fragment::copy(&wf, &c, &ids(&["n3"])).unwrap();
    // Paste into a workflow where "n1" is something else entirely.
    let mut other = Workflow::default();
    add_node(&mut other, "automation.custom_script", 0.0, 0.0);
    let added = fragment.paste(&mut other, (0.0, 0.0)).unwrap();
    assert!(!other
        .node(&added[0])
        .unwrap()
        .params
        .contains_key("from_host"));
}
