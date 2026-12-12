//! Access analytics against the fake SSH host, with the scrubbed nginx
//! log of an Ubuntu 24.04 host whose counts were made by hand there.

use super::*;
use crate::monitoring::logs::tests::{add_component, on_fake, temp_dir};

const NGINX: &str =
    include_str!("../../../../monitor-core/tests/fixtures/access/nginx-ubuntu-24.04.txt");
/// 11:00 to 12:00 UTC on 2026-12-11, the hour counted on the host.
const START: i64 = 1_796_986_800;
const END: i64 = 1_796_990_400;

fn head(size: usize, magic: &str) -> String {
    format!(
        "@@SV-CLOCK +0000 1796991000\n@@SV-STATE ok\n@@SV-SIZE {size} 0\n\
         @@SV-MAGIC {magic}\n@@SV-PID 4242\n"
    )
}

async fn site(
    dir: &std::path::Path,
) -> (Arc<App>, crate::wfrun::tests::fake_host::FakeHost, LogScope) {
    let (app, fake, host_id) = on_fake(dir).await;
    let (app_id, _) = add_component(&app, &host_id, "web_server_site", "nginx:shop.example.com");
    (app, fake, LogScope::App { app_id })
}

#[tokio::test]
async fn access_counts_equal_the_hand_count_and_the_hint_appears() {
    let dir = temp_dir();
    let (app, fake, scope) = site(&dir).await;
    fake.print_on(
        "access.log 16777216",
        &format!("{}{NGINX}", head(NGINX.len(), "3132")),
    );
    let view = app
        .monitoring_access(scope, START, END, Vec::new())
        .await
        .unwrap();
    let report = view.report.unwrap();
    assert_eq!(report.requests, 27);
    assert_eq!(report.status_codes, vec![(404, 18), (200, 5), (400, 4)]);
    assert_eq!(report.status_classes.server_error, 0);
    assert_eq!(report.bucket_secs, 60);
    assert!(report.response_time.is_none());
    assert!(view.hint.unwrap().contains("log_format senvakara"));
    assert_eq!(view.logs[0].rotation, Rotation::NotNeeded);
    assert_eq!(view.logs[0].path, "/var/log/nginx/access.log");
    assert_eq!(fake.commands_with("sv-logs window").len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The fixture cut where the hour has begun: the part before goes to the
/// previous rotation.
fn split() -> (&'static str, &'static str) {
    let at = NGINX.find("11/Dec/2026:11:").unwrap();
    let cut = NGINX[at..].find('\n').unwrap() + at + 1;
    let cut = NGINX[cut..].find('\n').unwrap() + cut + 1;
    (&NGINX[..cut], &NGINX[cut..])
}

#[tokio::test]
async fn the_previous_rotation_is_read_when_the_range_starts_before_the_log() {
    let dir = temp_dir();
    let (app, fake, scope) = site(&dir).await;
    let (old, new) = split();
    fake.print_on(
        "access.log 16777216",
        &format!("{}{new}", head(new.len(), "3132")),
    );
    fake.print_on(
        "access.log.1 16777216",
        &format!("{}{old}", head(old.len(), "3132")),
    );
    let view = app
        .monitoring_access(scope.clone(), START, END, Vec::new())
        .await
        .unwrap();
    assert_eq!(view.report.unwrap().requests, 27);
    assert_eq!(view.logs[0].rotation, Rotation::Read);
    assert!(view.notes.iter().any(|n| n.contains("gzip")));

    // A gzip `.1` is not read: only the newer part is counted.
    let dir2 = temp_dir();
    let (app, fake, scope) = site(&dir2).await;
    fake.print_on(
        "access.log 16777216",
        &format!("{}{new}", head(new.len(), "3132")),
    );
    fake.print_on("access.log.1 16777216", &head(9_000, "1f8b"));
    let view = app
        .monitoring_access(scope, START, END, Vec::new())
        .await
        .unwrap();
    assert!(view.report.unwrap().requests < 27);
    assert_eq!(view.logs[0].rotation, Rotation::Gzip);
    assert!(view.notes.iter().any(|n| n.contains("not read agentless")));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[tokio::test]
async fn a_log_the_user_cannot_read_says_which_group_would_grant_it() {
    let dir = temp_dir();
    let (app, fake, scope) = site(&dir).await;
    fake.print_on(
        "access.log 16777216",
        "@@SV-CLOCK +0000 1796991000\n@@SV-STATE denied:www-data:adm:640\n",
    );
    let view = app
        .monitoring_access(scope, START, END, Vec::new())
        .await
        .unwrap();
    assert!(view.report.is_none());
    assert_eq!(
        view.logs[0].reason.as_deref(),
        Some("Not readable: needs group adm")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn signals_are_kept_for_one_interval() {
    let dir = temp_dir();
    let (app, fake, scope) = site(&dir).await;
    let LogScope::App { app_id } = scope else {
        unreachable!()
    };
    fake.print_on(
        "access.log 1048576",
        &format!("{}{NGINX}", head(NGINX.len(), "3132")),
    );
    let first = app.monitoring_access_signals(app_id.clone()).await.unwrap();
    let again = app.monitoring_access_signals(app_id).await.unwrap();
    assert_eq!(first, again);
    assert_eq!(fake.commands_with("sv-logs window").len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}
