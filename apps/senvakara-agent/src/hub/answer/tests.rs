//! The `hub.*` methods through `answer`, as the socket server calls it.

use std::io;
use std::sync::atomic::AtomicBool;

use senvakara_monitor_core::protocol::{
    from_payload, ChecksList, ChecksPut, ErrorCode, ErrorReply, Frame, HubRequest, Kind, WriteAuth,
};
use serde::de::DeserializeOwned;
use serde_json::json;

use super::answer;
use crate::hub::testing::{auth, hub};
use crate::hub::Hub;

/// Every frame the request produced: CHUNKs, then the last frame. Each
/// CHUNK is encoded as the connection sends it, so one too large for a
/// frame fails the request as it would on the wire.
pub(crate) fn ask(hub: &Hub, request: HubRequest) -> Vec<Frame> {
    let mut frames = Vec::new();
    let cancel = AtomicBool::new(false);
    let mut send = |frame: &Frame| {
        frame
            .encode()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        frames.push(frame.clone());
        Ok(())
    };
    let last = answer(Some(hub), 9, request, &cancel, &mut send).unwrap();
    frames.push(last);
    frames
}

/// The RESPONSE payload of a one-frame answer.
pub(crate) fn reply<T: DeserializeOwned>(hub: &Hub, request: HubRequest) -> T {
    let frames = ask(hub, request);
    assert_eq!(frames.len(), 1, "{frames:?}");
    assert_eq!(frames[0].kind, Kind::Response, "{:?}", error_of(&frames[0]));
    from_payload(&frames[0].payload).unwrap()
}

pub(crate) fn error_of(frame: &Frame) -> Option<ErrorReply> {
    (frame.kind == Kind::Error).then(|| ErrorReply::decode(&frame.payload).unwrap())
}

pub(crate) fn refused(hub: &Hub, request: HubRequest) -> ErrorCode {
    let frames = ask(hub, request);
    error_of(&frames[frames.len() - 1])
        .expect("an ERROR frame")
        .code
}

fn put(version: u64, checks: serde_json::Value) -> HubRequest {
    HubRequest::ChecksPut(ChecksPut {
        auth: auth(),
        version,
        checks: serde_json::from_value(checks).unwrap(),
    })
}

#[test]
fn checks_put_stores_the_set_and_checks_get_returns_it_without_tokens() {
    let test = hub();
    let checks = json!([
        {"id": "site", "target": {"type": "http", "url": "https://example.org/"}},
        {"id": "backup", "target": {"type": "heartbeat", "period_secs": 3600,
            "grace_secs": 600, "token": "t".repeat(40)}}
    ]);
    let stored: ChecksList = reply(&test.hub, put(1, checks));
    assert_eq!(stored.version, 1);
    let listed: ChecksList = reply(&test.hub, HubRequest::ChecksGet);
    assert_eq!(listed, stored);
    assert_eq!(listed.checks.len(), 2);
    let text = serde_json::to_string(&listed).unwrap();
    assert!(
        !text.contains("tttt"),
        "the token is never answered: {text}"
    );
}

#[test]
fn a_write_without_the_secret_is_refused_before_anything_is_stored() {
    let test = hub();
    let request = HubRequest::ChecksPut(ChecksPut {
        auth: WriteAuth {
            secret: "ff".repeat(32),
        },
        version: 1,
        checks: Vec::new(),
    });
    assert_eq!(refused(&test.hub, request), ErrorCode::Unauthorized);
    let listed: ChecksList = reply(&test.hub, HubRequest::ChecksGet);
    assert_eq!(listed.version, 0);
}

#[test]
fn an_older_version_or_a_bad_check_is_refused_with_bad_params() {
    let test = hub();
    let one = json!([{"id": "a", "target": {"type": "tcp", "host": "example.org", "port": 22}}]);
    let _: ChecksList = reply(&test.hub, put(5, one.clone()));
    assert_eq!(refused(&test.hub, put(4, one)), ErrorCode::BadParams);
    let bad = json!([{"id": "a b", "target": {"type": "tcp", "host": "example.org", "port": 22}}]);
    assert_eq!(refused(&test.hub, put(6, bad)), ErrorCode::BadParams);
    let token_less = json!([{"id": "hb", "target": {"type": "heartbeat",
        "period_secs": 3600, "grace_secs": 0}}]);
    assert_eq!(refused(&test.hub, put(7, token_less)), ErrorCode::BadParams);
}

#[test]
fn without_a_hub_every_hub_method_is_unknown() {
    let cancel = AtomicBool::new(false);
    let mut send = |_: &Frame| Ok(());
    let last = answer(None, 1, HubRequest::Status, &cancel, &mut send).unwrap();
    assert_eq!(error_of(&last).unwrap().code, ErrorCode::UnknownMethod);
}
