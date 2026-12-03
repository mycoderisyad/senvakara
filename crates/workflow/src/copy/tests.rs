use super::*;
use crate::graph::{Edge, EdgeKind};
use crate::{plan, Catalog};

const A: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
const B: &str = "60303ae22b998861bce3b28f33eec1be758a213c86c93c076dbe9f558c11c752";

#[test]
fn copy_paths_are_absolute_single_lines_without_dot_dot() {
    assert_eq!(copy_path_problem("Path", "/srv/app/build.tar"), None);
    assert_eq!(copy_path_problem("Path", "/srv/..hidden"), None);
    for bad in [
        "srv/app",
        "",
        "/srv/../etc",
        "/srv/a\nb",
        "/srv/\u{1b}x",
        "/..",
    ] {
        assert!(copy_path_problem("Path", bad).is_some(), "{bad:?}");
    }
    let long = format!("/{}", "a".repeat(MAX_PATH));
    assert!(copy_path_problem("Path", &long).is_some());
}

#[test]
fn checksum_listings_of_a_file_and_a_folder_parse() {
    let file = parse_sums(&format!("{A}  -\n")).unwrap();
    assert_eq!(file["-"], A);
    let tree = parse_sums(&format!(
        "{A}  ./a.txt\n{}  ./sub/b.bin\n\\{A}  ./odd\\nname\n",
        B.to_uppercase()
    ))
    .unwrap();
    assert_eq!(tree.len(), 3);
    assert_eq!(tree["sub/b.bin"], B);
    assert!(tree.contains_key("odd\\nname"));
    for bad in [
        "short  x",
        &format!("{}  x", "z".repeat(64)),
        &format!("{A}x"),
    ] {
        assert!(parse_sums(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_mismatch_or_a_missing_file_is_named_and_extra_files_do_not_count() {
    let source = BTreeMap::from([("a".to_string(), A.to_string())]);
    let mut dest = source.clone();
    dest.insert("extra".into(), B.into());
    assert_eq!(compare_sums(&source, &dest), Ok(1));
    dest.insert("a".into(), B.into());
    assert_eq!(
        compare_sums(&source, &dest),
        Err("a has another SHA-256 at the destination".into())
    );
    assert_eq!(
        compare_sums(&source, &BTreeMap::new()),
        Err("a is missing at the destination".into())
    );
    let one = BTreeMap::from([("-".to_string(), A.to_string())]);
    let other = BTreeMap::from([("-".to_string(), B.to_string())]);
    assert!(compare_sums(&one, &other)
        .unwrap_err()
        .starts_with("the file"));
}

fn node(id: &str, module: &str) -> Node {
    serde_json::from_value(serde_json::json!({ "id": id, "module": module })).unwrap()
}

fn host(id: &str, host_id: &str) -> Node {
    let mut n = node(id, "host.ssh");
    n.binding = Some(Binding::Host {
        host_id: host_id.into(),
    });
    n
}

fn copy_graph(from_host: &str, source: Option<&str>) -> Workflow {
    let mut copy = node("cp", COPY_FILES);
    copy.params
        .insert("from_host".into(), serde_json::json!(from_host));
    if let Some(path) = source {
        copy.params
            .insert("from_path".into(), serde_json::json!(path));
    }
    copy.params
        .insert("dest_path".into(), serde_json::json!("/srv/in"));
    Workflow {
        nodes: vec![host("src", "host-1"), host("dst", "host-2"), copy],
        edges: vec![Edge {
            from: "cp".into(),
            to: "dst".into(),
            kind: EdgeKind::Target,
            when: Default::default(),
        }],
        ..Workflow::default()
    }
}

fn problems(wf: &Workflow) -> Vec<String> {
    match plan(wf, &Catalog::bundled().unwrap()) {
        Ok(_) => Vec::new(),
        Err(problems) => problems.into_iter().map(|p| p.message).collect(),
    }
}

#[test]
fn a_copy_node_names_a_host_node_of_the_workflow_and_both_paths() {
    assert_eq!(
        problems(&copy_graph("src", Some("/srv/out"))),
        Vec::<String>::new()
    );
    let wrong = problems(&copy_graph("cp", Some("/srv/out")));
    assert!(wrong[0].contains("must name an SSH host node"), "{wrong:?}");
    let ghost = problems(&copy_graph("nobody", Some("/srv/out")));
    assert!(ghost[0].contains("must name an SSH host node"), "{ghost:?}");
    let no_source = problems(&copy_graph("src", None));
    assert!(no_source[0].contains("source path"), "{no_source:?}");
    let dots = problems(&copy_graph("src", Some("/srv/../etc/shadow")));
    assert!(dots[0].contains("may not contain .."), "{dots:?}");
}

#[test]
fn a_copy_node_may_take_its_source_from_an_earlier_nodes_output() {
    let mut wf = copy_graph("src", None);
    let mut build = node("build", "automation.custom_script");
    build.scripts.insert("apply.sh".into(), "echo".into());
    wf.permissions.shell = true;
    wf.nodes.push(build);
    wf.edges.push(Edge {
        from: "build".into(),
        to: "src".into(),
        kind: EdgeKind::Target,
        when: Default::default(),
    });
    wf.edges.push(Edge {
        from: "build".into(),
        to: "cp".into(),
        kind: EdgeKind::After,
        when: Default::default(),
    });
    wf.nodes[2]
        .inputs
        .insert(SOURCE_INPUT.into(), "build.artifact".into());
    assert_eq!(problems(&wf), Vec::<String>::new());
}

#[test]
fn a_copy_node_runs_on_an_ssh_host_only() {
    let mut wf = copy_graph("src", Some("/srv/out"));
    let mut pc = node("pc", "host.this_pc");
    pc.binding = Some(Binding::LocalPc);
    wf.nodes.push(pc);
    wf.edges[0].to = "pc".into();
    let found = problems(&wf);
    assert!(
        found.iter().any(|p| p.contains("runs on an SSH host")),
        "{found:?}"
    );
}
