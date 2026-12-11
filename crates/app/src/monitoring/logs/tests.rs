//! Log sources, search and tail against the fake SSH host, with scripted
//! outputs from the real captures in `monitor-core/tests/fixtures/logs`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use senvakara_monitor_core::logline::{Level, Position, Timestamp};
use senvakara_storage::{ComponentSave, HostUpsert, Protocol, SshAuth};
use tokio::sync::Notify;

use super::*;
use crate::wfrun::tests::app_in;
use crate::wfrun::tests::fake_host::{self, Ends, FakeHost, Replies};

pub(crate) const JOURNAL: &str =
    include_str!("../../../../monitor-core/tests/fixtures/logs/journal-ubuntu-24.04.jsonl");

/// The control lines of a reader that started as process 4242.
pub(crate) const HEAD: &str = "@@SV-CLOCK +0000 1796991000\n@@SV-STATE ok\n@@SV-PID 4242\n";
/// The probe's answer: the journal readable, no Docker.
const PROBE_OK: &str = "@@SV-P 1 ok\n@@SV-P 2 notinstalled\n";

pub(crate) fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!("sv-logs-{}", uuid::Uuid::new_v4()))
}

pub(crate) fn replies() -> Replies {
    Replies {
        sudo_accepts: false,
        check: Ends::Exit(0),
        apply: Ends::Exit(0),
        preflight: "",
        facts: "",
        health: "",
    }
}

