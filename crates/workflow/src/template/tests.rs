use super::*;
use crate::graph::{Binding, Permissions};
use crate::{plan, validate, Catalog};
use serde_json::json;

fn catalog() -> Catalog {
    Catalog::bundled().unwrap()
}

fn plain(id: &str, module: &str, x: f32, y: f32) -> Node {
    Node {
        id: id.into(),
        module: module.into(),
        x,
        y,
        ..Node::default()
    }
}

fn link(from: &str, to: &str, kind: EdgeKind) -> Edge {
    edge(from, to, kind, None)
}

/// Today's result, spelled out node by node. The registry must keep it.
fn expected(host: Option<(&str, f32, f32)>, first_free: usize) -> Workflow {
    let mut wf = Workflow::default();
    let (host_id, hx, hy) = match host {
        Some((id, x, y)) => (id.to_string(), x, y),
        None => {
            wf.nodes.push(plain("n1", "host.ssh", 100.0, 50.0));
            ("n1".to_string(), 100.0, 50.0)
        }
    };
    let mut previous: Option<String> = None;
    for (i, module) in VPS_BASELINE.iter().enumerate() {
        let id = format!("n{}", first_free + i);
        wf.nodes
            .push(plain(&id, module, hx + i as f32 * 260.0, hy + 150.0));
        wf.edges.push(link(&id, &host_id, EdgeKind::Target));
        if let Some(prev) = previous.replace(id.clone()) {
            wf.edges.push(link(&prev, &id, EdgeKind::After));
        }
    }
    wf
}

#[test]
fn the_baseline_result_is_pinned_node_by_node() {
    let mut fresh = Workflow::default();
    let added = add_vps_baseline(&mut fresh, None, 100.0, 50.0).unwrap();
    assert_eq!(added, ["n1", "n2", "n3", "n4", "n5", "n6", "n7"]);
    assert_eq!(fresh, expected(None, 2));

    let mut joined = Workflow::default();
    joined.nodes.push(plain("n1", "host.ssh", 40.0, 80.0));
    joined.nodes.push(plain("n2", "automation.wait", 0.0, 0.0));
    let before = joined.nodes.clone();
    let added = add_vps_baseline(&mut joined, Some("n1"), 999.0, 999.0).unwrap();
    assert_eq!(added, ["n3", "n4", "n5", "n6", "n7", "n8"]);
    let mut want = expected(Some(("n1", 40.0, 80.0)), 3);
    want.nodes.splice(0..0, before);
    assert_eq!(joined, want);

    // The refusals keep their words and leave the graph alone.
    let snapshot = joined.clone();
    for host in [Some("n2"), Some("missing")] {
        let error = add_vps_baseline(&mut joined, host, 0.0, 0.0).unwrap_err();
        assert_eq!(error, "choose an SSH host node for the baseline");
    }
    assert_eq!(joined, snapshot);
}

#[test]
fn the_baseline_runs_in_order_once_its_settings_and_permissions_are_given() {
    let catalog = catalog();
    let mut wf = Workflow::default();
    let added = add_vps_baseline(&mut wf, None, 0.0, 0.0).unwrap();
    assert_eq!(added.len(), 7);
    // A fresh template asks for a machine, settings and permissions.
    assert!(validate(&wf, &catalog).is_err());

    let host = &added[0];
    wf.nodes[0].binding = Some(Binding::Host {
        host_id: "host-1".into(),
    });
    let user = added[2].clone();
    let n = wf.nodes.iter_mut().find(|n| n.id == user).unwrap();
    n.params.insert("username".into(), json!("deploy"));
    n.params.insert(
        "public_key".into(),
        json!("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGq0dZ1u0Tqk3gJvGQ1m0nI2x8C7w3m1d2Rk0b4y0aBc me@pc"),
    );
    wf.permissions = Permissions {
        root: true,
        shell: false,
        install: true,
        network: true,
    };
    let p = plan(&wf, &catalog).expect("runnable baseline");
    let modules: Vec<&str> = p.steps.iter().map(|s| s.module.as_str()).collect();
    assert_eq!(modules, VPS_BASELINE);
    assert!(p.steps.iter().all(|s| s.target
        == Binding::Host {
            host_id: "host-1".into()
        }));
    assert!(wf.node(host).is_some());
}

