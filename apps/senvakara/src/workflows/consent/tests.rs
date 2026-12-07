use senvakara_app::workflow::Level;

use super::*;

fn ask(scope: Scope) -> Ask {
    Ask {
        name: "Web server".into(),
        scope: Some(scope),
        node: "Install Docker".into(),
        machines: vec!["Fedora".into()],
        steps: vec![
            "Install Docker on Fedora".into(),
            "Deploy the app on Fedora".into(),
        ],
        other: vec![("GitHub".into(), "adds a deploy key".into())],
        checks: Vec::new(),
        risks: vec![
            RiskLine {
                title: "Install Docker".into(),
                level: Risk::Medium,
                reasons: vec!["installs or removes software", "runs as root (sudo)"],
            },
            RiskLine {
                title: "Uptime check".into(),
                level: Risk::Low,
                reasons: vec!["only reads; changes nothing"],
            },
        ],
        root: 1,
    }
}

fn fact<'a>(consent: &'a Consent, key: &str) -> Vec<&'a str> {
    consent
        .facts
        .iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .collect()
}

#[test]
fn a_full_run_names_every_step_and_the_nodes_at_medium_risk_or_more() {
    let consent = consent(&ask(Scope::Full));
    assert_eq!(consent.title, "Run Web server?");
    assert_eq!(consent.confirm, "Run");
    assert!(!consent.danger);
    assert_eq!(fact(&consent, "Scope"), ["Every step (2 steps)"]);
    assert_eq!(fact(&consent, "Step 1"), ["Install Docker on Fedora"]);
    assert_eq!(fact(&consent, "Step 2"), ["Deploy the app on Fedora"]);
    // A low-risk node gets no line of its own.
    assert_eq!(
        fact(&consent, "Risk"),
        ["Install Docker: Medium risk (installs or removes software; runs as root (sudo))"]
    );
    assert_eq!(
        consent.risk,
        Some(("attention".to_string(), "Medium risk".to_string()))
    );
    assert!(consent.warning.starts_with("1 step runs as root"));
    assert_eq!(fact(&consent, "GitHub"), ["adds a deploy key"]);
}

#[test]
fn a_high_risk_run_asks_for_an_explicit_confirmation() {
    let mut high = ask(Scope::Full);
    high.risks[0].level = Risk::High;
    let consent = consent(&high);
    assert_eq!(consent.confirm, "Run, I understand the risk");
    assert!(consent.danger);
    assert_eq!(consent.risk.unwrap().1, "High risk");
    // With only low risk the overall level is low, said as a word with its shape.
    let mut low = ask(Scope::Full);
    low.risks.remove(0);
    let consent = super::consent(&low);
    assert_eq!(
        consent.risk,
        Some(("live".to_string(), "Low risk".to_string()))
    );
    assert!(fact(&consent, "Risk").is_empty());
}

#[test]
fn a_dry_run_has_no_risk_and_says_nothing_will_be_changed() {
    let mut dry = ask(Scope::Check);
    dry.risks[0].level = Risk::High;
    let consent = consent(&dry);
    assert_eq!(consent.title, "Check Web server?");
    assert!(consent.body.contains("Nothing will be changed on any host"));
    assert_eq!(consent.confirm, "Check");
    assert!(!consent.danger);
    assert_eq!(consent.risk, None);
    assert!(fact(&consent, "Risk").is_empty());
    assert!(consent.warning.is_empty());
}

#[test]
fn a_node_run_says_exactly_which_nodes_run() {
    let mut only = ask(Scope::Only("n2".into()));
    only.steps.truncate(1);
    let consent = consent(&only);
    assert_eq!(consent.title, "Run Install Docker only?");
    assert_eq!(fact(&consent, "Scope"), ["Only Install Docker (1 step)"]);
    assert!(consent.body.starts_with("Only Install Docker runs."));

    let from = consent_of(Scope::FromHere("n2".into()));
    assert_eq!(from.title, "Run Web server from Install Docker?");
    assert_eq!(
        fact(&from, "Scope"),
        ["Install Docker and the 1 step that wait for it"]
    );
    let retry = consent_of(Scope::Retry("r1".into()));
    assert_eq!(retry.title, "Retry the failed steps of Web server?");
    assert_eq!(
        fact(&retry, "Scope"),
        ["2 steps: what failed and what waits for it"]
    );
    let frame = consent_of(part(Part::Frame("Web".into()), false));
    assert_eq!(frame.title, "Run the frame Web?");
    assert_eq!(fact(&frame, "Scope"), ["The steps in Web (2 steps)"]);
    let selection = consent_of(part(Part::Selection, false));
    assert_eq!(selection.title, "Run the selected nodes?");
    assert_eq!(fact(&selection, "Scope"), ["The selected steps (2 steps)"]);
    assert_eq!(selection.confirm, "Run");
}

fn part(part: Part, dry: bool) -> Scope {
    Scope::Steps {
        part,
        nodes: vec!["n2".into(), "n3".into()],
        dry,
    }
}

#[test]
fn a_check_of_a_node_a_frame_or_a_selection_names_it_and_changes_nothing() {
    let mut node = ask(part(Part::Node, true));
    node.steps.truncate(1);
    let node = consent(&node);
    assert_eq!(node.title, "Check Install Docker?");
    assert_eq!(
        fact(&node, "Scope"),
        ["The check of Install Docker (1 step); nothing is changed"]
    );
    let frame = consent_of(part(Part::Frame("Web".into()), true));
    assert_eq!(frame.title, "Check the frame Web?");
    assert!(frame.body.contains("Nothing will be changed on any host"));
    let selection = consent_of(part(Part::Selection, true));
    assert_eq!(selection.title, "Check the selected nodes?");
    assert_eq!(
        fact(&selection, "Scope"),
        ["The check of the selected steps (2 steps); nothing is changed"]
    );
    for dry in [node, frame, selection] {
        assert_eq!(dry.confirm, "Check");
        assert_eq!(dry.risk, None);
        assert!(dry.warning.is_empty() && fact(&dry, "Risk").is_empty());
    }
}

fn consent_of(scope: Scope) -> Consent {
    consent(&ask(scope))
}

#[test]
fn warnings_and_notes_of_the_preflight_come_above_the_facts_with_their_word() {
    let mut with = ask(Scope::Full);
    with.checks = vec![CheckRow {
        level: Level::Warning,
        tone: "attention",
        word: "Warning",
        place: "Fedora".into(),
        text: "Less than 1 GiB is free on /.".into(),
        node_id: String::new(),
        sudo: false,
    }];
    let consent = consent(&with);
    assert_eq!(
        consent.notes,
        [(
            "attention".to_string(),
            "Warning".to_string(),
            "Fedora: Less than 1 GiB is free on /.".to_string()
        )]
    );
}

#[test]
fn a_long_run_lists_twelve_steps_and_counts_the_rest() {
    let mut long = ask(Scope::Full);
    long.steps = (1..=15).map(|i| format!("Step {i} line")).collect();
    let consent = consent(&long);
    assert_eq!(fact(&consent, "Step 12"), ["Step 12 line"]);
    assert!(fact(&consent, "Step 13").is_empty());
    assert_eq!(fact(&consent, "More"), ["3 more steps"]);
}
