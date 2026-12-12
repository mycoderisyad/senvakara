//! The Security tab against the fake SSH host, with the combined read of
//! an Ubuntu 24.04 host (scrubbed) as the first answer.

use std::time::Duration;

use senvakara_monitor_core::security::{EventKind, SecurityPart, Unavailable};
use senvakara_storage::SshAuth;

use super::*;
use crate::monitoring::logs::tests::{add_component, add_host, on_fake, temp_dir};
use crate::wfrun::tests::app_in;

const FIXTURE: &str =
    include_str!("../../../../monitor-core/tests/fixtures/security/combined-ubuntu-24.04.txt");
const NONCE: &str = "Ab12Cd34Ef56Gh78Ij90";
const CLOCK: &str = "@@SV-CLOCK +0000 1796991000\n";
const KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f test@example";

/// The fixture with LF line ends, whatever the checkout made of them.
fn combined() -> String {
    FIXTURE.replace("\r\n", "\n")
}

/// The fixture with one more public listener and one authorized key.
fn changed() -> String {
    let marker = format!("@@SV-SEC-{NONCE}");
    combined()
        .replace(
            &format!("{marker} BEGIN ports -\n"),
            &format!(
                "{marker} BEGIN ports -\ntcp LISTEN 0      511          0.0.0.0:8443 0.0.0.0:*\n"
            ),
        )
        .replace(
            &format!("{marker} BEGIN keys -\n\n{marker} END keys notfound\n"),
            &format!("{marker} BEGIN keys -\n{KEY}\n\n{marker} END keys exit:0\n"),
        )
}

fn answer(fake: &crate::wfrun::tests::fake_host::FakeHost, text: &str) {
    fake.knobs.lock().unwrap().print.clear();
    fake.print_on("sv-security", &format!("{CLOCK}{text}"));
}

