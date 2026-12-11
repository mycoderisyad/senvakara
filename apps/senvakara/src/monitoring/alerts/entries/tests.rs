use senvakara_app::monitoring::JumpTarget;

use super::*;

fn utc(_: i64) -> i64 {
    0
}

fn name_of(id: &str) -> String {
    match id {
        "c1" => "web".to_string(),
        "c2" => "worker".to_string(),
        other => other.to_string(),
    }
}

fn entry() -> InboxView {
    InboxView {
        id: "e1".into(),
        app_id: "a1".into(),
        rule_id: "r1".into(),
        rule_name: "Memory pressure".into(),
        severity: Severity::Critical,
        open: true,
        first_ms: 1_800_000_000_000,
        last_ms: 1_800_000_600_000,
        fired: 3,
        no_data: 0,
        firing: vec!["c1".into()],
        subjects: vec!["c1".into(), "c2".into()],
        acknowledged: false,
        muted_until_ms: None,
        seen: false,
        target: Some(JumpTarget::Chart {
            app_id: "a1".into(),
            component_id: Some("c1".into()),
            host_id: None,
            signal: "pressure.memory".into(),
            from_ms: 1_800_000_000_000,
            to_ms: 1_800_000_600_000,
        }),
    }
}

#[test]
fn an_open_entry_is_open_until_it_is_acknowledged_muted_or_resolved() {
    let now = 1_800_000_700_000;
    assert_eq!(
        entry_state(&entry(), now, &utc),
        ("attention", "Open".to_string())
    );
    let mut acknowledged = entry();
    acknowledged.acknowledged = true;
    assert_eq!(
        entry_state(&acknowledged, now, &utc),
        ("idle", "Acknowledged".to_string())
    );
    let mut muted = entry();
    muted.muted_until_ms = Some(now + 3_600_000);
    let (tone, word) = entry_state(&muted, now, &utc);
    assert_eq!(tone, "idle");
    assert!(word.starts_with("Muted until "), "{word}");
    muted.muted_until_ms = Some(now - 1);
    assert_eq!(
        entry_state(&muted, now, &utc).1,
        "Open",
        "a mute that ran out"
    );
    let mut resolved = entry();
    resolved.open = false;
    resolved.muted_until_ms = Some(now + 1);
    assert_eq!(
        entry_state(&resolved, now, &utc),
        ("live", "Resolved".to_string())
    );
}

#[test]
fn a_row_names_the_rule_the_subjects_and_both_times() {
    let row = alert_row(&entry(), &name_of, 1_800_000_700_000, &utc);
    assert_eq!(row.title, "Memory pressure");
    assert_eq!(row.severity, "Critical");
    assert_eq!(row.detail, "Firing on web  ·  fired 3 times");
    assert!(row.times.starts_with("First ") && row.times.contains("  ·  last "));
    assert!(row.unseen && row.open && !row.muted && !row.acknowledged);
    assert!(row.jump.starts_with("Opens the Metrics tab at "));
}

#[test]
fn a_resolved_entry_says_where_it_was_and_counts_the_silences() {
    let mut resolved = entry();
    resolved.open = false;
    resolved.firing.clear();
    resolved.fired = 1;
    resolved.no_data = 2;
    resolved.target = None;
    let row = alert_row(&resolved, &name_of, 0, &utc);
    assert_eq!(
        row.detail,
        "Was on web, worker  ·  fired 1 time  ·  went silent 2 times"
    );
    assert_eq!(row.jump, "", "an entry without a target offers no jump");
}

#[test]
fn many_subjects_are_named_up_to_three_and_then_counted() {
    let mut wide = entry();
    wide.firing = (1..=5).map(|n| format!("s{n}")).collect();
    assert_eq!(
        entry_detail(&wide, &name_of),
        "Firing on s1, s2, s3 and 2 more  ·  fired 3 times"
    );
}

#[test]
fn an_event_says_what_happened_to_whom_at_which_value() {
    let event = InboxEventView {
        at_ms: 1_800_000_000_000,
        subject: "c1".into(),
        kind: TransitionKind::StartedFiring,
        value: Some(Value::Number(93.5)),
        notified: true,
        detail: None,
    };
    assert_eq!(
        event_row(&event, &name_of, &utc).text,
        "web started firing at 93.5."
    );
    let silent = InboxEventView {
        kind: TransitionKind::NoDataStarted,
        value: Some(Value::Text("fail\u{7}ed".into())),
        notified: false,
        detail: Some("run 42".into()),
        ..event
    };
    assert_eq!(
        event_row(&silent, &name_of, &utc).text,
        "web stopped reporting at fail ed. run 42. No notification was sent."
    );
}

#[test]
fn the_badges_count_open_entries_and_unread_ones_per_app() {
    let mut closed = entry();
    closed.open = false;
    let mut other = entry();
    other.app_id = "a2".into();
    let inbox = [entry(), entry(), closed, other];
    let unread = [
        UnreadCount {
            app_id: "a1".into(),
            unread: 1,
        },
        UnreadCount {
            app_id: "a3".into(),
            unread: 4,
        },
    ];
    let by_app = counts(&inbox, &unread);
    assert_eq!(by_app["a1"], Counts { open: 2, unread: 1 });
    assert_eq!(by_app["a2"], Counts { open: 1, unread: 0 });
    assert_eq!(by_app["a3"], Counts { open: 0, unread: 4 });
    assert!(counts(&[], &[]).is_empty());
}
