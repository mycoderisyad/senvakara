use super::*;
use senvakara_workflow::{Binding, EdgeKind, Node};
use serde_json::json;

const HOST_ID: &str = "host-id-4711";

fn db() -> Db {
    Db::open_in_memory().unwrap()
}

/// A saved workflow with a bound host and a custom script.
fn saved(db: &Db, name: &str) -> WorkflowView {
    let mut host = Node {
        id: "web".into(),
        module: "host.ssh".into(),
        title: "Production".into(),
        ..Default::default()
    };
    host.binding = Some(Binding::Host {
        host_id: HOST_ID.into(),
    });
    let mut script = Node {
        id: "seed".into(),
        module: "automation.custom_script".into(),
        ..Default::default()
    };
    script.scripts.insert("apply.sh".into(), "echo seed".into());
    let graph = Workflow {
        nodes: vec![host, script],
        edges: vec![senvakara_workflow::Edge {
            from: "seed".into(),
            to: "web".into(),
            kind: EdgeKind::Target,
            when: Default::default(),
        }],
        ..Workflow::default()
    };
    workflows::save(db, None, name.into(), &graph).unwrap()
}

fn names(db: &Db) -> Vec<String> {
    db.list_workflows()
        .unwrap()
        .into_iter()
        .map(|r| r.name)
        .collect()
}

#[test]
fn the_file_name_keeps_safe_characters_only() {
    assert_eq!(
        file_name("Prod stack"),
        "Prod-stack.senvakara-workflow.json"
    );
    assert_eq!(
        file_name("  a/b\\c:d*e?  "),
        "a-b-c-d-e.senvakara-workflow.json"
    );
    assert_eq!(
        file_name("web_01 - eu"),
        "web_01-eu.senvakara-workflow.json"
    );
    assert_eq!(file_name("Zürich Ünï"), "Z-rich-n.senvakara-workflow.json");
    assert_eq!(file_name("..."), "workflow.senvakara-workflow.json");
    assert_eq!(file_name(""), "workflow.senvakara-workflow.json");
    // Windows reads `con.anything` as a device.
    for reserved in ["con", "NUL", "Com1", "lpt9"] {
        assert!(file_name(reserved).starts_with("workflow-"), "{reserved}");
    }
    assert_eq!(file_name("com10"), "com10.senvakara-workflow.json");
    let long = file_name(&"x".repeat(300));
    assert_eq!(long.len(), MAX_FILE_STEM + FILE_SUFFIX.len());
    for name in ["a b", "x.y", "\u{202e}evil", "C:\\x"] {
        let f = file_name(name);
        let stem = f.strip_suffix(FILE_SUFFIX).unwrap();
        assert!(
            stem.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "{f}"
        );
    }
}

#[test]
fn an_export_is_read_from_what_is_saved_and_holds_no_host() {
    let db = db();
    let wf = saved(&db, "Prod stack");
    let exported = export_saved(&db, &wf.id).unwrap();
    assert_eq!(
        exported.suggested_file_name,
        "Prod-stack.senvakara-workflow.json"
    );
    assert!(exported.text.contains("\"senvakara-workflow\""));
    assert!(!exported.text.contains(HOST_ID));
    assert!(!exported.text.contains("binding"));
    assert!(exported.text.contains("echo seed"));
    let missing = export_saved(&db, "wf-missing").unwrap_err();
    assert_eq!(missing.code, ErrorCode::InvalidInput);
}

#[test]
fn an_import_is_saved_as_a_new_workflow_and_returned_with_its_notes() {
    let db = db();
    let original = saved(&db, "Prod stack");
    let text = export_saved(&db, &original.id).unwrap().text;
    let before = workflows::get(&db, &original.id).unwrap();

    let imported = import_as_new(&db, &text).unwrap();
    assert_eq!(imported.record.name, "Prod stack (imported)");
    assert_ne!(imported.record.id, original.id);
    assert_eq!(
        workflows::get(&db, &imported.record.id).unwrap(),
        imported.record
    );
    // The original is exactly as it was.
    assert_eq!(workflows::get(&db, &original.id).unwrap(), before);
    assert_eq!(db.list_workflows().unwrap().len(), 2);
    // No host came along; the script waits for a review.
    let graph = &imported.record.graph;
    assert!(graph.nodes.iter().all(|n| n.binding.is_none()));
    let script = graph.nodes.iter().find(|n| !n.scripts.is_empty()).unwrap();
    assert_eq!(script.unreviewed.len(), 1);
    assert!(imported.notes.iter().any(|n| n.contains("custom script")));
    assert!(imported
        .notes
        .iter()
        .any(|n| n.starts_with("Hosts are not part of the file")));
}

