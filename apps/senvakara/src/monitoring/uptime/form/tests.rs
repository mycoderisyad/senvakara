use senvakara_app::monitoring::CheckSpec;

use super::*;

fn utc(_: i64) -> i64 {
    0
}

fn fields(kind: i32) -> Fields {
    Fields {
        kind,
        name: "Website".into(),
        ..Fields::default()
    }
}

fn view(target: Target) -> CheckView {
    CheckView {
        spec: CheckSpec {
            id: "k1".into(),
            name: "Website".into(),
            interval_secs: 30,
            timeout_secs: 5,
            window: StatusWindow {
                checks: 4,
                failures: 2,
            },
            allow_private: true,
            paused: false,
            target,
        },
        paused: false,
        component_id: Some("c1".into()),
    }
}

#[test]
fn a_new_http_check_takes_the_hubs_defaults() {
    let draft = draft_of(
        &Fields {
            url: " https://app.example.com/health ".into(),
            ..fields(0)
        },
        Some("c1".into()),
    )
    .unwrap();
    assert_eq!((draft.interval_secs, draft.timeout_secs), (60, 10));
    assert_eq!((draft.window.checks, draft.window.failures), (5, 3));
    assert_eq!(draft.component_id.as_deref(), Some("c1"));
    let Target::Http(http) = draft.target else {
        panic!("an HTTP check");
    };
    assert_eq!(http.url, "https://app.example.com/health");
    assert_eq!(http.method, HttpMethod::Get);
    assert_eq!(http.accepted, ["200-299"]);
    assert_eq!(http.body, None);
    assert!(http.follow_redirects);
}

#[test]
fn the_body_match_is_read_by_its_kind() {
    let with = |body_kind: i32, body: &str, equals: &str| {
        let fields = Fields {
            url: "https://app.example.com".into(),
            body_kind,
            body: body.into(),
            equals: equals.into(),
            ..fields(0)
        };
        draft_of(&fields, None).map(|draft| match draft.target {
            Target::Http(http) => http.body,
            _ => None,
        })
    };
    assert_eq!(
        with(1, "ok", ""),
        Ok(Some(BodyMatch::Text { text: "ok".into() }))
    );
    assert_eq!(
        with(3, "$.status", "\"ok\""),
        Ok(Some(BodyMatch::Json {
            path: "$.status".into(),
            equals: Some(serde_json::json!("ok")),
        }))
    );
    assert_eq!(
        with(3, "$.status", ""),
        Ok(Some(BodyMatch::Json {
            path: "$.status".into(),
            equals: None,
        }))
    );
    assert!(with(3, "$.status", "ok")
        .unwrap_err()
        .contains("JSON value"));
    assert_eq!(
        with(2, " ", ""),
        Err("Enter the regular expression.".to_string())
    );
}

#[test]
fn a_field_that_is_missing_or_not_a_number_names_itself() {
    assert_eq!(
        draft_of(&fields(0), None),
        Err("Enter the address.".to_string())
    );
    let no_name = Fields {
        name: " ".into(),
        url: "https://app.example.com".into(),
        ..fields(0)
    };
    assert_eq!(
        draft_of(&no_name, None),
        Err("Enter a name for the check.".to_string())
    );
    let tcp = Fields {
        host: "db.example.com".into(),
        ..fields(1)
    };
    assert_eq!(draft_of(&tcp, None), Err("Enter the port.".to_string()));
    let bad_port = Fields {
        port: "http".into(),
        ..tcp
    };
    assert_eq!(
        draft_of(&bad_port, None),
        Err("The port needs a whole number.".to_string())
    );
    let dns = Fields {
        host: "example.com".into(),
        expect: "not an address".into(),
        ..fields(2)
    };
    assert!(draft_of(&dns, None).unwrap_err().contains("IPv4 or IPv6"));
}

#[test]
fn a_certificate_check_defaults_to_port_443() {
    let draft = draft_of(
        &Fields {
            host: "app.example.com".into(),
            ..fields(3)
        },
        None,
    )
    .unwrap();
    assert_eq!(
        draft.target,
        Target::Certificate {
            host: "app.example.com".into(),
            port: 443,
            warn_days: 14,
        }
    );
}

#[test]
fn a_heartbeat_has_no_token_of_the_form_and_ignores_the_interval_fields() {
    let draft = draft_of(
        &Fields {
            interval: "not shown".into(),
            private: true,
            period: "3600".into(),
            grace: "120".into(),
            ..fields(5)
        },
        None,
    )
    .unwrap();
    assert_eq!(
        draft.target,
        Target::Heartbeat {
            token: None,
            period_secs: 3600,
            grace_secs: 120,
        }
    );
    assert_eq!(draft.interval_secs, 60);
    assert!(!draft.allow_private);
}

