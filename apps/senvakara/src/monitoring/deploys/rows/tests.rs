use senvakara_app::monitoring::{
    DeployItem, Reason, ServiceHealthView, TrafficPointView, Unavailable,
};
use slint::Model;

use super::*;

fn utc(_: i64) -> i64 {
    0
}

fn entry(provider: &str, state: &str) -> DeployEntry {
    DeployEntry {
        component_id: "c1".into(),
        component: "Shop front".into(),
        item: DeployItem {
            id: "dpl_1".into(),
            provider: provider.into(),
            state: state.into(),
            environment: Some("production".into()),
            branch: Some("main".into()),
            sha: Some("1a2b3c4d5e6f".into()),
            message: Some("Fix the\tcart\u{1b}[31m total".into()),
            author: None,
            url: Some("https://example.invalid/run/1".into()),
            at_ms: Some(1_800_000_000_000),
        },
    }
}

fn gap(reason: Reason, sentence: &str) -> Unavailable {
    Unavailable {
        reason,
        sentence: sentence.into(),
    }
}

#[test]
fn each_provider_is_asked_only_for_what_it_has() {
    assert_eq!(
        offers("vercel:shop"),
        Offers {
            domains: true,
            ..Offers::default()
        }
    );
    assert!(offers("cloudflare-worker:acc/api").traffic);
    assert!(offers("cloudflare-zone:z1").traffic);
    assert_eq!(offers("cloudflare-pages:acc/site"), Offers::default());
    let database = offers("supabase:ref");
    assert!(database.health && database.traffic && !database.domains);
    assert!(offers("github:acme/shop").alerts);
    assert_eq!(offers("nonsense"), Offers::default());
}

#[test]
fn a_state_is_a_word_with_the_shape_of_how_it_ended() {
    assert_eq!(state_view("READY"), ("live", "READY".to_string()));
    assert_eq!(state_view("failure"), ("attention", "Failure".to_string()));
    assert_eq!(
        state_view("in_progress"),
        ("idle", "In progress".to_string())
    );
    assert_eq!(state_view(""), ("idle", "Unknown".to_string()));
}

#[test]
fn a_row_shows_plain_text_the_short_commit_and_no_link() {
    let row = deploy_row(&entry("vercel", "ready"), Some(2), &utc);
    assert_eq!(row.state, "Ready");
    assert_eq!(row.tone, "live");
    assert_eq!(row.title, "Fix the cart [31m total");
    assert_eq!(
        row.detail,
        "Shop front  ·  Vercel  ·  production  ·  main  ·  1a2b3c4"
    );
    assert!(!row.detail.contains("https://"));
    assert_eq!(row.log, 2);
    assert!(!row.when.is_empty());
}

#[test]
fn a_row_without_message_or_time_says_so_and_has_no_made_up_value() {
    let mut bare = entry("github", "success");
    bare.item.message = None;
    bare.item.at_ms = None;
    let row = deploy_row(&bare, None, &utc);
    assert_eq!(row.title, "No commit message from the provider");
    assert_eq!(row.when, "Time not given");
    assert_eq!(row.log, -1);
    assert!(row.detail.contains("GitHub Actions"));
}

#[test]
fn only_a_vercel_deployment_has_a_build_log() {
    assert!(has_build_log(&entry("vercel", "ready")));
    assert!(!has_build_log(&entry("cloudflare", "success")));
    assert!(!has_build_log(&entry("github", "success")));
}

#[test]
fn a_component_that_could_not_be_read_says_why_and_when_to_try_again() {
    let gaps = [DeployGap {
        component_id: "c2".into(),
        component: "API".into(),
        unavailable: gap(
            Reason::RateLimited {
                retry_after_secs: 30,
            },
            "Cloudflare's rate limit is used up",
        ),
    }];
    let section = gap_section(&gaps);
    let row = section.rows.row_data(0).unwrap();
    assert_eq!(row.mark, "Not available");
    assert_eq!(
        row.text,
        "API: Cloudflare's rate limit is used up. Read again in 30 s."
    );
}

#[test]
fn the_status_counts_entries_and_points_at_what_was_not_read() {
    let mut view = DeploysView::default();
    assert_eq!(status_text(&view), "No deployment or run was found.");
    view.entries.push(entry("vercel", "ready"));
    assert_eq!(status_text(&view), "1 entry read, newest first.");
    view.gaps.push(DeployGap {
        component_id: "c2".into(),
        component: "API".into(),
        unavailable: gap(Reason::NotConnected, "No connection is linked."),
    });
    assert_eq!(
        status_text(&view),
        "1 entry read, newest first. 1 component could not be read and says why below."
    );
}

#[test]
fn health_lists_every_service_and_a_gap_is_its_sentence() {
    let health = Ok(HealthView {
        overall: "unhealthy".into(),
        services: vec![
            ServiceHealthView {
                service: "auth".into(),
                health: "healthy".into(),
                error: None,
            },
            ServiceHealthView {
                service: "db".into(),
                health: "unhealthy".into(),
                error: Some("connection refused".into()),
            },
        ],
    });
    let section = health_section(&health);
    assert_eq!(section.note, "Overall: Unhealthy.");
    let bad = section.rows.row_data(1).unwrap();
    assert_eq!(
        (bad.tone.as_str(), bad.mark.as_str()),
        ("attention", "Unhealthy")
    );
    assert_eq!(bad.detail, "connection refused.");

    let missing = health_section(&Err(gap(Reason::PlanLimit, "The plan has no health data")));
    assert_eq!(missing.rows.row_count(), 0);
    assert_eq!(missing.note, "Not available: The plan has no health data.");
}

