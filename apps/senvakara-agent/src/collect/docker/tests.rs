use std::time::Instant;

use super::*;
use crate::clock::ManualClock;
use crate::gate::client::tests::{chunked, fake_gate, NoGate, Script, LAST_CHUNK};

const WEB: &str = "4f1c2b3a9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a";
const DB: &str = "0a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9";
const NOW: i64 = 1_765_447_200;

fn list() -> Vec<u8> {
    let body = format!(
        r#"[{{"Id":"{WEB}","Names":["/web"],"Image":"nginx:1.27","State":"running",
            "Status":"Up 2 hours","Created":1765400000}},
           {{"Id":"{DB}","Names":["/db"],"Image":"postgres:17","State":"exited",
            "Status":"Exited (1) 3 minutes ago","Created":1765300000}},
           {{"Id":"not-an-id","Names":["/odd"],"State":"running"}}]"#
    );
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn event(id: &str, action: &str, nanos: i64) -> String {
    format!(
        r#"{{"Type":"container","Action":"{action}","Actor":{{"ID":"{id}","Attributes":{{"name":"x"}}}},"time":{},"timeNano":{nanos}}}"#,
        nanos / 1_000_000_000
    ) + "\n"
}

fn at(secs: i64) -> i64 {
    secs * 1_000_000_000
}

#[test]
fn the_list_names_containers_and_events_add_restarts_health_and_ooms() {
    let mut events = String::new();
    events += &event(WEB, "die", at(NOW + 1));
    events += &event(WEB, "start", at(NOW + 2));
    events += &event(WEB, "health_status: unhealthy", at(NOW + 3));
    events += &event(DB, "oom", at(NOW + 4));
    // Replayed by a re-attach: not counted again.
    events += &event(WEB, "start", at(NOW + 2));
    let mut stream = chunked("application/json", events.as_bytes());
    stream.extend_from_slice(LAST_CHUNK);
    let (gate, targets) = fake_gate(vec![Script::once(list()), Script::once(stream)]);
    let watch = ContainerWatch::new(Arc::new(ManualClock::new(NOW)));
    assert_eq!(watch.answer().gate, GateState::Starting);
    assert!(watch.refresh(gate.as_ref()));
    watch.follow_events(gate.as_ref(), Instant::now() + REFRESH);
    let answer = watch.answer();
    assert_eq!(answer.gate, GateState::Ok);
    let names: Vec<&str> = answer.containers.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["db", "web"]);
    let web = &answer.containers[1];
    assert_eq!(web.image, "nginx:1.27");
    assert_eq!(web.restarts_15m, 1);
    assert_eq!(web.health.as_deref(), Some("unhealthy"));
    assert_eq!(answer.containers[0].oom_events, 1);
    assert_eq!(targets.recv().unwrap(), LIST_TARGET);
    let events_target = targets.recv().unwrap();
    assert!(
        events_target.starts_with("/events?filters="),
        "{events_target}"
    );
    assert!(events_target.ends_with(&format!("&since={NOW}.000000000")));
}

#[test]
fn a_restart_leaves_the_window_after_fifteen_minutes() {
    let mut events = event(WEB, "die", at(NOW + 1));
    events += &event(WEB, "start", at(NOW + 2));
    let mut stream = chunked("application/json", events.as_bytes());
    stream.extend_from_slice(LAST_CHUNK);
    let (gate, _targets) = fake_gate(vec![Script::once(list()), Script::once(stream)]);
    let clock = Arc::new(ManualClock::new(NOW));
    let watch = ContainerWatch::new(clock.clone());
    watch.refresh(gate.as_ref());
    watch.follow_events(gate.as_ref(), Instant::now() + REFRESH);
    clock.advance(RESTART_WINDOW_SECS + 2);
    let web = watch.answer().containers.into_iter().find(|c| c.id == WEB);
    assert_eq!(web.map(|c| c.restarts_15m), Some(0));
}

#[test]
fn without_a_gate_the_list_is_empty_and_says_why() {
    let watch = ContainerWatch::new(Arc::new(ManualClock::new(NOW)));
    assert!(!watch.refresh(&NoGate));
    let answer = watch.answer();
    assert_eq!(answer.gate, GateState::Absent);
    assert!(answer.containers.is_empty());
    assert!(answer.detail.contains("not installed"), "{}", answer.detail);
}

#[test]
fn an_event_line_over_its_cap_ends_the_stream() {
    let mut long = vec![b'x'; MAX_EVENT_LINE + 10];
    long.push(b'\n');
    let mut reader = std::io::Cursor::new(long);
    assert!(read_line(&mut reader).is_err());
    let mut reader = std::io::Cursor::new(b"{}\nlast".to_vec());
    assert_eq!(read_line(&mut reader).unwrap(), Some(b"{}".to_vec()));
    assert_eq!(read_line(&mut reader).unwrap(), Some(b"last".to_vec()));
    assert_eq!(read_line(&mut reader).unwrap(), None);
}
