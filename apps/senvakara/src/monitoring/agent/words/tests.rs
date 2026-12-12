use super::*;

fn status(state: AgentState, version: Option<&str>) -> AgentStatus {
    AgentStatus {
        host_id: "h1".into(),
        state,
        version: version.map(str::to_string),
        offered: "0.5.0".into(),
        sentence: "Agent 0.5.0 answers".into(),
        roles: Vec::new(),
        secret_saved: true,
        route: None,
        rules_on_host: 0,
        rules_unsupported: Vec::new(),
        rules_note: None,
        checked_at_ms: 0,
    }
}

fn step(ordinal: usize, name: &str, state: StepState) -> Event {
    Event::Step {
        ordinal,
        name: name.into(),
        state,
        detail: None,
        next_step: None,
    }
}

#[test]
fn every_state_of_an_agent_has_a_word_and_a_shape() {
    let word = |state, version| state_word(Some(&status(state, version)), false);
    assert_eq!(
        word(AgentState::Installed, Some("0.5.0")),
        ("live", "Installed 0.5.0".to_string())
    );
    assert_eq!(
        word(AgentState::Outdated, Some("0.4.0")),
        ("attention", "Outdated 0.4.0".to_string())
    );
    assert_eq!(
        word(AgentState::NotInstalled, None),
        ("idle", "Not installed".to_string())
    );
    assert_eq!(
        word(AgentState::Unreachable, Some("0.5.0")),
        ("attention", "Unreachable".to_string())
    );
    assert_eq!(state_word(None, true), ("busy", "Checking".to_string()));
    assert_eq!(state_word(None, false), ("idle", "Not checked".to_string()));
    // A state that is known stays on screen while it is asked again.
    assert_eq!(
        state_word(Some(&status(AgentState::Installed, None)), true).1,
        "Installed"
    );
}

#[test]
fn the_button_offers_the_update_when_the_agent_is_outdated() {
    assert_eq!(setup_label(None), "Set up monitoring");
    assert_eq!(
        setup_label(Some(AgentState::NotInstalled)),
        "Set up monitoring"
    );
    assert_eq!(
        setup_label(Some(AgentState::Unreachable)),
        "Set up monitoring"
    );
    assert_eq!(setup_label(Some(AgentState::Outdated)), "Update agent");
    assert_eq!(
        setup_label(Some(AgentState::Installed)),
        "Change agent settings"
    );
    assert_eq!(
        setup_titles(Some(AgentState::Outdated), "web-01"),
        ("Update the agent on web-01".to_string(), "Update")
    );
    assert_eq!(
        setup_titles(None, "web-01"),
        ("Set up monitoring on web-01".to_string(), "Install")
    );
    assert_eq!(Work::for_state(Some(AgentState::Outdated)), Work::Update);
    assert_eq!(Work::for_state(None), Work::Install);
}

#[test]
fn the_rules_a_host_judges_are_counted_and_the_others_named() {
    let mut agent = status(AgentState::Installed, Some("0.5.0"));
    assert_eq!(rules_line(&agent), "");
    agent.rules_on_host = 1;
    assert_eq!(
        rules_line(&agent),
        "1 rule is judged on this host, also while Senvakara is closed."
    );
    agent.rules_on_host = 12;
    assert!(rules_line(&agent).starts_with("12 rules are judged"));

    agent.rules_unsupported = vec!["r1".into(), "r2".into()];
    let name_of = |id: &str| (id == "r1").then(|| "Disk nearly full".to_string());
    assert_eq!(
        unsupported_names(&agent, name_of),
        ["Disk nearly full", "r2"]
    );
    agent.rules_unsupported = (0..11).map(|index| format!("r{index}")).collect();
    let names = unsupported_names(&agent, |_| None);
    assert_eq!(names.len(), 9);
    assert_eq!(names[8], "and 3 more");
}

#[test]
fn the_default_options_are_the_backends_and_pass_the_check() {
    let defaults = AgentOptions::default();
    let options = options_of(
        interval_index(defaults.sample_interval_secs),
        &defaults.store_cap_mb.to_string(),
        defaults.docker_gate,
        defaults.add_session_user,
        defaults.force_downgrade,
    );
    assert_eq!(options, Ok(defaults));
    assert_eq!(interval_labels().len(), INTERVALS.len());
    assert_eq!(interval_labels()[2], "15 s");
    // A value the list does not have falls back to the default's place.
    assert_eq!(interval_index(7), 2);
}