#[test]
fn the_baseline_can_join_a_host_already_on_the_canvas() {
    let mut wf = Workflow::default();
    wf.nodes.push(plain("n1", "host.ssh", 40.0, 80.0));
    wf.nodes.push(plain("n2", "automation.wait", 0.0, 0.0));
    let added = add_vps_baseline(&mut wf, Some("n1"), 0.0, 0.0).unwrap();
    assert_eq!(added.len(), 6);
    assert!(!added.contains(&"n1".to_string()) && !added.contains(&"n2".to_string()));
    let first = wf.node(&added[0]).unwrap();
    assert_eq!((first.x, first.y), (40.0, 230.0));
    assert!(add_vps_baseline(&mut wf, Some("n2"), 0.0, 0.0).is_err());
    assert!(add_vps_baseline(&mut wf, Some("missing"), 0.0, 0.0).is_err());
}

#[test]
fn the_baseline_file_lists_the_modules_of_the_constant() {
    let t = find("vps_baseline", &catalog()).unwrap();
    let steps: Vec<&str> = t
        .nodes
        .iter()
        .filter(|n| n.module != "host.ssh")
        .map(|n| n.module.as_str())
        .collect();
    assert_eq!(steps, VPS_BASELINE);
}

#[test]
fn every_bundled_template_passes_its_checks() {
    let catalog = catalog();
    assert!(!file::bundled().is_empty());
    for (name, text) in file::bundled() {
        if let Err(reason) = file::parse(name, text, &catalog) {
            panic!("{reason}");
        }
    }
    let listed: Vec<String> = templates(&catalog).into_iter().map(|t| t.id).collect();
    assert_eq!(
        listed,
        ["docker_host", "postgres_host", "vps_baseline", "web_server"]
    );
}

#[test]
fn the_gallery_lists_what_each_template_adds() {
    let list = templates(&catalog());
    let count = |id: &str| list.iter().find(|t| t.id == id).unwrap().nodes;
    assert_eq!(count("vps_baseline"), 7);
    assert_eq!(count("docker_host"), 4);
    assert_eq!(count("web_server"), 5);
    assert_eq!(count("postgres_host"), 4);
    assert!(list
        .iter()
        .all(|t| !t.name.is_empty() && !t.summary.is_empty() && !t.category.is_empty()));
}

/// The problems a fresh template is allowed to show: a machine to choose, a
/// setting to fill in, a permission to turn on.
fn is_expected_gap(message: &str) -> bool {
    message.starts_with("choose ")
        || message.contains(" is required")
        || message.contains("permission for this workflow")
        || message.starts_with("connect this node")
}

#[test]
fn a_fresh_template_has_no_structural_problems() {
    let catalog = catalog();
    for info in templates(&catalog) {
        let mut wf = Workflow::default();
        let added = instantiate(&info.id, &mut wf, &catalog, None, (0.0, 0.0)).unwrap();
        assert_eq!(added.len(), info.nodes, "{}", info.id);
        assert_eq!(wf.nodes.len(), info.nodes, "{}", info.id);
        assert_eq!(wf.permissions, Permissions::default(), "{}", info.id);
        let problems = validate(&wf, &catalog).unwrap_err();
        for p in &problems {
            assert!(is_expected_gap(&p.message), "{}: {}", info.id, p.message);
        }
        assert!(
            problems.iter().any(|p| p.message.starts_with("choose ")),
            "{} asks for a machine",
            info.id
        );
    }
}

#[test]
fn the_simple_templates_run_once_a_host_and_the_permissions_are_given() {
    let catalog = catalog();
    for id in ["docker_host", "web_server", "postgres_host"] {
        let mut wf = Workflow::default();
        let added = instantiate(id, &mut wf, &catalog, None, (0.0, 0.0)).unwrap();
        wf.nodes[0].binding = Some(Binding::Host {
            host_id: "host-1".into(),
        });
        wf.permissions = Permissions {
            root: true,
            shell: false,
            install: true,
            network: true,
        };
        let p = plan(&wf, &catalog).unwrap_or_else(|e| panic!("{id}: {e:?}"));
        assert_eq!(p.steps.len(), added.len() - 1, "{id}");
    }
}

