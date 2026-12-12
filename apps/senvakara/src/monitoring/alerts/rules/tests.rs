use senvakara_app::monitoring::Rule;

use super::*;

fn utc(_: i64) -> i64 {
    0
}

fn rule(condition: serde_json::Value, hold_secs: u64) -> RuleView {
    let rule: Rule = serde_json::from_value(serde_json::json!({
        "id": "default.memory_pressure.c1",
        "name": "Memory pressure",
        "description": "Memory is short on this service",
        "signal": "pressure.memory",
        "condition": condition,
        "hold_secs": hold_secs,
        "severity": "warning",
        "scope": { "scope": "component", "component": "c1" },
        "repeat_secs": 0,
        "no_data_secs": null,
        "enabled": true,
        "version": 1,
        "origin": { "origin": "default", "key": "memory_pressure" },
        "muted_until_ms": null
    }))
    .expect("a rule as the store keeps it");
    RuleView {
        rule,
        app_id: "a1".into(),
        component_id: Some("c1".into()),
        host_id: None,
        default_key: Some("memory_pressure".into()),
        updated_at: String::new(),
    }
}

fn above() -> RuleView {
    rule(serde_json::json!({ "op": "above", "value": 90.0 }), 300)
}

#[test]
fn a_duration_is_written_in_its_largest_whole_units() {
    assert_eq!(duration_text(0), "0 s");
    assert_eq!(duration_text(45), "45 s");
    assert_eq!(duration_text(300), "5 min");
    assert_eq!(duration_text(5_400), "1 h 30 min");
    assert_eq!(duration_text(86_400), "1 d");
}

#[test]
fn a_duration_is_read_with_or_without_a_unit() {
    assert_eq!(parse_duration("90"), Ok(90));
    assert_eq!(parse_duration(" 90s "), Ok(90));
    assert_eq!(parse_duration("5m"), Ok(300));
    assert_eq!(parse_duration("2H"), Ok(7_200));
    assert_eq!(parse_duration("1d"), Ok(86_400));
    assert_eq!(parse_duration("0"), Ok(0));
    for bad in [
        "",
        "m",
        "-5",
        "1.5m",
        "five",
        "5 minutes",
        "99999999999999999999d",
    ] {
        let problem = parse_duration(bad).unwrap_err();
        assert!(problem.contains("90s, 5m, 2h, 1d"), "{bad}: {problem}");
    }
}

#[test]
fn a_condition_says_its_limit_and_how_long_it_must_hold() {
    assert_eq!(
        condition_text(&above().rule.condition, "", 300),
        "Above 90, held for 5 min"
    );
    assert_eq!(
        condition_text(&Condition::Below { value: 0.5 }, "", 0),
        "Below 0.5, at once"
    );
    assert_eq!(
        condition_text(
            &Condition::Outside {
                low: 10.0,
                high: 20.0
            },
            "",
            60
        ),
        "Outside 10 to 20, held for 1 min"
    );
    assert_eq!(
        condition_text(
            &Condition::StateIs {
                any_of: vec!["failed".into(), "inactive".into()]
            },
            "",
            0
        ),
        "State is failed or inactive, at once"
    );
    assert_eq!(
        condition_text(&Condition::Changed, "", 0),
        "On every change"
    );
    assert_eq!(
        condition_text(&Condition::NoDataFor { secs: 600 }, "", 0),
        "No data for 10 min"
    );
}

#[test]
fn a_limit_carries_the_unit_of_the_signal_of_its_rule() {
    assert_eq!(signal_unit("tls.days_left"), "days");
    assert_eq!(signal_unit("disk.used_percent"), "%");
    assert_eq!(signal_unit("no.such.signal"), "");
    assert_eq!(
        condition_text(&Condition::Below { value: 14.0 }, "days", 0),
        "Below 14 days, at once"
    );
    assert_eq!(
        condition_text(
            &Condition::Outside {
                low: 10.0,
                high: 20.0
            },
            "%",
            0
        ),
        "Outside 10 to 20 %, at once"
    );
    // The rule of the tests watches `pressure.memory`.
    let row = rule_row(&above(), "", false, 0, &utc);
    assert_eq!(row.condition, "Above 90 %, held for 5 min");
    assert_eq!(row.threshold_unit, "%");
    let silence = rule(serde_json::json!({ "op": "no_data_for", "secs": 600 }), 0);
    assert_eq!(rule_row(&silence, "", false, 0, &utc).threshold_unit, "");
}

#[test]
fn the_threshold_field_shows_what_the_condition_holds_and_reads_it_back() {
    let band = Condition::Outside {
        low: 10.0,
        high: 20.0,
    };
    assert_eq!(threshold_text(&band), "10, 20");
    assert_eq!(
        with_threshold(&band, threshold_text(&band).as_str()),
        Ok(band.clone())
    );
    let silence = Condition::NoDataFor { secs: 600 };
    assert_eq!(threshold_text(&silence), "10m");
    assert_eq!(
        with_threshold(&silence, "15m"),
        Ok(Condition::NoDataFor { secs: 900 })
    );
    assert_eq!(threshold_label(&Condition::Changed), "");
    assert_eq!(threshold_text(&Condition::Changed), "");
    assert_eq!(
        with_threshold(&Condition::Changed, "anything"),
        Ok(Condition::Changed)
    );
}