#[test]
fn a_store_cap_that_is_no_number_or_out_of_range_is_refused_with_the_range() {
    for cap in ["", "abc", "15", "65537", "-1", "25.5"] {
        let problem = options_of(2, cap, true, true, false).unwrap_err();
        assert!(problem.contains("16 to 65536"), "{cap}: {problem}");
    }
    assert_eq!(
        options_of(0, " 16 ", false, false, true),
        Ok(AgentOptions {
            sample_interval_secs: 5,
            store_cap_mb: 16,
            docker_gate: false,
            add_session_user: false,
            force_downgrade: true,
        })
    );
    assert_eq!(
        options_of(5, "65536", true, true, false).map(|o| o.sample_interval_secs),
        Ok(60)
    );
    assert!(options_of(6, "256", true, true, false).is_err());
    assert!(options_of(-1, "256", true, true, false).is_err());
}

#[test]
fn a_run_names_the_step_under_way_and_its_place() {
    let mut progress = Progress::new(Work::Install);
    assert_eq!(progress.title(), "Installing: starting");
    assert_eq!(progress.tone(), "busy");
    progress.apply(step(0, "Check the host", StepState::Waiting));
    progress.apply(step(1, "Install the agent", StepState::Waiting));
    progress.apply(step(0, "Check the host", StepState::Running));
    assert_eq!(progress.title(), "Installing: step 1 of 2, Check the host");
    progress.apply(step(0, "Check the host", StepState::Done));
    assert_eq!(progress.title(), "Installing: between steps");
    progress.apply(step(1, "Install the agent", StepState::Running));
    assert_eq!(
        progress.title(),
        "Installing: step 2 of 2, Install the agent"
    );
    assert!(progress.running());
    assert_eq!(progress.detail(), "");
}

#[test]
fn a_failed_run_shows_the_failing_steps_message_and_what_to_do() {
    let mut progress = Progress::new(Work::Update);
    progress.apply(step(0, "Install the agent", StepState::Running));
    progress.apply(Event::Step {
        ordinal: 0,
        name: "Install the agent".into(),
        state: StepState::Failed,
        detail: Some("sha256 mismatch".into()),
        next_step: Some("Fix what the message names, then run again.".into()),
    });
    progress.apply(Event::Done {
        succeeded: false,
        cancelled: false,
        message: "1 step failed".into(),
    });
    assert!(!progress.running());
    assert_eq!(progress.tone(), "attention");
    assert_eq!(progress.title(), "The update failed at Install the agent");
    assert_eq!(
        progress.detail(),
        "sha256 mismatch. Fix what the message names, then run again."
    );
}

#[test]
fn a_finished_cancelled_or_refused_run_says_how_it_ended() {
    let mut done = Progress::new(Work::Remove);
    done.apply(Event::Done {
        succeeded: true,
        cancelled: false,
        message: "Data kept in /var/lib/senvakara".into(),
    });
    assert_eq!((done.tone(), done.title().as_str()), ("live", "Removed"));
    assert_eq!(done.detail(), "Data kept in /var/lib/senvakara.");

    let mut cancelled = Progress::new(Work::Install);
    cancelled.apply(Event::Done {
        succeeded: false,
        cancelled: true,
        message: "Cancelled".into(),
    });
    assert_eq!(cancelled.tone(), "idle");
    assert_eq!(cancelled.title(), "The install was cancelled");

    let refused = Progress::refused(Work::Install, "This build has no agent for that machine");
    assert!(!refused.running());
    assert_eq!(refused.title(), "The install failed");
    assert_eq!(
        refused.detail(),
        "This build has no agent for that machine."
    );
}

#[test]
fn both_forms_of_a_run_event_fold_the_same_and_log_lines_are_not_kept() {
    let typed = Event::of_run(RunEvent::Done {
        status: RunStatus::Cancelled,
        message: "stopped".into(),
    });
    let plain = Event::of_flow(FlowEvent::Done {
        status: "cancelled".into(),
        message: "stopped".into(),
    });
    assert_eq!(typed, plain);
    assert!(typed.is_some());
    assert_eq!(
        Event::of_flow(FlowEvent::Step {
            ordinal: 3,
            name: "Remove the unit".into(),
            status: "failed".into(),
            detail: Some("unit busy".into()),
        }),
        Some(Event::Step {
            ordinal: 3,
            name: "Remove the unit".into(),
            state: StepState::Failed,
            detail: Some("unit busy".into()),
            next_step: None,
        })
    );
    assert_eq!(Event::of_flow(FlowEvent::Log { text: "x".into() }), None);
    assert_eq!(
        Event::of_run(RunEvent::Log {
            ordinal: None,
            node_id: None,
            text: "secret-looking line".into(),
        }),
        None
    );
}

#[test]
fn a_run_with_very_many_steps_keeps_a_bounded_number_of_them() {
    let mut progress = Progress::new(Work::Install);
    for ordinal in 0..500 {
        progress.apply(step(ordinal, "step", StepState::Waiting));
    }
    assert_eq!(progress.steps.len(), STEPS_KEPT);
}