#[test]
fn templates_run_their_steps_in_the_order_the_file_gives() {
    let catalog = catalog();
    let order = |id: &str| {
        let mut wf = Workflow::default();
        instantiate(id, &mut wf, &catalog, None, (0.0, 0.0)).unwrap();
        wf.nodes[0].binding = Some(Binding::Host {
            host_id: "h".into(),
        });
        wf.permissions = Permissions {
            root: true,
            install: true,
            network: true,
            ..Permissions::default()
        };
        let p = plan(&wf, &catalog).unwrap();
        p.steps.iter().map(|s| s.module.clone()).collect::<Vec<_>>()
    };
    assert_eq!(
        order("docker_host"),
        [
            "security.system_update",
            "runtime.docker",
            "networking.firewall"
        ]
    );
    assert_eq!(
        order("web_server"),
        [
            "security.system_update",
            "networking.nginx",
            "networking.firewall",
            "security.fail2ban"
        ]
    );
    assert_eq!(
        order("postgres_host"),
        [
            "security.system_update",
            "database.postgresql",
            "networking.firewall"
        ]
    );
}

#[test]
fn the_web_firewall_opens_the_web_ports_and_nothing_is_secret() {
    let catalog = catalog();
    let mut wf = Workflow::default();
    instantiate("web_server", &mut wf, &catalog, None, (0.0, 0.0)).unwrap();
    let firewall = wf
        .nodes
        .iter()
        .find(|n| n.module == "networking.firewall")
        .unwrap();
    assert_eq!(firewall.params["allow"], json!("80/tcp, 443/tcp"));
    for n in &wf.nodes {
        assert!(n.binding.is_none() && n.scripts.is_empty(), "{}", n.module);
    }
}

#[test]
fn a_template_lands_at_the_origin_beside_what_is_there_and_touches_nothing() {
    let catalog = catalog();
    let mut wf = Workflow::default();
    wf.nodes.push(plain("n1", "host.ssh", 5.0, 5.0));
    wf.nodes.push(plain("n3", "automation.wait", 9.0, 9.0));
    wf.edges.push(link("n3", "n1", EdgeKind::Target));
    let before = wf.clone();
    let added = instantiate("docker_host", &mut wf, &catalog, None, (400.4, 600.6)).unwrap();
    assert_eq!(added, ["n2", "n4", "n5", "n6"]);
    assert_eq!(wf.nodes[..2], before.nodes[..]);
    assert_eq!(wf.edges[0], before.edges[0]);
    // The top left corner is the origin, rounded; the machine comes first.
    let host = wf.node("n2").unwrap();
    assert_eq!((host.x, host.y), (400.0, 601.0));
    let steps: Vec<&Node> = added[1..].iter().map(|id| wf.node(id).unwrap()).collect();
    assert!(steps.windows(2).all(|w| w[0].x < w[1].x));
    assert!(steps.iter().all(|n| n.x > host.x));
}

#[test]
fn a_template_can_join_a_machine_only_when_asked_and_only_the_right_kind() {
    let catalog = catalog();
    let mut wf = Workflow::default();
    wf.nodes.push(plain("h", "host.ssh", 100.0, 100.0));
    wf.nodes.push(plain("w", "automation.wait", 0.0, 0.0));
    let before = wf.clone();
    for bad in ["w", "missing"] {
        let error =
            instantiate("web_server", &mut wf, &catalog, Some(bad), (0.0, 0.0)).unwrap_err();
        assert_eq!(error, TemplateError::ChooseAnchor("an SSH host"));
        assert_eq!(wf, before);
    }
    let added = instantiate("web_server", &mut wf, &catalog, Some("h"), (0.0, 0.0)).unwrap();
    assert_eq!(added.len(), 4);
    assert_eq!(wf.nodes.len(), 6);
    let targets = wf
        .edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Target && e.to == "h")
        .count();
    assert_eq!(targets, 4);
    assert!(wf.node("h").unwrap().binding.is_none());
}

#[test]
fn an_unknown_template_is_refused_in_words() {
    let mut wf = Workflow::default();
    let error = instantiate("nope", &mut wf, &catalog(), None, (0.0, 0.0)).unwrap_err();
    assert_eq!(error, TemplateError::Unknown("nope".into()));
    assert_eq!(error.to_string(), "there is no template called nope");
    assert!(wf.nodes.is_empty());
}

const HEAD: &str = "id = \"t\"\nname = \"T\"\nsummary = \"S\"\ncategory = \"C\"\n";
const HOST: &str = "\n[[nodes]]\nkey = \"host\"\nmodule = \"host.ssh\"\n";

fn action(key: &str, module: &str, extra: &str) -> String {
    format!("\n[[nodes]]\nkey = \"{key}\"\nmodule = \"{module}\"\non = \"host\"\n{extra}")
}

