//! The state machine driven by a clock the test controls.

use super::*;

const SECOND: UnixMs = 1_000;
const MINUTE: UnixMs = 60 * SECOND;

/// A rule and the state of one subject, evaluated at times the test sets.
struct Bench {
    rule: Rule,
    state: RuleState,
    now: UnixMs,
    log: Vec<Transition>,
}

impl Bench {
    fn new(rule: Rule) -> Self {
        Self {
            rule,
            state: RuleState::new(SubjectId::new("web")),
            now: 1_700_000_000_000,
            log: Vec::new(),
        }
    }

    fn at(&mut self, offset_ms: UnixMs) -> &mut Self {
        self.now += offset_ms;
        self
    }

    /// Evaluates once and returns the kinds and notify flags it produced.
    fn eval(&mut self, value: Option<Value>) -> Vec<(TransitionKind, bool)> {
        let result = evaluate(&self.rule, &self.state, value.as_ref(), self.now);
        self.state = result.state;
        let seen = result
            .transitions
            .iter()
            .map(|t| (t.kind, t.notify))
            .collect();
        self.log.extend(result.transitions);
        seen
    }

    fn number(&mut self, n: f64) -> Vec<(TransitionKind, bool)> {
        self.eval(Some(Value::Number(n)))
    }

    fn tick(&mut self) -> Vec<(TransitionKind, bool)> {
        self.eval(None)
    }
}

/// Disk above 90 % for 5 minutes, reminder every hour, No data after 10.
fn disk_rule() -> Rule {
    Rule {
        id: RuleId::new("disk"),
        name: "Disk nearly full".into(),
        description: "Check the disk.".into(),
        signal: SignalName::new("host.disk_used_percent"),
        condition: Condition::Above { value: 90.0 },
        hold_secs: 300,
        severity: Severity::Warning,
        scope: Scope::Component {
            component: SubjectId::new("web"),
        },
        repeat_secs: 3600,
        no_data_secs: Some(600),
        enabled: true,
        version: 1,
        origin: Origin::User,
        muted_until_ms: None,
    }
}

/// A bench whose disk rule has just started firing.
fn firing_bench() -> Bench {
    let mut bench = Bench::new(disk_rule());
    bench.number(95.0);
    bench.at(5 * MINUTE).number(95.0);
    assert!(bench.state.is_firing());
    bench
}

use TransitionKind::*;

#[test]
fn a_bad_value_is_pending_until_the_hold_has_passed_then_fires_once() {
    let mut bench = Bench::new(disk_rule());
    assert!(bench.number(95.0).is_empty());
    assert!(matches!(bench.state.phase, Phase::Pending { .. }));
    assert!(bench.at(4 * MINUTE).number(96.0).is_empty());
    assert_eq!(bench.at(MINUTE).number(96.0), vec![(StartedFiring, true)]);
    assert!(bench.at(MINUTE).number(97.0).is_empty());
}

#[test]
fn a_condition_that_clears_during_the_hold_never_fires() {
    let mut bench = Bench::new(disk_rule());
    bench.number(95.0);
    assert!(bench.at(2 * MINUTE).number(50.0).is_empty());
    assert_eq!(bench.state.phase, Phase::Ok);
    bench.at(4 * MINUTE).number(95.0);
    assert!(
        bench.at(MINUTE).number(95.0).is_empty(),
        "the hold restarted"
    );
}

#[test]
fn a_good_value_resolves_a_firing_alert_with_one_notification() {
    let mut bench = firing_bench();
    assert_eq!(bench.at(MINUTE).number(40.0), vec![(Resolved, true)]);
    assert!(bench.at(MINUTE).number(40.0).is_empty());
    assert_eq!(bench.state.phase, Phase::Ok);
}

#[test]
fn silence_moves_to_no_data_and_data_brings_it_back() {
    let mut bench = Bench::new(disk_rule());
    bench.number(50.0);
    assert!(bench.at(9 * MINUTE).tick().is_empty());
    assert_eq!(bench.at(MINUTE).tick(), vec![(NoDataStarted, true)]);
    assert!(bench.at(MINUTE).tick().is_empty());
    assert_eq!(bench.at(MINUTE).number(50.0), vec![(NoDataEnded, false)]);
    assert_eq!(bench.state.phase, Phase::Ok);
}

