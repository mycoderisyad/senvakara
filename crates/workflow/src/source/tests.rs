use super::*;
use crate::graph::{Binding, Edge, Node, Permissions};
use crate::module::{Category, ParamKind};
use crate::{plan, probes, validate, Catalog};
use serde_json::json;

/// GitHub's own ed25519 host key body: a real, well-formed ed25519 blob.
const BODY: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";

#[test]
fn the_one_deploy_key_line_is_taken_from_the_output() {
    let out = format!("making a key\nSV_DEPLOY_KEY ssh-ed25519 {BODY} senvakara-deploy-shop\r\n");
    assert_eq!(
        parse_deploy_key(&out).unwrap(),
        format!("ssh-ed25519 {BODY} senvakara-deploy-shop")
    );
    let bare = format!("SV_DEPLOY_KEY  ssh-ed25519   {BODY}");
    assert_eq!(
        parse_deploy_key(&bare).unwrap(),
        format!("ssh-ed25519 {BODY}")
    );
}

#[test]
fn anything_but_one_plain_ed25519_key_line_is_refused() {
    let line = format!("SV_DEPLOY_KEY ssh-ed25519 {BODY} me@pc");
    let cases = [
        (String::new(), "key.sh printed no deploy key"),
        (
            format!("ssh-ed25519 {BODY} me@pc"),
            "key.sh printed no deploy key",
        ),
        (
            format!("{line}\n{line}"),
            "key.sh printed more than one deploy key",
        ),
        (
            "SV_DEPLOY_KEY ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQC7 me@pc".to_string(),
            "the deploy key is not a plain ssh-ed25519 key",
        ),
        (
            format!("SV_DEPLOY_KEY no-pty ssh-ed25519 {BODY} me@pc"),
            "the deploy key is not a plain ssh-ed25519 key",
        ),
        (
            "SV_DEPLOY_KEY ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkV me@pc".to_string(),
            "the deploy key is not a valid ssh-ed25519 public key",
        ),
        (
            format!("SV_DEPLOY_KEY ssh-ed25519 {}=", &BODY[..67]),
            "the deploy key is not a valid ssh-ed25519 public key",
        ),
        (
            format!("SV_DEPLOY_KEY ssh-ed25519 {}$", &BODY[..67]),
            "the deploy key is not a valid ssh-ed25519 public key",
        ),
        (
            format!("{line} trailing garbage"),
            "the deploy key line holds more than a key and a short comment",
        ),
        (
            format!("SV_DEPLOY_KEY ssh-ed25519 {BODY} me$(id)"),
            "the deploy key line holds more than a key and a short comment",
        ),
        (
            format!("SV_DEPLOY_KEY ssh-ed25519 {BODY} {}", "a".repeat(65)),
            "the deploy key line holds more than a key and a short comment",
        ),
    ];
    for (output, message) in cases {
        assert_eq!(
            parse_deploy_key(&output).unwrap_err(),
            message,
            "{output:?}"
        );
    }
    // A marker in the middle of a line is not the marker.
    assert!(parse_deploy_key(&format!("echo {line}")).is_err());
}

#[test]
fn source_exports_quote_values_and_leave_secrets_out() {
    let mut values = BTreeMap::new();
    values.insert(
        "repo".to_string(),
        ParamValue::Text("octo-org/shop-api".into()),
    );
    values.insert(
        "branch".to_string(),
        ParamValue::Text("x'; reboot; $(id)\n`id`".into()),
    );
    values.insert("retries".to_string(), ParamValue::Int(3));
    values.insert(
        "token".to_string(),
        ParamValue::SecretRef("secret-7".into()),
    );
    let text = source_exports(&values).unwrap();
    assert_eq!(
        text,
        "export SV_SOURCE_BRANCH='x'\\''; reboot; $(id)\n`id`'\n\
         export SV_SOURCE_REPO='octo-org/shop-api'\n\
         export SV_SOURCE_RETRIES=3\n"
    );
    assert!(!text.contains("TOKEN") && !text.contains("secret-7"));
    let mut nul = BTreeMap::new();
    nul.insert("repo".to_string(), ParamValue::Text("a\0b".into()));
    assert!(source_exports(&nul).is_err());
}

fn module(id: &str, executor: Executor, files: &[&str]) -> Module {
    let (category, _) = id.split_once('.').unwrap();
    let executor = match executor {
        Executor::Github => "github",
        _ => "ssh_script",
    };
    let manifest: Manifest = toml::from_str(&format!(
        "id = \"{id}\"\nname = \"Example\"\ncategory = \"{category}\"\n\
         summary = \"Example\"\nversion = 1\nexecutor = \"{executor}\"\n"
    ))
    .unwrap();
    Module {
        manifest,
        path: id.replace('.', "/"),
        files: files
            .iter()
            .map(|f| (f.to_string(), String::new()))
            .collect(),
    }
}

