use std::collections::BTreeMap;

use senvakara_app::workflow::HealthState;

use super::*;

fn node(id: &str, module: &str, params: &[(&str, &str)]) -> Node {
    Node {
        id: id.into(),
        module: module.into(),
        title: String::new(),
        x: 0.0,
        y: 0.0,
        params: params
            .iter()
            .map(|(k, v)| (k.to_string(), serde_json::json!(v)))
            .collect::<BTreeMap<_, _>>(),
        binding: None,
        scripts: Default::default(),
        ..Default::default()
    }
}

fn repo_node(id: &str, repo: &str, token: &str) -> Node {
    node(
        id,
        "integration.github_repo",
        &[("repo", repo), ("branch", "main"), ("token", token)],
    )
}

fn graph(nodes: Vec<Node>) -> Workflow {
    Workflow {
        nodes,
        ..Workflow::default()
    }
}

fn status(checks: RepoChecks) -> RepoStatus {
    RepoStatus {
        repo: "octo-org/shop-api".into(),
        branch: "main".into(),
        sha: "1a2b3c4d5e6f7a8b9c0d".into(),
        message: "Fix the login page".into(),
        date: Some("2026-11-27T10:15:00Z".into()),
        checks,
    }
}

fn name() -> String {
    "build".into()
}

#[test]
fn a_repository_reads_in_ci_words_with_the_marks_services_use() {
    let word = |checks| words(&Seen::Status(status(checks)));
    assert_eq!(word(RepoChecks::None), ("live", "No CI runs".to_string()));
    assert_eq!(
        word(RepoChecks::Passed { name: name() }),
        ("live", "CI passed".to_string())
    );
    assert_eq!(
        word(RepoChecks::Queued { name: name() }),
        ("attention", "CI queued".to_string())
    );
    assert_eq!(
        word(RepoChecks::Running { name: name() }),
        ("attention", "CI running".to_string())
    );
    assert_eq!(
        word(RepoChecks::Failed {
            name: name(),
            conclusion: "failure".into()
        }),
        ("attention", "CI failed".to_string())
    );
    assert_eq!(
        word(RepoChecks::Unknown {
            detail: "The token cannot read GitHub Actions runs.".into()
        }),
        ("idle", "CI unknown".to_string())
    );
    // A call that failed is Unknown too, never a guess.
    assert_eq!(
        words(&Seen::Failed("GitHub refused the token.".into())),
        ("idle", "CI unknown".to_string())
    );
}

#[test]
fn the_card_line_names_the_commit_or_why_the_call_failed() {
    let node = repo_node("n1", "octo-org/shop-api", "secret-1");
    let passed = Seen::Status(status(RepoChecks::Passed { name: name() }));
    assert_eq!(
        card_line(&node, Some(&passed)),
        "main at 1a2b3c4: Fix the login page"
    );
    let failed = Seen::Failed("Could not reach api.github.com (dns failed).".into());
    assert_eq!(
        card_line(&node, Some(&failed)),
        "Could not reach api.github.com (dns failed)."
    );
    // Before the first answer: the settings, or that they are missing.
    assert_eq!(card_line(&node, None), "octo-org/shop-api · main");
    assert_eq!(
        card_line(&repo_node("n2", "", "secret-1"), None),
        "Repository not set"
    );
    // A commit with no message is just its branch and id.
    let mut bare = status(RepoChecks::None);
    bare.message = "  ".into();
    assert_eq!(commit_text(&bare), "main at 1a2b3c4");
}

#[test]
fn the_inspector_gives_the_commit_with_its_date_and_the_run_as_a_sentence() {
    let s = status(RepoChecks::Failed {
        name: "build".into(),
        conclusion: "timed_out".into(),
    });
    assert_eq!(
        commit_line(&s),
        "main at 1a2b3c4: Fix the login page (2026-11-27T10:15:00Z)"
    );
    assert_eq!(ci_line(&s.checks), "Run build failed (timed_out).");
    assert_eq!(
        ci_line(&RepoChecks::Passed { name: name() }),
        "Run build passed."
    );
    assert_eq!(
        ci_line(&RepoChecks::Queued { name: name() }),
        "Run build is queued."
    );
    assert_eq!(
        ci_line(&RepoChecks::Running { name: name() }),
        "Run build is running."
    );
    assert_eq!(
        ci_line(&RepoChecks::None),
        "No GitHub Actions runs on this branch yet."
    );
}