#[test]
fn a_rule_that_never_sees_data_goes_to_no_data_from_its_first_tick() {
    let mut bench = Bench::new(disk_rule());
    assert!(bench.tick().is_empty());
    assert_eq!(bench.at(10 * MINUTE).tick(), vec![(NoDataStarted, true)]);
}

#[test]
fn a_firing_alert_whose_source_goes_silent_is_held_not_resolved() {
    let mut bench = firing_bench();
    assert!(bench.at(5 * MINUTE).tick().is_empty());
    assert_eq!(bench.at(5 * MINUTE).tick(), vec![(NoDataStarted, true)]);
    assert!(bench.state.is_firing());
    // No reminder while nothing can be seen.
    assert!(bench.at(2 * 60 * MINUTE).tick().is_empty());
    // Back with the same bad value: firing again, not told as new.
    let back = bench.at(MINUTE).number(95.0);
    assert_eq!(back[0], (NoDataEnded, false));
    assert!(!back.contains(&(StartedFiring, true)));
    assert!(matches!(bench.state.phase, Phase::Firing(_)));
}

#[test]
fn a_held_alert_resolves_only_on_a_good_observation() {
    let mut bench = firing_bench();
    bench.at(10 * MINUTE).tick();
    assert_eq!(
        bench.at(MINUTE).number(10.0),
        vec![(NoDataEnded, false), (Resolved, true)]
    );
}

#[test]
fn an_unreadable_observation_counts_as_silence() {
    let mut bench = firing_bench();
    for _ in 0..10 {
        bench.at(MINUTE).eval(Some(Value::Text("garbage".into())));
    }
    assert!(matches!(
        bench.state.phase,
        Phase::NoData { held: Some(_), .. }
    ));
    bench.at(MINUTE).number(f64::NAN);
    assert!(bench.state.is_firing());
}

#[test]
fn a_firing_alert_reminds_after_the_repeat_interval_and_not_before() {
    let mut bench = firing_bench();
    assert!(bench.at(59 * MINUTE).number(95.0).is_empty());
    assert_eq!(bench.at(MINUTE).number(95.0), vec![(RepeatDue, true)]);
    assert!(bench.at(30 * MINUTE).number(95.0).is_empty());
    assert!(bench.at(25 * MINUTE).number(95.0).is_empty());
    // A tick without data reminds too, as long as it is not No data.
    assert_eq!(bench.at(5 * MINUTE).tick(), vec![(RepeatDue, true)]);
}

#[test]
fn a_rule_without_repeat_tells_only_once() {
    let mut rule = disk_rule();
    rule.repeat_secs = 0;
    let mut bench = Bench::new(rule);
    bench.number(95.0);
    bench.at(5 * MINUTE).number(95.0);
    for _ in 0..10 {
        assert!(bench.at(60 * MINUTE).number(95.0).is_empty());
    }
}

#[test]
fn an_acknowledged_alert_stops_reminding_but_its_resolve_is_told() {
    let mut bench = firing_bench();
    assert!(bench.state.acknowledge());
    assert!(bench.at(3 * 60 * MINUTE).number(95.0).is_empty());
    assert_eq!(bench.at(MINUTE).number(10.0), vec![(Resolved, true)]);
    assert!(!bench.state.acknowledge(), "nothing left to acknowledge");
    // The next firing is not acknowledged.
    bench.at(MINUTE).number(95.0);
    bench.at(5 * MINUTE).number(95.0);
    assert_eq!(bench.at(60 * MINUTE).number(95.0), vec![(RepeatDue, true)]);
}

#[test]
fn a_muted_subject_keeps_its_state_and_records_without_notifying() {
    let mut bench = Bench::new(disk_rule());
    bench.state.mute_until(bench.now + 3 * 60 * MINUTE);
    bench.number(95.0);
    assert_eq!(
        bench.at(5 * MINUTE).number(95.0),
        vec![(StartedFiring, false)]
    );
    assert!(bench.state.is_firing());
    assert!(bench.at(90 * MINUTE).number(95.0).is_empty(), "no reminder");
    assert_eq!(bench.at(MINUTE).number(10.0), vec![(Resolved, false)]);
}