#[test]
fn only_bundled_host_scripts_take_a_source_and_only_they_carry_key_sh() {
    let mut c = Catalog::default();
    let mut deploy = module(
        "deployment.example",
        Executor::SshScript,
        &["apply.sh", "key.sh"],
    );
    deploy.manifest.source = Some("integration.repo".into());
    c.insert(deploy.clone()).unwrap();

    let mut no_source = deploy.clone();
    no_source.manifest.id = "deployment.plain".into();
    no_source.manifest.source = None;
    assert!(c.insert(no_source).is_err(), "key.sh without a source");

    let mut github = module("integration.sourced", Executor::Github, &[]);
    github.manifest.source = Some("integration.repo".into());
    assert!(c.insert(github).is_err(), "a github module takes no source");

    let mut own = deploy;
    own.manifest.id = "deployment.self".into();
    own.manifest.source = Some("deployment.self".into());
    assert!(c.insert(own).is_err(), "its own source");
}

#[test]
fn a_github_module_runs_nothing_on_a_machine() {
    let mut c = Catalog::default();
    c.insert(module("integration.repo", Executor::Github, &[]))
        .unwrap();
    assert!(c
        .insert(module(
            "integration.scripted",
            Executor::Github,
            &["apply.sh"]
        ))
        .is_err());
    let mut root = module("integration.root", Executor::Github, &[]);
    root.manifest.needs = vec![crate::Permission::Root];
    assert!(c.insert(root).is_err());
    let mut user = module("integration.user", Executor::Github, &[]);
    user.manifest.user_scripts = true;
    assert!(c.insert(user).is_err());
    assert!(!Executor::Github.needs_target() && Executor::Github.runs_on().is_empty());
    assert!(!Executor::Anchor.needs_target() && Executor::SshScript.needs_target());
}

#[test]
fn a_source_must_name_a_github_module_of_the_catalog() {
    let mut deploy = module("deployment.example", Executor::SshScript, &["apply.sh"]);
    deploy.manifest.source = Some("integration.repo".into());
    let mut c = Catalog::default();
    c.insert(deploy).unwrap();
    assert_eq!(
        check_catalog(&c).unwrap_err(),
        "module deployment.example: source integration.repo is not a github module of the catalog"
    );
    let mut wrong = c.clone();
    let mut not_github = module("integration.repo", Executor::SshScript, &["apply.sh"]);
    not_github.manifest.category = Category::Integration;
    wrong.insert(not_github).unwrap();
    assert!(check_catalog(&wrong).is_err());
    c.insert(module("integration.repo", Executor::Github, &[]))
        .unwrap();
    check_catalog(&c).unwrap();
}

#[test]
fn the_bundled_catalog_ships_the_github_nodes() {
    let catalog = Catalog::bundled().unwrap();
    let repo = catalog.get("integration.github_repo").unwrap();
    assert_eq!(repo.manifest.executor, Executor::Github);
    assert!(repo.files.is_empty() && repo.manifest.needs.is_empty());
    let kinds: Vec<ParamKind> = repo.manifest.params.iter().map(|p| p.kind).collect();
    assert_eq!(
        kinds,
        [
            ParamKind::GithubRepo,
            ParamKind::GitBranch,
            ParamKind::Secret
        ]
    );

    let deploy = catalog.get("deployment.github_deploy").unwrap();
    assert_eq!(
        deploy.manifest.source.as_deref(),
        Some("integration.github_repo")
    );
    for file in ["key.sh", "check.sh", "apply.sh", "health.sh", "remove.sh"] {
        assert!(deploy.files.contains_key(file), "{file} missing");
    }
    let pinned: Vec<(&str, &str)> = deploy.extra_files().collect();
    assert_eq!(
        pinned,
        [(
            "github_host_key",
            "github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl\n"
        )]
    );
    // key.sh prints the line parse_deploy_key reads.
    assert!(deploy.files["key.sh"].contains("echo \"SV_DEPLOY_KEY $pub\""));
}

fn node(id: &str, module: &str) -> Node {
    serde_json::from_value(json!({ "id": id, "module": module })).unwrap()
}

fn edge(from: &str, to: &str, kind: EdgeKind) -> Edge {
    Edge {
        from: from.into(),
        to: to.into(),
        kind,
        when: Default::default(),
    }
}

fn repo(id: &str) -> Node {
    let mut n = node(id, "integration.github_repo");
    n.params.insert("repo".into(), json!("octo-org/shop-api"));
    n.params.insert("token".into(), json!("secret-1"));
    n
}

