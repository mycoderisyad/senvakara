//! The live tail: it follows until stopped, ends every remote reader,
//! follows a restarted container again and counts what it dropped.

use std::time::{Duration, Instant};

use super::*;

const CONTAINER: &str =
    include_str!("../../../../../monitor-core/tests/fixtures/logs/container-ubuntu-24.04.txt");

fn is_ended(event: &TailEvent) -> bool {
    matches!(event, TailEvent::Ended { .. })
}

fn tail_of(scope: LogScope) -> LogTail {
    LogTail {
        scope,
        query: None,
        named_files: Vec::new(),
    }
}

fn line_count(events: &[TailEvent]) -> usize {
    let lines = events.iter().map(|e| match e {
        TailEvent::Lines { lines } => lines.len(),
        _ => 0,
    });
    lines.sum()
}

#[tokio::test]
async fn a_tail_follows_until_stopped_and_its_reader_is_killed() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    let (app_id, _) = add_component(&app, &host_id, "service.systemd", "ssh.service");
    fake.print_on("sv-probe", PROBE_OK);
    fake.print_on("--follow", &format!("{HEAD}{JOURNAL}"));
    fake.knobs.lock().unwrap().hang.push("--follow".into());
    let (collect, sink) = Collect::new(is_ended);
    let id = app
        .monitoring_logs_tail(tail_of(LogScope::App { app_id }), sink)
        .unwrap();
    collect.until(|events| line_count(events) == 5).await;
    let stopped = Instant::now();
    app.monitoring_logs_stop(id).unwrap();
    let events = collect.wait().await;
    assert!(stopped.elapsed() < TAIL_STOP_BOUND);
    assert_eq!(events.last(), Some(&TailEvent::Ended { all_closed: true }));
    let follows = fake.commands_with("--follow");
    assert_eq!(follows.len(), 1);
    assert!(follows[0].contains("--follow --lines=0 --unit=ssh.service"));
    let kills = fake.commands_with("sv-kill");
    assert!(kills.iter().any(|k| k.ends_with("sv-kill 4242 journalctl")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn leaving_the_section_ends_a_tail() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    let (app_id, _) = add_component(&app, &host_id, "service.systemd", "ssh.service");
    fake.print_on("sv-probe", PROBE_OK);
    fake.print_on("--follow", &format!("{HEAD}{JOURNAL}"));
    fake.knobs.lock().unwrap().hang.push("--follow".into());
    let (collect, sink) = Collect::new(is_ended);
    let mut tail = tail_of(LogScope::App { app_id });
    tail.query = Some("pam_unix".into());
    app.monitoring_logs_tail(tail, sink).unwrap();
    collect.until(|events| line_count(events) == 1).await;
    app.monitoring_set_visible(false).unwrap();
    let events = collect.wait().await;
    assert_eq!(line_count(&events), 1);
    assert_eq!(events.last(), Some(&TailEvent::Ended { all_closed: true }));
    assert_eq!(fake.commands_with("sv-kill").len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_restarted_container_is_followed_again_by_name() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    let id = "ab".repeat(32);
    let (app_id, _) = add_component(&app, &host_id, "service.container", &id);
    let probe = "@@SV-P 1 ok\n@@SV-P 2 ok\n@@SV-P 3 docker shop-web-1\n";
    fake.print_on("sv-probe", probe);
    // Each attach prints the lines and ends, as when the container stops.
    fake.print_on("--follow", &format!("{HEAD}{CONTAINER}"));
    let (collect, sink) = Collect::new(is_ended);
    let run = app
        .monitoring_logs_tail(tail_of(LogScope::App { app_id }), sink)
        .unwrap();
    collect
        .until(|events| {
            events.iter().any(|e| {
                matches!(
                    e,
                    TailEvent::Source {
                        state: TailState::Reattaching { .. },
                        ..
                    }
                )
            })
        })
        .await;
    for _ in 0..200 {
        if fake.commands_with("--follow").len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    app.monitoring_logs_stop(run).unwrap();
    let events = collect.wait().await;
    let follows = fake.commands_with("--follow");
    assert!(follows.len() >= 2, "{follows:?}");
    assert!(follows
        .iter()
        .all(|c| c.contains("logs --timestamps --follow --since=")));
    assert!(follows.iter().all(|c| c.contains("-- shop-web-1")));
    assert!(line_count(&events) >= 10);
    assert!(matches!(events.last(), Some(TailEvent::Ended { .. })));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_desktop_gets_a_count_of_dropped_lines() {
    let dir = temp_dir();
    let (app, fake, host_id) = on_fake(&dir).await;
    let (app_id, _) = add_component(&app, &host_id, "service.systemd", "ssh.service");
    fake.print_on("sv-probe", PROBE_OK);
    fake.print_on("--follow", &format!("{HEAD}{}", JOURNAL.repeat(1_000)));
    fake.knobs.lock().unwrap().hang.push("--follow".into());
    let (collect, inner) = Collect::new(is_ended);
    let slow: crate::sink::Sink<TailEvent> = Arc::new(move |event: TailEvent| {
        if matches!(event, TailEvent::Lines { .. }) {
            std::thread::sleep(Duration::from_millis(300));
        }
        inner(event)
    });
    let id = app
        .monitoring_logs_tail(tail_of(LogScope::App { app_id }), slow)
        .unwrap();
    collect
        .until(|events| {
            events
                .iter()
                .any(|e| matches!(e, TailEvent::Dropped { .. }))
        })
        .await;
    app.monitoring_logs_stop(id).unwrap();
    let events = collect.wait().await;
    let dropped: u64 = events
        .iter()
        .map(|e| match e {
            TailEvent::Dropped { count } => *count,
            _ => 0,
        })
        .sum();
    assert!(dropped > 0);
    assert!(line_count(&events) as u64 + dropped <= 5_000);
    assert!(line_count(&events) <= 5_000 - dropped as usize);
    let _ = std::fs::remove_dir_all(&dir);
}