#[test]
fn a_threshold_that_is_not_a_number_is_refused_with_the_way_to_write_one() {
    let condition = Condition::Above { value: 90.0 };
    for bad in ["", "ninety", "NaN", "inf", "90 %"] {
        let problem = with_threshold(&condition, bad).unwrap_err();
        assert!(problem.contains("as a number"), "{bad}: {problem}");
    }
    let band = Condition::Outside {
        low: 10.0,
        high: 20.0,
    };
    assert!(with_threshold(&band, "10").unwrap_err().contains("comma"));
    assert!(with_threshold(&band, "20, 10")
        .unwrap_err()
        .contains("smaller than the high"));
    assert!(with_threshold(&Condition::NoDataFor { secs: 60 }, "0")
        .unwrap_err()
        .contains("at least one second"));
}

#[test]
fn an_edit_holds_only_what_changed_and_nothing_when_nothing_did() {
    let rule = above();
    assert_eq!(edit_of(&rule, "90", "5m"), Ok(RuleEdit::default()));
    assert_eq!(
        edit_of(&rule, " 95.5 ", "5m"),
        Ok(RuleEdit {
            condition: Some(Condition::Above { value: 95.5 }),
            ..RuleEdit::default()
        })
    );
    assert_eq!(
        edit_of(&rule, "90", "0"),
        Ok(RuleEdit {
            hold_secs: Some(0),
            ..RuleEdit::default()
        })
    );
    assert_eq!(hold_text(&rule), "5m");
}

#[test]
fn a_bad_hold_names_its_field_and_a_hold_over_a_week_is_refused() {
    let rule = above();
    assert!(edit_of(&rule, "90", "soon")
        .unwrap_err()
        .starts_with("Hold: "));
    assert_eq!(
        edit_of(&rule, "90", "8d").unwrap_err(),
        "Hold: at most 7 d. A rule that waits longer tells nothing in time."
    );
    assert!(edit_of(&rule, "x", "5m")
        .unwrap_err()
        .contains("as a number"));
}

#[test]
fn a_rule_is_off_muted_firing_or_has_no_open_alert() {
    let now = 1_800_000_000_000;
    let mut one = above();
    assert_eq!(
        rule_state(&one, false, now, &utc),
        ("live", "No open alert".to_string())
    );
    assert_eq!(
        rule_state(&one, true, now, &utc),
        ("attention", "Firing".to_string())
    );
    one.rule.muted_until_ms = Some(now + 60_000);
    assert!(rule_state(&one, true, now, &utc)
        .1
        .starts_with("Muted until "));
    one.rule.enabled = false;
    assert_eq!(
        rule_state(&one, true, now, &utc),
        ("idle", "Off".to_string())
    );
}

#[test]
fn a_row_carries_the_condition_the_subject_and_whether_it_is_a_default() {
    let row = rule_row(&above(), "web", false, 0, &utc);
    assert_eq!(row.id, "default.memory_pressure.c1");
    assert_eq!(row.condition, "Above 90 %, held for 5 min  ·  web");
    assert_eq!(row.description, "Memory is short on this service.");
    assert_eq!(row.severity, "Warning");
    assert_eq!(row.threshold_label, "Fires above");
    assert!(row.is_default && row.enabled && !row.muted);
    let mut own = above();
    own.default_key = None;
    assert!(!rule_row(&own, "", false, 0, &utc).is_default);
    assert_eq!(
        rule_row(&own, "", false, 0, &utc).condition,
        "Above 90 %, held for 5 min"
    );
}

#[test]
fn a_mute_lasts_as_long_as_the_picked_choice() {
    assert_eq!(mute_until(1_000, 0), 1_000 + 3_600_000);
    assert_eq!(mute_until(1_000, 3), 1_000 + 604_800_000);
    assert_eq!(mute_until(1_000, 9), 1_000 + 3_600_000, "outside the list");
    assert_eq!(mute_until(1_000, -1), 1_000 + 3_600_000);
}

#[test]
fn removing_a_default_says_where_it_can_be_restored() {
    assert!(remove_body(true).contains("Removed default rules"));
    assert!(remove_body(false).contains("cannot be restored"));
    let removed = RemovedDefault {
        rule_id: "default.disk.h1".into(),
        subject: "h1".into(),
        default_key: "disk_nearly_full".into(),
        name: "Disk nearly full".into(),
    };
    let row = removed_row(&removed, "prod-1");
    assert_eq!(
        (row.name.as_str(), row.subject.as_str()),
        ("Disk nearly full", "prod-1")
    );
}
