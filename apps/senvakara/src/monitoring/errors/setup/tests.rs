use super::*;

fn utc(_: i64) -> i64 {
    0
}

fn quota() -> QuotaView {
    QuotaView {
        project_id: 4,
        project_quota_mb: Some(64),
        project_bytes: None,
        maps_bytes: 1_048_576,
        maps_total_bytes: 3 * 1_048_576,
        maps_cap_bytes: 64 * 1_048_576,
        has_upload_token: true,
    }
}

fn maps(releases: Vec<ReleaseMaps>) -> SourceMapsList {
    SourceMapsList {
        project_id: 4,
        releases,
        maps: Vec::new(),
        truncated: false,
        total_bytes: 0,
        cap_bytes: 0,
        has_token: false,
        event_bytes: None,
    }
}

fn release(name: &str) -> ReleaseMaps {
    ReleaseMaps {
        release: name.into(),
        bundles: 2,
        maps: 14,
        bytes: 1_258_291,
        last_upload_ms: 1_800_000_000_000,
    }
}

#[test]
fn what_the_hub_does_not_report_of_a_quota_is_said_and_never_a_zero() {
    let lines = quota_lines(&quota());
    assert_eq!(
        lines[0],
        "This project may keep 64 MiB of events and issues together. The oldest go first."
    );
    assert_eq!(
        lines[1],
        "How much its events take is not reported by the hub yet."
    );
    assert_eq!(
        lines[2],
        "Its source maps take 1 MiB. All source maps of the hub take 3 MiB of 64 MiB."
    );
    let unknown = QuotaView {
        project_quota_mb: None,
        project_bytes: Some(2_097_152),
        ..quota()
    };
    let lines = quota_lines(&unknown);
    assert!(lines[0].starts_with("The quota of a project is not known here"));
    assert_eq!(
        lines[1],
        "Its events take 2 MiB. Its issues count toward the quota too."
    );
}

#[test]
fn a_release_says_what_it_holds_and_uploads_without_one_are_named() {
    let row = release_row(1, &release("1.4.2"), &utc);
    assert_eq!(row.index, 1);
    assert_eq!(row.name.as_str(), "1.4.2");
    assert_eq!(
        row.detail.as_str(),
        "2 uploads, 14 maps, 1.2 MiB  ·  last Jan 15 08:00:00"
    );
    assert_eq!(
        release_row(0, &release(""), &utc).name.as_str(),
        "No release"
    );
}

#[test]
fn the_note_under_the_releases_says_whether_there_is_a_token() {
    assert!(maps_note(&maps(Vec::new())).starts_with("No source map is stored"));
    assert!(maps_note(&maps(Vec::new())).contains("no upload token yet"));
    let with_token = SourceMapsList {
        has_token: true,
        ..maps(vec![release("1.4.2")])
    };
    assert_eq!(maps_note(&with_token), "This project has an upload token.");
    let cut = SourceMapsList {
        truncated: true,
        ..maps(vec![release("1.4.2")])
    };
    assert!(maps_note(&cut).starts_with("The hub lists only part of the releases."));
}
