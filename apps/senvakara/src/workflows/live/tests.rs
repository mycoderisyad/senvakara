use senvakara_app::workflow::FailureKind;
use senvakara_app::{DryVerdict, RunEvent, RunStatus, StepStatus, Workflow};

use super::*;
use crate::workflows::edit::add_node;

fn run(mode: Mode) -> RunLive {
    let steps = vec![
        ("a".to_string(), true),
        ("b".to_string(), true),
        ("c".to_string(), true),
    ];
    RunLive::new(mode, 7, steps, "shape".into(), 1_000)
}

fn step(ordinal: usize, node: &str, status: StepStatus) -> RunEvent {
    RunEvent::Step {
        ordinal,
        node_id: node.into(),
        name: node.to_uppercase(),
        status,
        attempt: 1,
        started_at: Some(1_764_770_712_000),
        duration_ms: None,
        exit_code: None,
        changed: None,
        failure_kind: None,
        detail: None,
        next_step: None,
        verdict: None,
    }
}

fn with(event: RunEvent, change: impl FnOnce(&mut RunEvent)) -> RunEvent {
    let mut event = event;
    change(&mut event);
    event
}

fn done(status: RunStatus) -> RunEvent {
    RunEvent::Done {
        status,
        message: "over".into(),
    }
}

fn set_attempt(event: &mut RunEvent, n: u8) {
    if let RunEvent::Step { attempt, .. } = event {
        *attempt = n;
    }
}

#[test]
fn a_run_goes_from_starting_through_its_steps_to_done() {
    let mut live = run(Mode::Run);
    assert_eq!(live.phase, Phase::Starting);
    assert!(live.active());
    assert_eq!(live.word("a", false), Some(("idle", "Waiting".into())));
    live.started("r1");
    assert_eq!(live.phase, Phase::Running);
    let changed = live.apply(&step(0, "a", StepStatus::Running), 1_100);
    assert_eq!(changed.as_deref(), Some("a"));
    assert!(live
        .word("a", false)
        .unwrap()
        .1
        .starts_with("Running · since "));
    let finished = with(step(0, "a", StepStatus::Succeeded), |e| {
        if let RunEvent::Step { duration_ms, .. } = e {
            *duration_ms = Some(4_200);
        }
    });
    live.apply(&finished, 1_200);
    assert_eq!(
        live.word("a", false),
        Some(("live", "Done in 4.2 s".into()))
    );
    for (i, node) in [(1, "b"), (2, "c")] {
        live.apply(&step(i, node, StepStatus::Succeeded), 1_300);
    }
    // Log lines change no card.
    let line = RunEvent::Log {
        ordinal: Some(1),
        node_id: Some("b".into()),
        text: "x".into(),
    };
    assert_eq!(live.apply(&line, 1_350), None);
    assert!(live.step_of("b").unwrap().1.logged);
    live.apply(&done(RunStatus::Succeeded), 5_200);
    assert_eq!(live.phase, Phase::Ended(Ended::Succeeded));
    assert!(!live.active());
    assert_eq!(live.duration_ms(), Some(4_200));
    let counts = live.counts();
    assert_eq!((counts.ended, counts.total, counts.failed), (3, 3, 0));
}

#[test]
fn a_retried_step_shows_its_attempt_and_its_last_failure() {
    let mut live = run(Mode::Run);
    live.apply(&step(0, "a", StepStatus::Running), 1);
    let again = with(step(0, "a", StepStatus::Running), |e| set_attempt(e, 2));
    live.apply(&again, 2);
    assert!(live
        .word("a", false)
        .unwrap()
        .1
        .starts_with("Running · attempt 2 · since "));
    let failed = with(step(0, "a", StepStatus::Failed), |e| {
        set_attempt(e, 3);
        if let RunEvent::Step {
            failure_kind,
            next_step,
            ..
        } = e
        {
            *failure_kind = Some(FailureKind::Refused);
            *next_step = Some("Check the host.".into());
        }
    });
    live.apply(&failed, 3);
    assert_eq!(
        live.word("a", false),
        Some(("attention", "Failed · refused".into()))
    );
    let (_, a) = live.step_of("a").unwrap();
    assert_eq!(
        (a.attempt, a.next_step.as_deref()),
        (3, Some("Check the host."))
    );
    let skipped = with(step(1, "b", StepStatus::Skipped), |e| {
        if let RunEvent::Step {
            detail, attempt, ..
        } = e
        {
            *detail = Some("an earlier step it waits for failed".into());
            *attempt = 0;
        }
    });
    live.apply(&skipped, 4);
    assert_eq!(
        live.word("b", false).unwrap().1,
        "Skipped · an earlier step failed"
    );
    live.apply(&done(RunStatus::Failed), 5);
    let counts = live.counts();
    assert_eq!((counts.failed, counts.ended), (1, 3));
}