fn order(from: &str, to: &str, kind: &str) -> String {
    format!("\n[[edges]]\nfrom = \"{from}\"\nto = \"{to}\"\nkind = \"{kind}\"\n")
}

fn parse_t(body: &str) -> Result<Template, String> {
    file::parse("t.toml", &format!("{HEAD}{body}"), &catalog())
}

#[test]
fn a_small_valid_file_is_accepted() {
    let body = format!(
        "{HOST}{}{}{}",
        action("a", "security.system_update", ""),
        action(
            "b",
            "security.fail2ban",
            "\n[nodes.params]\nmax_retry = 3\n"
        ),
        order("a", "b", "after")
    );
    let t = parse_t(&body).unwrap();
    assert_eq!(t.nodes.len(), 3);
}

#[test]
fn a_broken_file_is_refused_and_the_message_names_the_file() {
    let a = action("a", "security.system_update", "");
    let cases: Vec<(String, &str)> = vec![
        (
            format!("{HOST}{}", action("a", "security.nope", "")),
            "unknown module",
        ),
        (
            format!(
                "{HOST}{}",
                action("a", "security.fail2ban", "\n[nodes.params]\nbogus = 1\n")
            ),
            "no such setting",
        ),
        (
            format!(
                "{HOST}{}",
                action(
                    "a",
                    "app.meilisearch",
                    "\n[nodes.params]\nmaster_key = \"x\"\n"
                )
            ),
            "secret",
        ),
        (format!("{HOST}{a}{a}"), "used twice"),
        (
            format!("{HOST}{a}{}", order("a", "zzz", "after")),
            "missing key",
        ),
        (
            format!("{HOST}{a}{}", order("a", "host", "after")),
            "not machines",
        ),
        (format!("{HOST}{a}{}", order("a", "a", "after")), "itself"),
        (
            format!("{HOST}{a}{}", order("a", "host", "target")),
            "the machine is the node's `on`",
        ),
        (
            format!("{HOST}\n[[nodes]]\nkey = \"a\"\nmodule = \"security.system_update\"\n"),
            "needs `on`",
        ),
        (
            format!(
                "{HOST}{}",
                action("a", "security.system_update", "").replace("\"host\"\n", "\"a\"\n")
            ),
            "not an anchor",
        ),
        (
            format!(
                "{HOST}{}",
                "\n[[nodes]]\nkey = \"../x\"\nmodule = \"host.ssh\"\n"
            ),
            "not a safe id",
        ),
        (
            format!(
                "{HOST}{}",
                action("a", "security.system_update", "x = 3\ny = 4\n")
            ),
            "every node, or to none",
        ),
        (format!("{HOST}\nkey = 1"), "key"),
    ];
    for (body, hint) in cases {
        let error = parse_t(&body).expect_err(hint);
        assert!(error.starts_with("templates/t.toml: "), "{error}");
        assert!(error.contains(hint), "{hint}: {error}");
    }
}

#[test]
fn the_id_must_match_the_file_name_and_the_texts_must_be_filled() {
    let body = format!("{HOST}{}", action("a", "security.system_update", ""));
    let error = file::parse("other.toml", &format!("{HEAD}{body}"), &catalog()).unwrap_err();
    assert!(
        error.contains("templates/other.toml") && error.contains("file name"),
        "{error}"
    );
    let blank = format!("{}{body}", HEAD.replace("name = \"T\"", "name = \" \""));
    let error = file::parse("t.toml", &blank, &catalog()).unwrap_err();
    assert!(error.contains("the name needs"), "{error}");
    assert!(file::parse(
        "t.toml",
        &format!("{HEAD}[[nodes]]\nkey = \"a\"\nmodule = \"host.ssh\"\nwhat = 1\n"),
        &catalog()
    )
    .is_err());
}

#[test]
fn a_file_without_positions_gets_the_auto_layout() {
    let body = format!(
        "{HOST}{}{}{}",
        action("a", "security.system_update", ""),
        action("b", "security.fail2ban", ""),
        order("a", "b", "after")
    );
    let t = parse_t(&body).unwrap();
    let at = positions(&t, &catalog());
    assert_eq!(at.len(), 3);
    assert_eq!(at[0], (0.0, 0.0));
    assert!(at[1].0 > at[0].0 && at[2].0 > at[1].0);
}
