//! Fixtures are the first item of each list example on GitHub's REST pages
//! (API version 2022-11-28, read 2026-12-11), trimmed; they come from the
//! documentation, not from a live repository.

use super::*;

fn ok(body: &str) -> Response {
    Response {
        status: 200,
        headers: Vec::new(),
        body: body.as_bytes().to_vec(),
    }
}

/// https://docs.github.com/en/rest/dependabot/alerts#list-dependabot-alerts-for-a-repository
const DEPENDABOT: &str = r#"[{"number":2,"state":"dismissed","dependency":{"package":{"ecosystem":"pip","name":"django"},"manifest_path":"path/to/requirements.txt","scope":"runtime","relationship":"direct"},"security_advisory":{"ghsa_id":"GHSA-rf4j-j272-fj86","cve_id":"CVE-2018-6188","summary":"Django allows remote attackers to obtain potentially sensitive information by leveraging data exposure from the confirm_login_allowed() method, as demonstrated by discovering whether a user account is inactive","severity":"high","vulnerabilities":[]},"security_vulnerability":{"package":{"ecosystem":"pip","name":"django"},"severity":"high","vulnerable_version_range":">= 2.0.0, < 2.0.2","first_patched_version":{"identifier":"2.0.2"}},"url":"https://api.github.com/repos/octocat/hello-world/dependabot/alerts/2","html_url":"https://github.com/octocat/hello-world/security/dependabot/2","created_at":"2022-06-15T07:43:03Z","updated_at":"2022-08-23T14:29:47Z","dismissed_at":"2022-08-23T14:29:47Z","dismissed_reason":"tolerable_risk","fixed_at":null}]"#;

/// https://docs.github.com/en/rest/code-scanning/code-scanning#list-code-scanning-alerts-for-a-repository
const CODE_SCANNING: &str = r#"[{"number":4,"created_at":"2020-02-13T12:29:18Z","url":"https://api.github.com/repos/octocat/hello-world/code-scanning/alerts/4","html_url":"https://github.com/octocat/hello-world/code-scanning/4","state":"open","fixed_at":null,"dismissed_by":null,"dismissed_at":null,"dismissed_reason":null,"rule":{"id":"js/zipslip","severity":"error","tags":["security","external/cwe/cwe-022"],"description":"Arbitrary file write during zip extraction","name":"js/zipslip"},"tool":{"name":"CodeQL","guid":null,"version":"2.4.0"},"most_recent_instance":{"ref":"refs/heads/main","state":"open","commit_sha":"39406e42cb832f683daa691dd652a8dc36ee8930","message":{"text":"This path depends on a user-provided value."},"location":{"path":"spec-main/api-session-spec.ts","start_line":917,"end_line":917,"start_column":7,"end_column":18},"classifications":["test"]},"instances_url":"https://api.github.com/repos/octocat/hello-world/code-scanning/alerts/4/instances"}]"#;

/// https://docs.github.com/en/rest/secret-scanning/secret-scanning#list-secret-scanning-alerts-for-a-repository
/// (the example's literal secret is replaced by a marker the test looks for)
const SECRET_SCANNING: &str = r#"[{"number":2,"created_at":"2020-11-06T18:48:51Z","url":"https://api.github.com/repos/owner/private-repo/secret-scanning/alerts/2","html_url":"https://github.com/owner/private-repo/security/secret-scanning/2","locations_url":"https://api.github.com/repos/owner/private-repo/secret-scanning/alerts/2/locations","state":"resolved","resolution":"false_positive","resolved_at":"2020-11-07T02:47:13Z","secret_type":"adafruit_io_key","secret_type_display_name":"Adafruit IO Key","secret":"aio_LEAKED_MARKER","push_protection_bypassed":true,"validity":"inactive","publicly_leaked":false,"multi_repo":false,"first_location_detected":{"path":"/example/secrets.txt","start_line":1}}]"#;