#[test]
fn a_cancel_waits_for_the_engine_and_steps_that_never_started_say_so() {
    let mut live = run(Mode::Run);
    live.started("r1");
    live.apply(&step(0, "a", StepStatus::Running), 1);
    assert!(live.cancelling());
    assert_eq!(live.phase, Phase::Cancelling);
    // Still going until the engine says it ended.
    assert!(live.active());
    let never = with(step(1, "b", StepStatus::Cancelled), |e| set_attempt(e, 0));
    live.apply(&never, 2);
    assert_eq!(live.word("b", false), Some(("idle", "Cancelled".into())));
    // The engine ends without reporting "c": it never started.
    live.apply(&done(RunStatus::Cancelled), 3);
    assert_eq!(live.phase, Phase::Ended(Ended::Cancelled));
    assert_eq!(live.word("c", false), Some(("idle", "Cancelled".into())));
    assert!(!live.cancelling(), "an ended run cannot be cancelled");
}

#[test]
fn a_step_the_mode_leaves_out_is_neither_counted_nor_shown() {
    let steps = vec![("a".to_string(), false), ("b".to_string(), true)];
    let mut live = RunLive::new(Mode::Node, 1, steps, String::new(), 0);
    assert_eq!(live.counts().total, 1);
    assert_eq!(live.word("a", false), None);
    // The engine also reports it as not part of the run.
    let left_out = with(step(0, "a", StepStatus::Skipped), |e| {
        if let RunEvent::Step { detail, .. } = e {
            *detail = Some("not part of this run".into());
        }
    });
    live.apply(&left_out, 1);
    assert_eq!(live.word("a", false), None);
    assert_eq!(live.counts().total, 1);
    assert_eq!(live.word("not a step", false), None);
}

#[test]
fn a_dry_run_says_what_each_check_found_until_the_graph_changes() {
    let mut live = run(Mode::Check);
    for (i, node, verdict) in [
        (0, "a", DryVerdict::WillChange),
        (1, "b", DryVerdict::UpToDate),
        (2, "c", DryVerdict::Unsupported),
    ] {
        let found = with(step(i, node, StepStatus::Succeeded), |e| {
            if let RunEvent::Step { verdict: v, .. } = e {
                *v = Some(verdict);
            }
        });
        live.apply(&found, 10);
    }
    live.apply(&done(RunStatus::Succeeded), 3_100);
    assert_eq!(
        live.word("a", false),
        Some(("attention", "Will change".into()))
    );
    assert_eq!(live.word("b", false), Some(("live", "Up to date".into())));
    let counts = live.counts();
    assert_eq!(
        (counts.will_change, counts.up_to_date, counts.unsupported),
        (1, 1, 1)
    );
    // The graph changed: the verdicts are out of date.
    assert!(!live.outdated("shape"));
    assert!(live.outdated("other shape"));
    assert_eq!(
        live.word("a", true),
        Some(("idle", "Outdated check".into()))
    );
    // Only a dry run goes out of date.
    assert!(!run(Mode::Run).outdated("other shape"));
}