/// Host `h`, repository `r`, and deploy `d` that runs on `h` and uses `r`.
fn deploy_workflow() -> Workflow {
    let mut host = node("h", "host.ssh");
    host.binding = Some(Binding::Host {
        host_id: "host-1".into(),
    });
    let mut deploy = node("d", "deployment.github_deploy");
    deploy.params.insert("name".into(), json!("shop-api"));
    Workflow {
        nodes: vec![host, deploy, repo("r")],
        edges: vec![
            edge("d", "h", EdgeKind::Target),
            edge("r", "d", EdgeKind::DependsOn),
        ],
        permissions: Permissions {
            root: true,
            install: true,
            shell: true,
            network: false,
        },
        ..Workflow::default()
    }
}

fn messages(wf: &Workflow) -> Vec<String> {
    validate(wf, &Catalog::bundled().unwrap())
        .unwrap_err()
        .into_iter()
        .map(|p| p.message)
        .collect()
}

#[test]
fn a_repository_feeds_a_deploy_on_a_host_and_runs_first() {
    let catalog = Catalog::bundled().unwrap();
    let wf = deploy_workflow();
    let p = plan(&wf, &catalog).unwrap();
    let ids: Vec<&str> = p.steps.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["r", "d"]);
    assert_eq!(p.waits_for, [vec![], vec![0]]);
    assert_eq!(p.steps[0].target, Binding::LocalPc);
    assert_eq!(p.steps[0].source, None);
    assert!(!p.steps[0].needs_root);
    assert_eq!(p.steps[1].source.as_deref(), Some("r"));
    assert_eq!(
        p.steps[1].target,
        Binding::Host {
            host_id: "host-1".into()
        }
    );
    assert_eq!(p.lanes().len(), 2);
    assert!(p.needs_root());
}

#[test]
fn a_deploy_needs_exactly_one_repository() {
    let mut wf = deploy_workflow();
    wf.edges.retain(|e| e.kind == EdgeKind::Target);
    assert_eq!(
        messages(&wf),
        ["connect a GitHub repository node to this node with \"uses the service of\""]
    );

    let mut wf = deploy_workflow();
    wf.nodes.push(repo("r2"));
    wf.edges.push(edge("r2", "d", EdgeKind::DependsOn));
    assert_eq!(
        messages(&wf),
        ["connect only one GitHub repository node to this node with \"uses the service of\""]
    );

    // "Runs after" does not feed it.
    let mut wf = deploy_workflow();
    wf.edges[1].kind = EdgeKind::After;
    assert_eq!(messages(&wf).len(), 1);

    // Another service it uses is fine.
    let mut wf = deploy_workflow();
    let mut wait = node("w", "automation.wait");
    wait.params.insert("seconds".into(), json!(5));
    wf.nodes.push(wait);
    wf.edges.push(edge("w", "h", EdgeKind::Target));
    wf.edges.push(edge("w", "d", EdgeKind::DependsOn));
    validate(&wf, &Catalog::bundled().unwrap()).unwrap();
}

#[test]
fn a_source_of_another_module_does_not_count() {
    let mut wf = deploy_workflow();
    let mut other = node("x", "automation.custom_script");
    other.scripts.insert("apply.sh".into(), "echo hi".into());
    wf.nodes.retain(|n| n.id != "r");
    wf.nodes.push(other);
    wf.edges = vec![
        edge("d", "h", EdgeKind::Target),
        edge("x", "h", EdgeKind::Target),
        edge("x", "d", EdgeKind::DependsOn),
    ];
    assert_eq!(
        messages(&wf),
        ["connect a GitHub repository node to this node with \"uses the service of\""]
    );
}

#[test]
fn a_repository_node_runs_on_no_machine() {
    let mut wf = deploy_workflow();
    wf.edges.push(edge("r", "h", EdgeKind::Target));
    assert_eq!(
        messages(&wf),
        ["GitHub repository runs on no machine (Senvakara asks GitHub from this PC), so remove its \"runs on\" connection"]
    );
    let problems = validate(&wf, &Catalog::bundled().unwrap()).unwrap_err();
    assert_eq!(problems[0].node.as_deref(), Some("r"));
}

#[test]
fn only_the_deploy_node_is_probed() {
    let (probes, skipped) = probes(
        &deploy_workflow(),
        &Catalog::bundled().unwrap(),
        &Default::default(),
    );
    assert!(skipped.is_empty());
    assert_eq!(probes.len(), 1);
    assert_eq!(probes[0].node_id, "d");
    assert_eq!(probes[0].host_id, "host-1");
    assert!(probes[0].head.contains("export SV_NAME='shop-api'\n"));
    assert!(!probes[0].head.contains("SV_TOKEN") && !probes[0].head.contains("secret-1"));
}