#[test]
fn an_edited_check_fills_the_dialog_and_comes_back_unchanged() {
    let targets = [
        Target::Http(HttpTarget {
            url: "https://app.example.com/health".into(),
            method: HttpMethod::Head,
            accepted: vec!["200".into(), "301-302".into()],
            body: Some(BodyMatch::Json {
                path: "$.ok".into(),
                equals: Some(serde_json::json!(true)),
            }),
            follow_redirects: false,
            max_body_bytes: BODY_BYTES,
        }),
        Target::Tcp {
            host: "db.example.com".into(),
            port: 5432,
        },
        Target::Dns {
            name: "example.com".into(),
            expect: Some("2001:db8::1".parse().unwrap()),
        },
        Target::Certificate {
            host: "app.example.com".into(),
            port: 8443,
            warn_days: 30,
        },
        Target::Ping {
            host: "192.0.2.7".into(),
        },
    ];
    for target in targets {
        let check = view(target);
        let draft = draft_of(&fields_of(&check), check.component_id.clone()).unwrap();
        assert_eq!(draft.target, check.spec.target);
        assert_eq!(draft.name, "Website");
        assert_eq!((draft.interval_secs, draft.timeout_secs), (30, 5));
        assert_eq!((draft.window.checks, draft.window.failures), (4, 2));
        assert!(draft.allow_private);
    }
}

#[test]
fn a_window_that_runs_once_is_read_in_local_time() {
    let once = WindowFields {
        label: " Migration ",
        weekly: false,
        start: "2027-01-15 08:00",
        end: "2027-01-15 10:00",
        weekday: 0,
        time: "",
        minutes: "",
    };
    let entry = window_of(&once, Some("k1".into()), &utc).unwrap();
    assert_eq!(entry.label, "Migration");
    assert_eq!(entry.check_id.as_deref(), Some("k1"));
    assert_eq!(
        entry.window,
        MaintenanceWindow::Once {
            start_ms: 1_800_000_000_000,
            end_ms: 1_800_007_200_000,
        }
    );
    // Two hours east of UTC the same wall clock is two hours earlier.
    let east = |_: i64| 7_200_000;
    let entry = window_of(&once, None, &east).unwrap();
    assert_eq!(
        entry.window,
        MaintenanceWindow::Once {
            start_ms: 1_800_000_000_000 - 7_200_000,
            end_ms: 1_800_007_200_000 - 7_200_000,
        }
    );
}

#[test]
fn a_window_must_have_a_label_and_end_after_it_starts() {
    let fields = |label: &'static str, start: &'static str, end: &'static str| WindowFields {
        label,
        weekly: false,
        start,
        end,
        weekday: 0,
        time: "",
        minutes: "",
    };
    assert_eq!(
        window_of(
            &fields("", "2027-01-15 08:00", "2027-01-15 10:00"),
            None,
            &utc
        ),
        Err("Enter a label for the window.".to_string())
    );
    assert_eq!(
        window_of(
            &fields("x", "2027-01-15 10:00", "2027-01-15 08:00"),
            None,
            &utc
        ),
        Err("The window must end after it starts.".to_string())
    );
    assert!(
        window_of(&fields("x", "tomorrow", "2027-01-15 08:00"), None, &utc)
            .unwrap_err()
            .contains("YYYY-MM-DD HH:MM")
    );
}

#[test]
fn a_weekly_window_is_a_day_a_start_in_utc_and_a_length() {
    let weekly = |weekday: i32, time: &'static str, minutes: &'static str| WindowFields {
        label: "Backup",
        weekly: true,
        start: "",
        end: "",
        weekday,
        time,
        minutes,
    };
    assert_eq!(
        window_of(&weekly(6, "02:05", "90"), None, &utc).map(|entry| entry.window),
        Ok(MaintenanceWindow::Weekly {
            weekday: 6,
            start_minute: 125,
            duration_mins: 90,
        })
    );
    assert!(window_of(&weekly(0, "25:00", "60"), None, &utc)
        .unwrap_err()
        .contains("HH:MM"));
    assert!(window_of(&weekly(0, "02:00", "an hour"), None, &utc)
        .unwrap_err()
        .contains("whole number"));
    assert!(window_of(&weekly(7, "02:00", "60"), None, &utc).is_err());
}