#[test]
fn moving_or_renaming_cards_does_not_outdate_a_check_but_a_setting_does() {
    let mut graph = Workflow::default();
    add_node(&mut graph, "automation.custom_script", 0.0, 0.0);
    let before = run_shape(&graph);
    graph.nodes[0].x = 400.0;
    graph.nodes[0].title = "Renamed".into();
    graph.viewport.zoom = 2.0;
    assert_eq!(run_shape(&graph), before);
    graph.nodes[0]
        .params
        .insert("port".into(), serde_json::json!(2222));
    assert_ne!(run_shape(&graph), before);
}

#[test]
fn a_deleted_node_leaves_the_run_but_its_step_keeps_its_place() {
    let mut live = run(Mode::Run);
    live.apply(&step(1, "b", StepStatus::Running), 1);
    live.forget_missing(&["a", "c"].into_iter().collect());
    assert_eq!(live.word("b", false), None);
    live.apply(&step(2, "c", StepStatus::Running), 2);
    assert_eq!(live.word("c", false).unwrap().0, "busy");
}

#[test]
fn a_refused_run_says_why_in_the_bar() {
    let mut live = run(Mode::Run);
    live.refused("Enter the sudo password.", 2_000);
    let shown = bar(&live, false);
    assert_eq!(
        (shown.tone, shown.state.as_str()),
        ("attention", "Did not start")
    );
    assert_eq!(shown.summary, "Enter the sudo password.");
    assert!(!shown.active && !shown.retry);
    // The cards go back to what they said before the run was asked for.
    assert_eq!(live.word("a", false), None);
}

#[test]
fn the_run_bar_follows_the_run_from_start_to_end() {
    let mut live = run(Mode::Node);
    let shown = bar(&live, false);
    assert_eq!(
        (
            shown.mode.as_str(),
            shown.tone,
            shown.state.as_str(),
            shown.count.as_str()
        ),
        ("Node", "busy", "Starting", "0 of 3 steps")
    );
    assert!(shown.active && !shown.cancelling);
    live.started("r9");
    live.apply(&step(0, "a", StepStatus::Succeeded), 1_500);
    let shown = bar(&live, false);
    assert_eq!(
        (shown.state.as_str(), shown.count.as_str()),
        ("Running", "1 of 3 steps")
    );
    live.cancelling();
    let shown = bar(&live, false);
    assert!(shown.cancelling && shown.active);
    live.apply(&step(1, "b", StepStatus::Failed), 2_000);
    live.apply(&done(RunStatus::Failed), 3_000);
    let shown = bar(&live, false);
    assert_eq!((shown.tone, shown.state.as_str()), ("attention", "Failed"));
    assert_eq!(shown.count, "3 of 3 steps, 1 failed");
    assert!(shown.retry && !shown.active && !shown.run_changes);
}

#[test]
fn a_finished_run_says_how_long_it_took() {
    let mut live = run(Mode::Run);
    live.apply(&done(RunStatus::Succeeded), 13_300);
    assert_eq!(bar(&live, false).state, "Done in 12.3 s");
    let mut cancelled = run(Mode::FromHere);
    cancelled.apply(&done(RunStatus::Cancelled), 2_000);
    let shown = bar(&cancelled, false);
    assert_eq!(
        (shown.mode.as_str(), shown.tone, shown.state.as_str()),
        ("From here", "idle", "Cancelled")
    );
}

#[test]
fn a_dry_run_bar_counts_findings_and_offers_run_changes_while_current() {
    let mut live = run(Mode::Check);
    for (i, node, verdict) in [
        (0, "a", DryVerdict::WillChange),
        (1, "b", DryVerdict::UpToDate),
        (2, "c", DryVerdict::Unsupported),
    ] {
        let found = with(step(i, node, StepStatus::Succeeded), |e| {
            if let RunEvent::Step { verdict: v, .. } = e {
                *v = Some(verdict);
            }
        });
        live.apply(&found, 10);
    }
    live.apply(&done(RunStatus::Succeeded), 4_100);
    let shown = bar(&live, false);
    assert_eq!(shown.mode, "Check only");
    assert_eq!(shown.state, "Checked in 3.1 s");
    assert_eq!(
        shown.summary,
        "1 would change · 1 up to date · 1 unsupported"
    );
    assert!(shown.run_changes && !shown.retry);
    let stale = bar(&live, true);
    assert_eq!(
        (stale.tone, stale.state.as_str()),
        ("idle", "Outdated check")
    );
    assert!(!stale.run_changes);
}

