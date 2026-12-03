use super::*;
use crate::workflows::edit::{add_node, connect};

fn catalog() -> Catalog {
    Catalog::bundled().unwrap()
}

fn name_of(id: &str) -> Option<String> {
    match id {
        "web" => Some("Web server".into()),
        "db" => Some("Database box".into()),
        _ => None,
    }
}

/// n1 an SSH host node for "web", n2 another for "db", n3 a Copy files node running on n2.
fn graph(c: &Catalog) -> Workflow {
    let mut wf = Workflow::default();
    add_node(&mut wf, "host.ssh", 0.0, 0.0);
    add_node(&mut wf, "host.ssh", 0.0, 200.0);
    add_node(&mut wf, "automation.copy_files", 300.0, 200.0);
    wf.nodes[0].binding = Some(Binding::Host {
        host_id: "web".into(),
    });
    wf.nodes[1].binding = Some(Binding::Host {
        host_id: "db".into(),
    });
    connect(&mut wf, c, "n3", "n2").unwrap();
    wf
}

#[test]
fn the_picker_offers_the_other_ssh_hosts_by_title_and_host_name_never_its_own() {
    let c = catalog();
    let wf = graph(&c);
    let pick = host_choices(&wf, &c, "n3", name_of);
    assert_eq!(
        pick.choices,
        [("n1".to_string(), "SSH host · Web server".to_string())]
    );
    assert_eq!(pick.note, "");
}

#[test]
fn a_node_standing_for_the_same_host_as_the_target_is_left_out_too() {
    let c = catalog();
    let mut wf = graph(&c);
    let twin = add_node(&mut wf, "host.ssh", 0.0, 400.0);
    wf.nodes.last_mut().unwrap().binding = Some(Binding::Host {
        host_id: "db".into(),
    });
    let pick = host_choices(&wf, &c, "n3", name_of);
    assert!(pick.choices.iter().all(|(id, _)| *id != twin && id != "n2"));
}

#[test]
fn with_one_ssh_host_it_says_to_add_a_second() {
    let c = catalog();
    let mut wf = graph(&c);
    wf.nodes.remove(0);
    wf.edges.retain(|e| e.from != "n1" && e.to != "n1");
    let pick = host_choices(&wf, &c, "n3", name_of);
    assert!(pick.choices.is_empty());
    assert_eq!(pick.note, "Add a second SSH host to copy from.");
}

#[test]
fn a_second_host_node_without_a_host_asks_for_one_instead() {
    let c = catalog();
    let mut wf = graph(&c);
    wf.nodes[0].binding = None;
    let pick = host_choices(&wf, &c, "n3", name_of);
    assert!(pick.choices.is_empty());
    assert_eq!(pick.note, CHOOSE_A_HOST);
}

#[test]
fn a_node_that_runs_nowhere_yet_may_copy_from_any_host_with_a_host() {
    let c = catalog();
    let mut wf = graph(&c);
    wf.edges.clear();
    let pick = host_choices(&wf, &c, "n3", name_of);
    assert_eq!(pick.choices.len(), 2);
    // A host the inventory no longer has is still named, not dropped.
    wf.nodes[1].binding = Some(Binding::Host {
        host_id: "gone".into(),
    });
    let pick = host_choices(&wf, &c, "n3", name_of);
    assert_eq!(pick.choices[1].1, "SSH host · a host no longer in Hosts");
}

#[test]
fn the_confirmation_names_both_hosts_the_relay_and_the_checksum() {
    let (key, text) = copy_fact("Copy build", "Web server", "Database box");
    assert_eq!(key, "Copy");
    assert!(text.contains("from Web server to Database box"));
    assert!(text.contains("relayed through this PC"));
    assert!(text.contains("verified by SHA-256 on both hosts"));
}