#[test]
fn a_mute_that_ends_while_firing_reminds_at_once() {
    let mut bench = Bench::new(disk_rule());
    let until = bench.now + 30 * MINUTE;
    bench.state.mute_until(until);
    bench.number(95.0);
    bench.at(5 * MINUTE).number(95.0);
    assert!(bench.at(20 * MINUTE).number(95.0).is_empty());
    // The mute ended at 30 minutes; the alert was never told.
    assert_eq!(bench.at(6 * MINUTE).number(95.0), vec![(RepeatDue, true)]);
    assert_eq!(
        bench.state.muted_until_ms, None,
        "an expired mute is dropped"
    );
    assert!(bench.at(30 * MINUTE).number(95.0).is_empty());
    assert_eq!(bench.at(30 * MINUTE).number(95.0), vec![(RepeatDue, true)]);
}

#[test]
fn a_mute_over_a_told_alert_resumes_its_reminders_on_schedule() {
    let mut bench = firing_bench();
    bench.state.mute_until(bench.now + 20 * MINUTE);
    assert!(bench.at(25 * MINUTE).number(95.0).is_empty());
    assert_eq!(bench.at(35 * MINUTE).number(95.0), vec![(RepeatDue, true)]);
}

#[test]
fn a_reminder_that_came_due_during_a_mute_is_sent_when_it_ends() {
    let mut bench = firing_bench();
    bench.state.mute_until(bench.now + 90 * MINUTE);
    assert!(
        bench.at(70 * MINUTE).number(95.0).is_empty(),
        "due but muted"
    );
    assert_eq!(bench.at(25 * MINUTE).number(95.0), vec![(RepeatDue, true)]);
}

#[test]
fn a_rule_wide_mute_silences_every_subject() {
    let mut rule = disk_rule();
    let mut bench = Bench::new(rule.clone());
    rule.muted_until_ms = Some(bench.now + 60 * MINUTE);
    bench.rule = rule;
    bench.number(95.0);
    assert_eq!(
        bench.at(5 * MINUTE).number(95.0),
        vec![(StartedFiring, false)]
    );
    assert_eq!(bench.at(60 * MINUTE).number(95.0), vec![(RepeatDue, true)]);
}

#[test]
fn a_flapping_value_inside_the_hold_never_fires() {
    let mut bench = Bench::new(disk_rule());
    for round in 0..20 {
        let value = if round % 2 == 0 { 95.0 } else { 50.0 };
        assert!(bench.at(MINUTE).number(value).is_empty());
    }
}

#[test]
fn a_flapping_value_without_hold_fires_and_resolves_each_time() {
    let mut rule = disk_rule();
    rule.hold_secs = 0;
    let mut bench = Bench::new(rule);
    for _ in 0..3 {
        assert_eq!(bench.at(MINUTE).number(95.0), vec![(StartedFiring, true)]);
        assert_eq!(bench.at(MINUTE).number(50.0), vec![(Resolved, true)]);
    }
    let mut inbox = Vec::new();
    for event in &bench.log {
        fold_inbox(&mut inbox, &AppId::new("shop").unwrap(), event);
    }
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].fired, 3);
}

#[test]
fn a_clock_going_backwards_restarts_the_hold() {
    let mut bench = Bench::new(disk_rule());
    bench.number(95.0);
    bench.at(4 * MINUTE).number(95.0);
    // The clock is set back an hour, then runs normally.
    assert!(bench.at(-60 * MINUTE).number(95.0).is_empty());
    assert!(
        bench.at(4 * MINUTE).number(95.0).is_empty(),
        "hold restarted"
    );
    assert_eq!(bench.at(MINUTE).number(95.0), vec![(StartedFiring, true)]);
}

#[test]
fn a_clock_going_backwards_neither_repeats_nor_resolves_nor_goes_silent() {
    let mut bench = firing_bench();
    assert!(bench.at(-3 * 60 * MINUTE).tick().is_empty());
    assert!(bench.state.is_firing());
    // The reminder counts from the new time, not from the old one.
    assert!(bench.at(59 * MINUTE).number(95.0).is_empty());
    assert_eq!(bench.at(MINUTE).number(95.0), vec![(RepeatDue, true)]);
}

#[test]
fn an_edit_that_moves_the_threshold_resolves_at_the_next_observation() {
    let mut bench = firing_bench();
    bench.rule.condition = Condition::Above { value: 98.0 };
    bench.rule.version = 2;
    assert_eq!(bench.at(MINUTE).number(95.0), vec![(Resolved, true)]);
    assert_eq!(bench.state.rule_version, Some(2));
}