#[test]
fn a_partial_check_counts_its_findings_but_offers_no_run_of_the_whole_workflow() {
    let mut live = run(Mode::CheckPart);
    let found = with(step(0, "a", StepStatus::Succeeded), |e| {
        if let RunEvent::Step { verdict, .. } = e {
            *verdict = Some(DryVerdict::WillChange);
        }
    });
    live.apply(&found, 10);
    live.apply(&done(RunStatus::Succeeded), 2_100);
    let shown = bar(&live, false);
    assert_eq!(shown.mode, "Partial check");
    assert!(shown.state.starts_with("Checked"), "{}", shown.state);
    assert!(shown.summary.starts_with("1 would change"));
    assert!(!shown.run_changes && !shown.retry);
    assert!(live.word("a", false).is_some());
    assert_eq!(bar(&live, true).state, "Outdated check");
}

#[test]
fn a_dry_run_that_finds_nothing_to_change_offers_no_run() {
    let mut live = run(Mode::Check);
    live.apply(&done(RunStatus::Succeeded), 10);
    let shown = bar(&live, false);
    assert_eq!(shown.summary, "0 would change · 0 up to date");
    assert!(!shown.run_changes);
}

#[test]
fn a_card_shows_the_run_then_the_check_then_review_then_the_node_state_then_the_last_run() {
    let line = |tone: &str, text: &str| Some((tone.to_string(), text.to_string()));
    let own = ("idle".to_string(), "Not run yet".to_string());
    let all = || Sources {
        live: line("busy", "Running"),
        dry: line("attention", "Will change"),
        review: line("attention", "Review script"),
        state: line("attention", "Stopped"),
        last_run: line("live", "Done in the last run"),
    };
    assert_eq!(status_line(all(), own.clone()).1, "Running");
    let no_live = Sources {
        live: None,
        ..all()
    };
    assert_eq!(status_line(no_live, own.clone()).1, "Will change");
    let review = Sources {
        live: None,
        dry: None,
        ..all()
    };
    assert_eq!(status_line(review, own.clone()).1, "Review script");
    let state = Sources {
        review: None,
        live: None,
        dry: None,
        ..all()
    };
    assert_eq!(status_line(state, own.clone()).1, "Stopped");
    let last = Sources {
        last_run: line("live", "Done in the last run"),
        ..Sources::default()
    };
    assert_eq!(status_line(last, own.clone()).1, "Done in the last run");
    assert_eq!(status_line(Sources::default(), own.clone()), own);
}

#[test]
fn a_finished_run_gives_way_to_a_node_state_read_after_it() {
    // Going: always the run's word.
    assert!(run_word_holds(true, false, None, Some(5)));
    // A dry run's verdicts stay until the next run.
    assert!(run_word_holds(false, true, Some(10), Some(20)));
    // A finished run or action: its result until the node's state is read again.
    assert!(run_word_holds(false, false, Some(10), None));
    assert!(run_word_holds(false, false, Some(10), Some(9)));
    assert!(!run_word_holds(false, false, Some(10), Some(10)));
    assert!(!run_word_holds(false, false, Some(10), Some(11)));
}

#[test]
fn a_node_action_bar_names_the_action_and_offers_no_retry() {
    let mut live = run(Mode::Action(senvakara_app::workflow::NodeAction::Stop));
    live.started("r1");
    let failed = with(step(0, "a", StepStatus::Failed), |e| {
        if let RunEvent::Step { failure_kind, .. } = e {
            *failure_kind = Some(FailureKind::SudoAuth);
        }
    });
    live.apply(&failed, 10);
    live.apply(&done(RunStatus::Failed), 20);
    let shown = bar(&live, false);
    assert_eq!(shown.mode, "Action · Stop");
    assert!(
        !shown.retry,
        "a retry would run the node's apply, not the action"
    );
    assert_eq!(live.sudo_failed(), vec!["a".to_string()]);
    assert_eq!(live.ended_at(), Some(20));
}