#[test]
fn the_documented_dependabot_example_parses() {
    let alerts = parse_dependabot(&ok(DEPENDABOT)).unwrap();
    let alert = &alerts[0];
    assert_eq!(alert.number, 2);
    assert_eq!(
        (alert.ecosystem.as_str(), alert.package.as_str()),
        ("pip", "django")
    );
    assert_eq!(alert.manifest.as_deref(), Some("path/to/requirements.txt"));
    assert_eq!(alert.ghsa_id.as_deref(), Some("GHSA-rf4j-j272-fj86"));
    assert_eq!(alert.cve_id.as_deref(), Some("CVE-2018-6188"));
    assert_eq!(alert.severity, "high");
    assert_eq!(alert.patched_version.as_deref(), Some("2.0.2"));
    assert_eq!(
        alert.url,
        "https://github.com/octocat/hello-world/security/dependabot/2"
    );
    assert!(alert.summary.chars().count() <= 200);
}

#[test]
fn the_documented_code_scanning_example_parses() {
    let alert = &parse_code_scanning(&ok(CODE_SCANNING)).unwrap()[0];
    assert_eq!(alert.rule_id, "js/zipslip");
    assert_eq!(
        alert.description,
        "Arbitrary file write during zip extraction"
    );
    assert_eq!(alert.severity.as_deref(), Some("error"));
    assert_eq!(alert.security_severity, None);
    assert_eq!(alert.tool.as_deref(), Some("CodeQL"));
    assert_eq!(alert.path.as_deref(), Some("spec-main/api-session-spec.ts"));
    assert_eq!(alert.line, Some(917));
    assert_eq!(alert.git_ref.as_deref(), Some("refs/heads/main"));
}

#[test]
fn a_secret_scanning_alert_never_keeps_the_secret() {
    let alerts = parse_secret_scanning(&ok(SECRET_SCANNING)).unwrap();
    let alert = &alerts[0];
    assert_eq!(alert.secret_type, "adafruit_io_key");
    assert_eq!(alert.secret_type_name.as_deref(), Some("Adafruit IO Key"));
    assert_eq!(alert.validity.as_deref(), Some("inactive"));
    assert!(alert.push_protection_bypassed);
    assert!(!format!("{alerts:?}").contains("LEAKED_MARKER"));
}

#[test]
fn missing_optional_fields_are_tolerated_and_odd_links_dropped() {
    let alert = &parse_dependabot(&ok(
        r#"[{"number":1,"html_url":"javascript:alert(1)","extra":{"a":1}}]"#,
    ))
    .unwrap()[0];
    assert_eq!(alert.url, "");
    assert_eq!(alert.package, "");
    assert_eq!(alert.ghsa_id, None);
    assert!(parse_code_scanning(&ok(r#"[{"number":1}]"#)).is_ok());
    assert!(parse_secret_scanning(&ok(r#"{"not":"a list"}"#)).is_err());
}

#[test]
fn the_next_cursor_is_taken_from_the_link_header_only_when_plain() {
    let with = |link: &str| Response {
        headers: vec![("link".into(), link.into())],
        ..ok("[]")
    };
    let good = r#"<https://api.github.com/x?per_page=50&after=Y3Vy%3D>; rel="next", <https://api.github.com/x?before=abc>; rel="prev""#;
    assert_eq!(next_cursor(&with(good)).as_deref(), Some("Y3Vy%3D"));
    for bad in [
        r#"<https://api.github.com/x?before=abc>; rel="prev""#,
        r#"<https://api.github.com/x?after=a#b>; rel="next""#,
        r#"<https://api.github.com/x?after=a b>; rel="next""#,
        r#"<https://api.github.com/x?after=>; rel="next""#,
        r#"<https://api.github.com/x>; rel="next""#,
    ] {
        assert_eq!(next_cursor(&with(bad)), None, "{bad}");
    }
    assert_eq!(next_cursor(&ok("[]")), None);
}