#[test]
fn domains_say_whether_they_are_verified_and_an_empty_list_says_so() {
    let domains = Ok(vec![DomainView {
        name: "shop.example".into(),
        verified: false,
        redirect: Some("www.shop.example".into()),
    }]);
    let row = domain_section(&domains).rows.row_data(0).unwrap();
    assert_eq!(row.mark, "Not verified");
    assert_eq!(row.detail, "Redirects to www.shop.example");
    assert_eq!(
        domain_section(&Ok(Vec::new())).note,
        "This project has no domain."
    );
}

#[test]
fn every_kind_of_github_alert_lists_its_alerts_or_says_why_it_cannot() {
    let view = SecurityAlertsView {
        dependabot: AlertList::Listed {
            items: vec![SecurityAlert {
                number: 7,
                severity: Some("high".into()),
                title: "lodash prototype pollution".into(),
                url: "https://example.invalid/7".into(),
                created_at: Some("2026-12-01T10:00:00Z".into()),
            }],
            more: true,
        },
        code_scanning: AlertList::NeedsAddOn,
        secret_scanning: AlertList::NoPermission,
    };
    let sections = alert_sections(&Ok(view));
    assert_eq!(sections.len(), 3);
    let alert = sections[0].rows.row_data(0).unwrap();
    assert_eq!(alert.mark, "High");
    assert_eq!(alert.text, "#7  lodash prototype pollution");
    assert!(sections[0].note.contains("more open alerts"));
    assert!(sections[1].note.contains("paid GitHub add-on"));
    assert!(sections[2].note.starts_with("Not available:"));

    let none = AlertList::Listed {
        items: Vec::new(),
        more: false,
    };
    assert_eq!(
        alert_section("Dependabot alerts", &none).note,
        "No open alert."
    );
    let failed = alert_sections(&Err(gap(Reason::NotConnected, "GitHub is not signed in")));
    assert_eq!(failed[0].note, "Not available: GitHub is not signed in.");
}

#[test]
fn requests_and_errors_are_drawn_only_where_the_provider_counts_them() {
    let point = |time_ms: Option<i64>, requests: u64, errors: Option<u64>| TrafficPointView {
        time_ms,
        requests,
        errors,
    };
    let view = TrafficView {
        points: vec![
            point(Some(0), 10, Some(1)),
            point(Some(3_600_000), 20, Some(0)),
            point(None, 5, None),
        ],
        note: Some("Sampled".into()),
    };
    let series = traffic_series(&view);
    assert_eq!(series.len(), 2);
    assert_eq!(series[0].interval_ms, 3_600_000);
    assert_eq!(series[0].points, [(0, 10.0), (3_600_000, 20.0)]);
    assert_eq!(series[1].label, "Errors");
    assert_eq!(
        traffic_note(&Ok(view)),
        "35 requests in the last 24 hours. Sampled."
    );

    let plain_counts = TrafficView {
        points: vec![point(Some(0), 3, None)],
        note: None,
    };
    assert_eq!(traffic_series(&plain_counts).len(), 1);
    let empty = TrafficView {
        points: Vec::new(),
        note: None,
    };
    assert!(traffic_series(&empty).is_empty());
    assert_eq!(
        traffic_note(&Ok(empty)),
        "The provider counted no request in the last 24 hours."
    );
    assert_eq!(
        traffic_note(&Err(gap(
            Reason::Budget {
                retry_after_secs: 12
            },
            "Senvakara paused its calls to stay inside the limit"
        ))),
        "Requests. Not available: Senvakara paused its calls to stay inside the limit. Read \
         again in 12 s."
    );
}

#[test]
fn a_build_log_is_plain_capped_text_and_keeps_its_newest_lines() {
    let line = |message: String, level: &str| LogEntry {
        time_ms: None,
        level: level.into(),
        message,
        source: None,
        path: None,
        status: None,
    };
    let hostile = line(format!("\u{1b}]0;title\u{7}{}", "x".repeat(1_000)), "error");
    let rows = log_lines(&[hostile, line("done".into(), "")], &utc);
    assert_eq!(rows[0].text.chars().count(), LOG_LINE_CAP);
    assert!(rows[0].text.ends_with("..."));
    assert!(!rows[0].text.contains('\u{1b}'));
    assert_eq!(
        (rows[0].level.as_str(), rows[0].tone.as_str()),
        ("ERROR", "error")
    );
    assert_eq!((rows[1].level.as_str(), rows[1].time.as_str()), ("-", ""));

    let many: Vec<LogEntry> = (0..LOG_LINES + 5)
        .map(|n| line(format!("line {n}"), "info"))
        .collect();
    let kept = log_lines(&many, &utc);
    assert_eq!(kept.len(), LOG_LINES);
    assert_eq!(kept[0].text, "line 5");
    assert_eq!(
        log_status(many.len()),
        "The last 2000 of 2005 lines. A long line ends in \"...\"."
    );
    assert_eq!(log_status(0), "The provider has no line for this build.");
    assert_eq!(log_status(1), "1 line. A long line ends in \"...\".");
}