#[tokio::test]
async fn a_failed_login_a_new_listener_and_a_new_key_appear_across_two_reads() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    *app.monitor.service.security.nonce.lock().unwrap() = Some(NONCE.into());
    let scope = SecurityScope::Host {
        host_id: host_id.clone(),
    };
    assert!(changed().contains(KEY) && changed().contains(":8443"));

    answer(&fake, &combined());
    let first = app.monitoring_security(scope.clone()).await.unwrap();
    let host = &first.hosts[0];
    assert!(host.first_read && host.changes.is_empty());
    let summary = host.summary.as_ref().unwrap();
    let failed = summary
        .counts
        .iter()
        .find(|c| c.kind == EventKind::LoginFailed);
    assert!(failed.is_some_and(|c| c.count > 0), "{:?}", summary.counts);
    assert!(
        !host.auth_log_counted,
        "the journal was read: auth.log is not counted again"
    );
    assert_eq!((host.listeners.len(), host.public_listeners), (9, 4));
    assert_eq!(host.updates.as_ref().unwrap().total, Some(97));
    assert_eq!(host.read_at, Some(1_796_991_000));
    let commands = fake.commands_with("sv-security");
    assert_eq!(commands.len(), 1);
    assert!(commands[0].contains(&format!("@@SV-SEC-{NONCE}")));
    assert!(!commands[0].contains("sudo "));

    answer(&fake, &changed());
    let second = app.monitoring_security(scope).await.unwrap();
    let host = &second.hosts[0];
    assert!(!host.first_read);
    let kinds: Vec<EventKind> = host.changes.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [EventKind::ListenerOpened, EventKind::KeyAdded],
        "{kinds:?}"
    );
    assert_eq!(host.changes[0].port, Some(8443));
    assert_eq!(host.keys, 1);
    assert!(second.note.contains("while the desktop was closed"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_unavailable_part_is_reported_with_a_sentence() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    *app.monitor.service.security.nonce.lock().unwrap() = Some(NONCE.into());
    // The journal refused, as for a user outside systemd-journal and adm.
    let marker = format!("@@SV-SEC-{NONCE}");
    let all = combined();
    let start = all.find(&format!("{marker} BEGIN journal -")).unwrap();
    let end = all.find(&format!("{marker} END journal exit:0\n")).unwrap();
    let end = end + format!("{marker} END journal exit:0\n").len();
    let denied = format!("{marker} BEGIN journal -\n\n{marker} END journal denied:0:640\n");
    let text = format!("{}{denied}{}", &all[..start], &all[end..]);
    answer(&fake, &text);
    let view = app
        .monitoring_security(SecurityScope::Host { host_id })
        .await
        .unwrap();
    let host = &view.hosts[0];
    let part = |p| host.parts.iter().find(|v| v.part == p).unwrap();
    let keys = part(SecurityPart::Keys);
    assert_eq!(keys.unavailable, Some(Unavailable::NotFound));
    assert_eq!(
        keys.reason.as_deref(),
        Some("The SSH user's authorized keys: not found on the host")
    );
    let journal = part(SecurityPart::Journal);
    assert!(!journal.available);
    assert_eq!(
        journal.reason.as_deref(),
        Some("The SSH and sudo journal: needs group systemd-journal (or adm)")
    );
    // Without the journal, auth.log is what is counted.
    assert!(host.auth_log_counted);
    let summary = host.summary.as_ref().unwrap();
    assert!(summary
        .counts
        .iter()
        .any(|c| c.kind == EventKind::LoginAccepted));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_host_that_needs_a_password_is_skipped_and_never_prompted() {
    let dir = temp_dir();
    let app = app_in(&dir);
    app.monitoring_set_visible(true).unwrap();
    let host_id = add_host(&app, SshAuth::Password);
    let (app_id, _) = add_component(&app, &host_id, "service.systemd", "ssh.service");
    let view = app
        .monitoring_security(SecurityScope::App { app_id })
        .await
        .unwrap();
    let host = &view.hosts[0];
    assert!(matches!(
        host.not_readable,
        Some(crate::monitoring::logs::NotReadable::NeedsUser { .. })
    ));
    assert!(host.parts.is_empty());
    assert!(app.state.live(&host_id).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

const S_CLIENT: &str =
    include_str!("../../../../monitor-core/tests/fixtures/security/s_client-shop.txt");

fn endpoint(app: &App, app_id: &str, locator: &str, host_id: Option<&str>) {
    let mut db = app.state.db.lock().unwrap();
    db.add_components(&[senvakara_storage::ComponentSave {
        app_id: app_id.to_string(),
        name: "site".into(),
        kind: "web_endpoint".into(),
        host_id: host_id.map(str::to_string),
        locator: locator.into(),
        sources: vec!["agentless".into()],
    }])
    .unwrap();
}

#[tokio::test]
async fn a_web_endpoint_certificate_is_read_by_a_handshake_on_the_apps_host() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    *app.monitor.service.security.nonce.lock().unwrap() = Some(NONCE.into());
    let (app_id, _) = add_component(&app, &host_id, "service.systemd", "ssh.service");
    app.monitoring_set_visible(false).unwrap();
    let scope = SecurityScope::App {
        app_id: app_id.clone(),
    };
    let error = app.monitoring_security(scope.clone()).await.unwrap_err();
    assert_eq!(error.message, crate::monitoring::logs::NOT_ON_SCREEN);
    app.monitoring_set_visible(true).unwrap();
    endpoint(&app, &app_id, "https://shop.example.test/health", None);
    endpoint(&app, &app_id, "http://plain.example.test", None);
    answer(&fake, &combined());
    fake.print_on("sv-cert", &S_CLIENT.replace("\r\n", "\n"));

    let view = app.monitoring_security(scope).await.unwrap();
    assert_eq!(view.certs.len(), 2);
    let shop = view
        .certs
        .iter()
        .find(|c| c.endpoint.starts_with("https://"))
        .unwrap();
    assert!(shop.expiry.is_some(), "{}", shop.reason);
    assert_eq!(shop.not_after.as_deref(), Some("2030-06-15"));
    assert_eq!(shop.host_id.as_deref(), Some(host_id.as_str()));
    assert!(shop.reason.is_empty());
    let commands = fake.commands_with("sv-cert");
    assert_eq!(commands.len(), 1, "the http endpoint makes no handshake");
    assert!(commands[0].contains("-servername shop.example.test"));
    let plain = view
        .certs
        .iter()
        .find(|c| c.endpoint.starts_with("http://"))
        .unwrap();
    assert!(plain.expiry.is_none());
    assert!(
        plain.reason.contains("not an https:// address"),
        "{}",
        plain.reason
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_host_without_openssl_or_an_app_without_a_host_says_why() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    *app.monitor.service.security.nonce.lock().unwrap() = Some(NONCE.into());
    let (app_id, _) = add_component(&app, &host_id, "service.systemd", "ssh.service");
    endpoint(&app, &app_id, "https://shop.example.test", Some(&host_id));
    answer(&fake, &combined());
    fake.print_on("sv-cert", "@@SV-CERT notinstalled\n");
    let view = app
        .monitoring_security(SecurityScope::App { app_id })
        .await
        .unwrap();
    assert!(view.certs[0].reason.starts_with("openssl is not installed"));

    let lone = app.monitoring_add_app("Lone".into()).unwrap().id;
    endpoint(&app, &lone, "https://shop.example.test", None);
    let view = app
        .monitoring_security(SecurityScope::App { app_id: lone })
        .await
        .unwrap();
    assert!(view.hosts.is_empty());
    assert_eq!(view.certs[0].reason, CERT_NO_HOST);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_read_that_hangs_is_stopped_at_its_deadline() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    *app.monitor.service.security.deadline.lock().unwrap() = Some(Duration::from_secs(1));
    fake.knobs.lock().unwrap().hang.push("sv-security".into());
    let scope = SecurityScope::Host { host_id };
    let read = tokio::time::timeout(Duration::from_secs(30), app.monitoring_security(scope));
    let view = read
        .await
        .expect("still reading past its deadline")
        .unwrap();
    assert_eq!(view.hosts.len(), 1);
}