pub(crate) fn add_host(app: &App, auth: SshAuth) -> String {
    let mut db = app.state.db.lock().unwrap();
    let id = db
        .create_host(&HostUpsert {
            display_name: "web".into(),
            os_family: "linux".into(),
            protocol: Protocol::Ssh,
            address: "192.0.2.30".into(),
            port: 22,
            username: "deploy".into(),
            auth,
            group_name: None,
            tags: Vec::new(),
            startup_snippet: None,
        })
        .unwrap()
        .id;
    db.trust_host_key(&id, "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
        .unwrap();
    id
}

/// An app "Shop" with one component of `kind` at `locator` on `host_id`.
pub(crate) fn add_component(
    app: &App,
    host_id: &str,
    kind: &str,
    locator: &str,
) -> (String, String) {
    let shop = app.monitoring_add_app("Shop".into()).unwrap();
    let mut db = app.state.db.lock().unwrap();
    let added = db
        .add_components(&[ComponentSave {
            app_id: shop.id.clone(),
            name: "sshd".into(),
            kind: kind.into(),
            host_id: Some(host_id.to_string()),
            locator: locator.into(),
            sources: vec!["agentless".into()],
        }])
        .unwrap();
    (shop.id, added[0].id.clone())
}

/// A host on the fake, connected, with the section on screen.
pub(crate) async fn on_fake(dir: &std::path::Path) -> (Arc<App>, FakeHost, String) {
    let app = app_in(dir);
    let fake = fake_host::start(replies()).await;
    let host_id = add_host(&app, SshAuth::Agent);
    app.state.insert_live(&host_id, fake.conn.clone());
    app.monitoring_set_visible(true).unwrap();
    (app, fake, host_id)
}

/// Collects events until `last` says one is the last.
pub(crate) struct Collect<T> {
    pub events: Arc<Mutex<Vec<T>>>,
    done: Arc<Notify>,
}

impl<T: Clone + Send + 'static> Collect<T> {
    pub fn new(last: fn(&T) -> bool) -> (Collect<T>, crate::sink::Sink<T>) {
        let events: Arc<Mutex<Vec<T>>> = Arc::default();
        let done = Arc::new(Notify::new());
        let (e, d) = (events.clone(), done.clone());
        let sink: crate::sink::Sink<T> = Arc::new(move |event: T| {
            let is_last = last(&event);
            e.lock().unwrap().push(event);
            if is_last {
                d.notify_one();
            }
            true
        });
        (Collect { events, done }, sink)
    }

    pub async fn wait(&self) -> Vec<T> {
        tokio::time::timeout(Duration::from_secs(20), self.done.notified())
            .await
            .expect("the run ended in time");
        self.events.lock().unwrap().clone()
    }

    pub async fn until(&self, test: impl Fn(&[T]) -> bool) {
        for _ in 0..400 {
            if test(&self.events.lock().unwrap()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the awaited event did not come");
    }
}

fn search_of(scope: LogScope, query: &str) -> LogSearch {
    LogSearch {
        scope,
        query: query.into(),
        start: 1_796_990_000,
        end: 1_796_991_000,
        max_results: 100,
        line_cap: None,
        byte_cap: None,
        named_files: Vec::new(),
        resume: Vec::new(),
    }
}

fn is_done(event: &SearchEvent) -> bool {
    matches!(event, SearchEvent::Done { .. })
}

async fn run_search(app: &Arc<App>, search: LogSearch) -> Vec<SearchEvent> {
    let (collect, sink) = Collect::new(is_done);
    app.monitoring_logs_search(search, sink).unwrap();
    collect.wait().await
}

fn lines_of(events: &[SearchEvent]) -> Vec<senvakara_monitor_core::logline::LogLine> {
    let pages = events.iter().filter_map(|e| match e {
        SearchEvent::Page { lines } => Some(lines.clone()),
        _ => None,
    });
    pages.flatten().collect()
}

fn outcomes(events: &[SearchEvent]) -> Vec<SourceOutcome> {
    let found = events.iter().filter_map(|e| match e {
        SearchEvent::Source { outcome } => Some(outcome.clone()),
        _ => None,
    });
    found.collect()
}

#[tokio::test]
async fn a_known_line_is_found_by_text_by_level_and_by_source() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    let (_, component) = add_component(&app, &host_id, "service.systemd", "ssh.service");
    fake.print_on("sv-probe", PROBE_OK);
    fake.print_on("--unit=ssh.service", &format!("{HEAD}{JOURNAL}"));
    let scope = LogScope::Component {
        component_id: component,
    };

    let events = run_search(&app, search_of(scope.clone(), "pam_unix")).await;
    let lines = lines_of(&events);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].message.contains("session closed for user root"));
    assert_eq!(lines[0].labels.app, "Shop");
    assert_eq!(lines[0].labels.host, "web");
    assert!(matches!(
        events.last(),
        Some(SearchEvent::Done {
            truncated: false,
            ..
        })
    ));
    let outcome = &outcomes(&events)[0];
    assert_eq!((outcome.scanned, outcome.matched), (5, 1));
    assert!(outcome.reader_closed && outcome.cut.is_none());

    let events = run_search(&app, search_of(scope.clone(), "level=info")).await;
    let lines = lines_of(&events);
    assert!(!lines.is_empty() && lines.iter().all(|l| l.level == Level::Info));
    assert!(lines.windows(2).all(|w| w[0].time <= w[1].time));

    let query = "source=journald unit=ssh.service Disconnected";
    let lines = lines_of(&run_search(&app, search_of(scope.clone(), query)).await);
    assert_eq!(lines.len(), 2);
    for line in &lines {
        assert_eq!(line.labels.unit.as_deref(), Some("ssh.service"));
        // Plain text matches without case.
        assert!(line.message.to_lowercase().contains("disconnected"));
    }
    let histogram = run_search(&app, search_of(scope, "source=container")).await;
    assert!(lines_of(&histogram).is_empty());

    let reads = fake.commands_with("sv-logs");
    assert_eq!(reads.len(), 4);
    assert!(reads.iter().all(|c| c.contains("journalctl --no-pager")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_query_that_does_not_parse_comes_back_with_its_column() {
    let dir = temp_dir();
    let (app, _fake, _) = on_fake(&dir).await;
    let problem = app
        .monitoring_logs_check_query("level=error status=500".into())
        .unwrap()
        .unwrap();
    assert_eq!(problem.column, 13);
    let scope = LogScope::App { app_id: "x".into() };
    let error = app
        .monitoring_logs_search(search_of(scope, "status=500"), Arc::new(|_| true))
        .unwrap_err();
    assert!(error.message.contains("column 1"), "{error:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_huge_output_stops_at_the_cap_and_says_where_to_continue() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    let (app_id, _) = add_component(&app, &host_id, "service.systemd", "ssh.service");
    fake.print_on("sv-probe", PROBE_OK);
    let huge = JOURNAL.repeat(400);
    fake.print_on("--unit=ssh.service", &format!("{HEAD}{huge}"));
    let scope = LogScope::App { app_id };

    let mut search = search_of(scope.clone(), "");
    search.byte_cap = Some(64 * 1024);
    let events = run_search(&app, search).await;
    let outcome = &outcomes(&events)[0];
    assert_eq!(outcome.cut, Some(Cut::Bytes));
    assert!(matches!(
        &outcome.resume,
        Some(Resume::After {
            position: Position::Cursor(_)
        })
    ));
    assert!(outcome.scanned < 2_000);
    assert!(matches!(
        events.last(),
        Some(SearchEvent::Done {
            truncated: true,
            ..
        })
    ));

    let mut search = search_of(scope, "");
    search.line_cap = Some(3);
    search.max_results = 2;
    let events = run_search(&app, search).await;
    let outcome = &outcomes(&events)[0];
    assert_eq!(outcome.cut, Some(Cut::Older));
    let oldest = Timestamp::from_unix_micros(1_796_990_827_667_748).unwrap();
    assert_eq!(outcome.resume, Some(Resume::OlderThan { end: oldest }));
    assert_eq!(lines_of(&events).len(), 2);
    assert!(matches!(
        events.last(),
        Some(SearchEvent::Done { truncated: true, left_out, .. }) if *left_out > 0
    ));
    let asked = fake.commands_with("--lines=3");
    assert_eq!(asked.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cancel_kills_the_reader_and_sees_its_exec_close() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    let (app_id, _) = add_component(&app, &host_id, "service.systemd", "slow.service");
    fake.print_on("sv-probe", PROBE_OK);
    fake.print_on("--unit=slow.service", HEAD);
    fake.knobs
        .lock()
        .unwrap()
        .hang
        .push("--unit=slow.service".into());
    let hanging = fake.hanging.notified();
    let (collect, sink) = Collect::new(is_done);
    let id = app
        .monitoring_logs_search(search_of(LogScope::App { app_id }, ""), sink)
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), hanging)
        .await
        .unwrap();
    // The process id arrives just before the hang.
    tokio::time::sleep(Duration::from_millis(200)).await;
    app.monitoring_logs_stop(id).unwrap();
    let events = collect.wait().await;
    assert!(matches!(
        events.last(),
        Some(SearchEvent::Done {
            cancelled: true,
            ..
        })
    ));
    let outcome = &outcomes(&events)[0];
    assert!(outcome.cancelled && outcome.reader_closed, "{outcome:?}");
    let kills = fake.commands_with("sv-kill");
    assert_eq!(kills.len(), 1);
    assert!(
        kills[0].ends_with("sv-kill 4242 journalctl"),
        "{}",
        kills[0]
    );
    for _ in 0..100 {
        if app.monitor.service.logs.runs.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(app.monitor.service.logs.runs.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_hostile_unit_name_or_path_is_refused_before_any_exec() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    let (app_id, component) = add_component(&app, &host_id, "service.systemd", "x;reboot.service");
    // Argument 6 is the one path that passes the checks.
    fake.print_on("sv-probe", &format!("{PROBE_OK}@@SV-P 6 ok 100\n"));
    let mut search = search_of(LogScope::App { app_id }, "");
    search.named_files = ["relative.log", "/var/log/a\nb", "/var/log/$(reboot)"]
        .iter()
        .map(|path| NamedFile {
            component_id: component.clone(),
            path: path.to_string(),
        })
        .collect();
    let events = run_search(&app, search).await;
    let found = outcomes(&events);
    let refused = found
        .iter()
        .filter(|o| matches!(o.not_readable, Some(NotReadable::Refused { .. })));
    assert_eq!(refused.count(), 3, "{found:?}");
    // The last path is a valid absolute path: it travels quoted, as a
    // positional argument, never as script text.
    let reads = fake.commands_with("sv-logs");
    assert_eq!(reads.len(), 1);
    assert!(reads[0].ends_with("sv-logs window '/var/log/$(reboot)' 16777216"));
    let seen = fake.seen.lock().unwrap().commands.clone();
    assert!(seen
        .iter()
        .all(|c| !c.contains("x;reboot") && !c.contains("a\nb")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_host_that_needs_a_password_is_skipped_and_never_prompted() {
    let dir = temp_dir();
    let app = app_in(&dir);
    app.monitoring_set_visible(true).unwrap();
    let host_id = add_host(&app, SshAuth::Password);
    let (app_id, _) = add_component(&app, &host_id, "service.systemd", "ssh.service");
    let events = run_search(&app, search_of(LogScope::App { app_id }, "")).await;
    let outcome = &outcomes(&events)[0];
    assert!(matches!(
        outcome.not_readable,
        Some(NotReadable::NeedsUser { .. })
    ));
    assert!(outcome
        .reason
        .as_deref()
        .unwrap()
        .starts_with("Skipped, nothing was asked"));
    assert!(app.state.live(&host_id).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn nothing_is_read_while_the_section_is_off_screen() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    let (app_id, _) = add_component(&app, &host_id, "service.systemd", "ssh.service");
    app.monitoring_set_visible(false).unwrap();
    let error = app
        .monitoring_logs_search(search_of(LogScope::App { app_id }, ""), Arc::new(|_| true))
        .unwrap_err();
    assert_eq!(error.message, NOT_ON_SCREEN);
    assert!(fake.seen.lock().unwrap().commands.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

mod tail;