#[test]
fn an_edit_that_keeps_the_condition_true_keeps_the_alert_without_a_new_firing() {
    let mut bench = firing_bench();
    bench.rule.severity = Severity::Critical;
    bench.rule.hold_secs = 3600;
    bench.rule.version = 2;
    assert!(bench.at(MINUTE).number(95.0).is_empty());
    assert!(matches!(bench.state.phase, Phase::Firing(_)));
    let reminder = bench.at(60 * MINUTE).eval(Some(Value::Number(95.0)));
    assert_eq!(reminder, vec![(RepeatDue, true)]);
    assert_eq!(
        bench.log.last().map(|t| t.severity),
        Some(Severity::Critical)
    );
}

#[test]
fn an_edit_while_pending_starts_the_hold_again() {
    let mut bench = Bench::new(disk_rule());
    bench.number(95.0);
    bench.rule.version = 2;
    assert!(bench.at(4 * MINUTE).number(95.0).is_empty());
    assert!(bench.at(4 * MINUTE).number(95.0).is_empty());
    assert_eq!(bench.at(MINUTE).number(95.0), vec![(StartedFiring, true)]);
}

#[test]
fn a_rule_pointed_at_another_signal_closes_its_alert_quietly() {
    let mut bench = firing_bench();
    bench.rule.signal = SignalName::new("host.inode_used_percent");
    bench.rule.version = 2;
    assert_eq!(bench.at(MINUTE).number(50.0), vec![(Resolved, false)]);
    assert_eq!(bench.state.phase, Phase::Ok);
}

#[test]
fn a_disabled_rule_closes_its_alert_quietly_and_stays_ok() {
    let mut bench = firing_bench();
    bench.rule.enabled = false;
    assert_eq!(bench.at(MINUTE).number(99.0), vec![(Resolved, false)]);
    assert!(bench.at(MINUTE).number(99.0).is_empty());
    assert_eq!(bench.state.phase, Phase::Ok);
}

#[test]
fn a_changed_value_fires_at_once_again_on_each_change_and_ends_quietly() {
    let mut rule = disk_rule();
    rule.condition = Condition::Changed;
    rule.no_data_secs = None;
    let mut bench = Bench::new(rule);
    let ports = |text: &str| Some(Value::Text(text.into()));
    assert!(bench.eval(ports("22,443")).is_empty(), "the baseline");
    assert_eq!(
        bench.at(MINUTE).eval(ports("22,443,8080")),
        vec![(StartedFiring, true)]
    );
    assert_eq!(
        bench.at(MINUTE).eval(ports("22,443,8080,9000")),
        vec![(StartedFiring, true)]
    );
    assert_eq!(
        bench.at(MINUTE).eval(ports("22,443,8080,9000")),
        vec![(Resolved, false)]
    );
}

#[test]
fn a_no_data_for_rule_fires_on_silence_and_resolves_on_the_next_ping() {
    let mut rule = disk_rule();
    rule.condition = Condition::NoDataFor { secs: 600 };
    rule.hold_secs = 0;
    let mut bench = Bench::new(rule);
    bench.number(1.0);
    assert!(bench.at(9 * MINUTE).tick().is_empty());
    assert_eq!(bench.at(MINUTE).tick(), vec![(StartedFiring, true)]);
    assert!(matches!(bench.state.phase, Phase::Firing(_)));
    assert_eq!(bench.at(MINUTE).number(1.0), vec![(Resolved, true)]);
}

#[test]
fn a_state_saved_as_json_continues_exactly_like_one_kept_in_memory() {
    let script: Vec<(UnixMs, Option<f64>)> = vec![
        (0, Some(95.0)),
        (5 * MINUTE, Some(95.0)),
        (60 * MINUTE, Some(96.0)),
        (11 * MINUTE, None),
        (MINUTE, Some(97.0)),
        (-30 * MINUTE, Some(97.0)),
        (90 * MINUTE, Some(10.0)),
        (MINUTE, Some(95.0)),
    ];
    let mut kept = Bench::new(disk_rule());
    let mut saved = Bench::new(disk_rule());
    for (step, value) in script {
        kept.at(step).eval(value.map(Value::Number));
        let text = serde_json::to_string(&saved.state).expect("state serialises");
        saved.state = serde_json::from_str(&text).expect("state reads back");
        let rule_text = serde_json::to_string(&saved.rule).expect("rule serialises");
        saved.rule = serde_json::from_str(&rule_text).expect("rule reads back");
        saved.at(step).eval(value.map(Value::Number));
        assert_eq!(kept.state, saved.state);
    }
    assert_eq!(kept.log, saved.log);
    assert!(kept.log.len() >= 5, "the script went through every state");
}
