//! Container sources over a fake Docker gate that checks every request
//! against the real allow-list.

use std::sync::Arc;

use senvakara_monitor_core::protocol::{LogSource, SourceState, SourceTarget};

use super::super::tests::{status, wait_until, FakeSpawn, Host, T0};
use crate::gate::client::tests::{chunked, fake_gate, frame, NoGate, Script};
use crate::gate::GateConnect;

const MULTIPLEXED: &str = "application/vnd.docker.multiplexed-stream";

fn container_source(id: &str, name: &str) -> LogSource {
    LogSource {
        id: id.into(),
        app: "shop".into(),
        component: "web".into(),
        target: SourceTarget::Container { name: name.into() },
    }
}

/// A held log stream of `lines`, each `(second after T0, text)`.
fn stream(lines: &[(u32, &str)]) -> Script {
    let mut frames = Vec::new();
    for (second, text) in lines {
        let line = format!("2026-12-11T10:00:{second:02}Z {text}\n");
        frames.extend(frame(1, line.as_bytes()));
    }
    Script::held(chunked(MULTIPLEXED, &frames))
}

#[test]
fn a_container_is_read_through_the_gate_and_resumes_without_counting_twice() {
    let host = Host::new(FakeSpawn::default());
    let (gate, targets) = fake_gate(vec![stream(&[(1, "ERROR one"), (2, "ERROR two")])]);
    let followers = host.start_with_gate(false, Some(gate as Arc<dyn GateConnect>));
    followers
        .put(&host.store, 1, vec![container_source("web", "app-web-1")])
        .unwrap();
    wait_until("two lines", || status(&followers, "web").lines == 2);
    assert_eq!(status(&followers, "web").state, SourceState::Following);
    followers.stop(&host.store).unwrap();
    assert_eq!(
        targets.recv().unwrap(),
        "/containers/app-web-1/logs?stdout=1&stderr=1&timestamps=1&follow=1&tail=0"
    );

    // Docker's `since` is inclusive: the line of second 2 comes again.
    let (gate, targets) = fake_gate(vec![stream(&[(2, "ERROR two"), (3, "ERROR three")])]);
    let followers = host.start_with_gate(false, Some(gate as Arc<dyn GateConnect>));
    wait_until("the new line", || status(&followers, "web").lines == 1);
    followers.stop(&host.store).unwrap();
    assert_eq!(
        targets.recv().unwrap(),
        format!(
            "/containers/app-web-1/logs?stdout=1&stderr=1&timestamps=1&follow=1\
             &since={}.000000000",
            T0 + 2
        )
    );
    assert_eq!(host.total("source:web/log.errors"), 3);
    assert!(host.spawn.calls.lock().unwrap().is_empty());
}

#[test]
fn a_removed_container_is_missing() {
    let host = Host::new(FakeSpawn::default());
    let body = r#"{"message":"No such container: app-web-1"}"#;
    let answer = format!(
        "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let (gate, _targets) = fake_gate(vec![Script::once(answer)]);
    let followers = host.start_with_gate(false, Some(gate as Arc<dyn GateConnect>));
    followers
        .put(&host.store, 1, vec![container_source("web", "app-web-1")])
        .unwrap();
    wait_until("missing", || {
        status(&followers, "web").state == SourceState::Missing
    });
    assert!(status(&followers, "web")
        .detail
        .contains("No such container"));
    followers.stop(&host.store).unwrap();
}

#[test]
fn without_a_gate_a_container_is_read_from_its_journal() {
    let host = Host::new(FakeSpawn::default());
    let followers = host.start_with_gate(false, Some(Arc::new(NoGate) as Arc<dyn GateConnect>));
    followers
        .put(&host.store, 1, vec![container_source("web", "app-web-1")])
        .unwrap();
    wait_until("journalctl", || {
        !host.spawn.calls.lock().unwrap().is_empty()
    });
    let args = host.spawn.calls.lock().unwrap()[0].clone();
    assert!(args.contains(&"CONTAINER_NAME=app-web-1".to_string()));
    followers.stop(&host.store).unwrap();
}