#[test]
fn only_a_repository_with_a_name_and_a_stored_token_may_be_asked() {
    let catalog = senvakara_app::catalog();
    assert!(checkable(
        catalog,
        &repo_node("n1", "octo-org/shop-api", "secret-1"),
        false
    ));
    assert!(!checkable(
        catalog,
        &repo_node("n1", "octo-org/shop-api", ""),
        false
    ));
    assert!(!checkable(
        catalog,
        &repo_node("n1", "  ", "secret-1"),
        false
    ));
    assert!(!checkable(
        catalog,
        &repo_node("n1", "octo-org/shop-api", "ghp_typed_by_hand"),
        false
    ));
    // Another kind of node is never asked, whatever its settings.
    let script = node(
        "n2",
        "automation.custom_script",
        &[("repo", "a/b"), ("token", "secret-1")],
    );
    assert!(!checkable(catalog, &script, false));
}

#[test]
fn a_signed_in_account_lets_a_repository_without_a_token_be_asked() {
    let catalog = senvakara_app::catalog();
    let bare = repo_node("n1", "octo-org/shop-api", "");
    assert!(!checkable(catalog, &bare, false));
    assert!(checkable(catalog, &bare, true));
    // The repository must still be named, and only a repository node is asked.
    assert!(!checkable(catalog, &repo_node("n1", "", ""), true));
    let script = node("n2", "automation.custom_script", &[("repo", "a/b")]);
    assert!(!checkable(catalog, &script, true));
    let wf = graph(vec![
        repo_node("n1", "octo-org/a", ""),
        repo_node("n2", "octo-org/b", "secret-2"),
    ]);
    assert_eq!(checkable_ids(&wf, catalog, false), ["n2"]);
    assert_eq!(checkable_ids(&wf, catalog, true), ["n1", "n2"]);
}

#[test]
fn an_answer_gotten_with_the_account_belongs_to_that_account_only() {
    let bare = repo_node("n1", "octo-org/a", "");
    let with_token = repo_node("n2", "octo-org/b", "secret-2");
    assert_ne!(key_of(&bare, Some("acc-1")), key_of(&bare, None));
    assert_ne!(
        key_of(&bare, Some("acc-1")),
        key_of(&bare, Some("acc-2")),
        "another login"
    );
    // A stored token is what the node is asked with, so the account does not matter to it.
    assert_eq!(
        key_of(&with_token, Some("acc-1")),
        key_of(&with_token, None)
    );

    let wf = graph(vec![bare, with_token]);
    let entries: HashMap<String, Entry> = wf
        .nodes
        .iter()
        .map(|n| {
            let entry = Entry {
                seen: Seen::Failed("x".into()),
                key: key_of(n, Some("acc-1")),
            };
            (n.id.clone(), entry)
        })
        .collect();
    assert!(stale_ids(&wf, &entries, Some("acc-1")).is_empty());
    // After signing out, or in as someone else, only the answer from the account goes.
    assert_eq!(stale_ids(&wf, &entries, None), ["n1"]);
    assert_eq!(stale_ids(&wf, &entries, Some("acc-2")), ["n1"]);
}

#[test]
fn opening_a_workflow_asks_only_nodes_not_asked_yet_and_a_run_asks_all() {
    let catalog = senvakara_app::catalog();
    let wf = graph(vec![
        repo_node("n1", "octo-org/a", "secret-1"),
        repo_node("n2", "octo-org/b", "secret-2"),
        repo_node("n3", "octo-org/c", ""),
        node("n4", "automation.custom_script", &[]),
    ]);
    let none = HashSet::new();
    let asked = |id: &str| id == "n1";
    assert_eq!(due(&wf, catalog, false, asked, &none, false), ["n2"]);
    assert_eq!(due(&wf, catalog, false, asked, &none, true), ["n1", "n2"]);
    // A node being asked is left alone.
    let busy = HashSet::from(["n2".to_string()]);
    assert_eq!(due(&wf, catalog, false, asked, &busy, true), ["n1"]);
    assert!(due(&graph(Vec::new()), catalog, false, asked, &none, true).is_empty());
    // Signed in, the node without a token is asked too.
    assert_eq!(
        due(&wf, catalog, true, asked, &none, true),
        ["n1", "n2", "n3"]
    );
}