#[test]
fn importing_twice_never_overwrites_and_keeps_names_apart() {
    let db = db();
    let original = saved(&db, "Prod");
    let text = export_saved(&db, &original.id).unwrap().text;
    let first = import_as_new(&db, &text).unwrap().record;
    let second = import_as_new(&db, &text).unwrap().record;
    let third = import_as_new(&db, &text).unwrap().record;
    assert_eq!(
        [
            first.name.as_str(),
            second.name.as_str(),
            third.name.as_str()
        ],
        ["Prod (imported)", "Prod (imported 2)", "Prod (imported 3)"]
    );
    let ids = [&original.id, &first.id, &second.id, &third.id];
    assert!(ids
        .iter()
        .enumerate()
        .all(|(i, a)| ids[i + 1..].iter().all(|b| a != b)));
    assert_eq!(names(&db).len(), 4);
    // A free name stays as it is; the check ignores case.
    let other = Db::open_in_memory().unwrap();
    assert_eq!(import_as_new(&other, &text).unwrap().record.name, "Prod");
    assert_eq!(
        import_as_new(&other, &text).unwrap().record.name,
        "Prod (imported)"
    );
    saved(&other, "PROD (imported 2)");
    assert_eq!(
        import_as_new(&other, &text).unwrap().record.name,
        "Prod (imported 3)"
    );
}

#[test]
fn a_long_name_is_cut_so_the_suffix_still_fits() {
    let long = "n".repeat(MAX_WORKFLOW_NAME_LEN);
    let name = free_name(&long, std::slice::from_ref(&long));
    assert_eq!(name.chars().count(), MAX_WORKFLOW_NAME_LEN);
    assert!(name.ends_with(" (imported)"));
    let db = db();
    saved(&db, &long);
    let text = senvakara_workflow::export_workflow(&Workflow::default(), &long, catalog());
    assert!(import_as_new(&db, &text).is_ok());
}

#[test]
fn a_file_that_is_not_a_workflow_is_refused_and_saves_nothing() {
    let db = db();
    for (text, words) in [
        ("hello", "not a Senvakara workflow"),
        (
            r#"{"format": "senvakara-workflow", "format_version": 9}"#,
            "newer Senvakara",
        ),
    ] {
        let error = import_as_new(&db, text).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains(words), "{}", error.message);
    }
    assert!(db.list_workflows().unwrap().is_empty());
}

#[test]
fn a_template_is_added_to_the_saved_workflow_and_saved() {
    let db = db();
    let wf = saved(&db, "Prod");
    let done = add_template(&db, &wf.id, "docker_host", None, (500.0, 700.0)).unwrap();
    assert_eq!(done.added.len(), 4);
    assert_eq!(done.record.id, wf.id);
    assert_eq!(done.record.name, "Prod");
    assert_eq!(workflows::get(&db, &wf.id).unwrap(), done.record);
    // What was there stays, byte for byte, in front of the new nodes.
    assert_eq!(done.record.graph.nodes[..2], wf.graph.nodes[..]);
    assert_eq!(done.record.graph.nodes.len(), 6);
    for id in &done.added {
        assert!(done.record.graph.node(id).is_some(), "{id}");
        assert!(wf.graph.node(id).is_none(), "{id} was already taken");
    }
    let host = done.record.graph.node(&done.added[0]).unwrap();
    assert_eq!((host.x, host.y), (500.0, 700.0));
}

#[test]
fn a_template_can_join_a_host_that_is_already_there() {
    let db = db();
    let wf = saved(&db, "Prod");
    let done = add_template(&db, &wf.id, "postgres_host", Some("web"), (0.0, 0.0)).unwrap();
    assert_eq!(done.added.len(), 3);
    let on_web = done
        .record
        .graph
        .edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Target && e.to == "web")
        .count();
    assert_eq!(on_web, 4);
}

#[test]
fn a_template_that_cannot_be_added_leaves_the_workflow_alone() {
    let db = db();
    let wf = saved(&db, "Prod");
    let cases = [
        ("wf-missing", "docker_host", None, "does not exist"),
        (
            wf.id.as_str(),
            "no_such_template",
            None,
            "no template called",
        ),
        (
            wf.id.as_str(),
            "docker_host",
            Some("seed"),
            "choose an SSH host",
        ),
        (
            wf.id.as_str(),
            "docker_host",
            Some("ghost"),
            "choose an SSH host",
        ),
    ];
    for (id, template, anchor, words) in cases {
        let error = add_template(&db, id, template, anchor, (0.0, 0.0)).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains(words), "{}", error.message);
    }
    assert_eq!(workflows::get(&db, &wf.id).unwrap(), wf);
}

#[test]
fn the_gallery_lists_the_bundled_templates() {
    let list = templates(catalog());
    let ids: Vec<&str> = list.iter().map(|t| t.id.as_str()).collect();
    for id in ["vps_baseline", "docker_host", "web_server", "postgres_host"] {
        assert!(ids.contains(&id), "{id} missing from {ids:?}");
    }
}

#[test]
fn an_unreadable_saved_graph_is_refused_in_words() {
    let db = db();
    let record = db
        .save_workflow(&senvakara_storage::WorkflowSave {
            id: None,
            name: "Broken".into(),
            graph: json!({"nodes": "not a list"}),
        })
        .unwrap();
    for error in [
        export_saved(&db, &record.id).unwrap_err(),
        add_template(&db, &record.id, "docker_host", None, (0.0, 0.0)).unwrap_err(),
    ] {
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(
            error.message.contains("could not be read"),
            "{}",
            error.message
        );
    }
}