#[test]
fn a_watch_round_takes_every_repository_and_waits_for_the_last_one() {
    let ids = vec!["n1".to_string(), "n2".to_string()];
    assert_eq!(round(&ids, &HashSet::new()), Some(ids.clone()));
    let busy = HashSet::from(["n2".to_string()]);
    assert_eq!(round(&ids, &busy), None, "no overlap");
    // A node of another workflow that is busy does not hold the round.
    assert!(round(&ids, &HashSet::from(["z".to_string()])).is_some());
    assert_eq!(round(&[], &busy), Some(Vec::new()));
}

#[test]
fn an_answer_is_forgotten_when_its_settings_change_or_its_node_goes() {
    let mut wf = graph(vec![
        repo_node("n1", "octo-org/a", "secret-1"),
        repo_node("n2", "octo-org/b", "secret-2"),
        repo_node("n3", "octo-org/c", "secret-3"),
    ]);
    let entries: HashMap<String, Entry> = wf
        .nodes
        .iter()
        .map(|n| {
            let entry = Entry {
                seen: Seen::Failed("x".into()),
                key: key_of(n, None),
            };
            (n.id.clone(), entry)
        })
        .collect();
    assert!(stale_ids(&wf, &entries, None).is_empty());
    wf.nodes[0]
        .params
        .insert("repo".into(), serde_json::json!("octo-org/other"));
    wf.nodes[1]
        .params
        .insert("token".into(), serde_json::json!("secret-9"));
    wf.nodes.pop();
    let mut stale = stale_ids(&wf, &entries, None);
    stale.sort();
    assert_eq!(stale, ["n1", "n2", "n3"]);
}

#[test]
fn a_failed_call_is_kept_as_unknown_with_its_sentence() {
    let sentence = "GitHub refused the access token: it is wrong, expired or revoked.";
    let (seen, health) = outcome(Err(sentence.into()));
    assert_eq!(seen, Seen::Failed(sentence.into()));
    assert_eq!(health.state, HealthState::Unknown);
    assert_eq!(health.detail, sentence);

    let (seen, health) = outcome(Ok(status(RepoChecks::Failed {
        name: name(),
        conclusion: "failure".into(),
    })));
    assert!(matches!(seen, Seen::Status(_)));
    assert_eq!(health.state, HealthState::Stopped);
}

#[test]
fn the_repository_section_says_what_is_known_and_what_to_do() {
    let unset = panel(false, None, None);
    assert_eq!(
        (unset.tone, unset.state.as_str()),
        ("idle", "Not checked yet")
    );
    assert_eq!(
        unset.reason,
        "Enter the repository, then sign in to GitHub above or store a personal access token to check it."
    );
    assert_eq!(unset.detail, "");

    let ready = panel(true, None, None);
    assert_eq!(ready.reason, "");
    assert!(ready.detail.starts_with("Refresh asks GitHub from this PC"));

    let seen = Seen::Status(status(RepoChecks::Passed { name: name() }));
    let shown = panel(true, Some(&seen), Some("2 min ago".into()));
    assert_eq!((shown.tone, shown.state.as_str()), ("live", "CI passed"));
    assert!(shown.commit.starts_with("main at 1a2b3c4"));
    assert_eq!(shown.ci, "Run build passed.");
    assert!(shown.detail.starts_with("Checked 2 min ago from this PC"));

    let failed = Seen::Failed("GitHub asked to wait 5 minutes (rate limit).".into());
    let shown = panel(true, Some(&failed), Some("just now".into()));
    assert_eq!((shown.tone, shown.state.as_str()), ("idle", "CI unknown"));
    assert_eq!(
        shown.detail,
        "GitHub asked to wait 5 minutes (rate limit). Asked just now."
    );
    assert_eq!(shown.commit, "");
}

#[test]
fn a_github_module_is_the_one_that_needs_no_machine() {
    let catalog = senvakara_app::catalog();
    let module = |id: &str| catalog.get(id).unwrap();
    assert!(needs_no_machine(module("integration.github_repo")));
    assert!(!needs_no_machine(module("deployment.github_deploy")));
    assert!(!needs_no_machine(module("host.ssh")));
    assert!(!needs_no_machine(module("automation.custom_script")));
}
