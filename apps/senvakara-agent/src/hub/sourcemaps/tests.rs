//! Source maps on the hub (MON-IMPL-50): tokens, chunks and assembly,
//! symbolication at intake, the cap with oldest-release eviction, and
//! hostile bundles. Every bundle is built here; names and hosts are
//! made up.

use std::io::{Cursor, Write};

use senvakara_monitor_core::envelope::{normalize_event, Accepted, Answer, Event};
use senvakara_monitor_core::protocol::{
    ErrorCode, HubRequest, SourceMapsDelete, SourceMapsList, SourceMapsQuery, UploadToken,
    UploadTokenNew,
};
use senvakara_monitor_core::sourcemap::upload::{
    checksum, parse_assemble_request, AssembleResponse, AssembleState, Chunk,
};
use serde_json::{json, Value};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::lookup::file_urls;
use crate::hub::answer::tests::{refused, reply};
use crate::hub::checks::Net;
use crate::hub::testing::{auth, hub, hub_with, TestHub};
use crate::hub::HubConfig;

pub(crate) const ID: &str = "6b1c3f0e-2a7d-4c1e-9f8a-0d5e4b3a2c19";
pub(crate) const CHUNK_URL: &str = "https://shop.example/_next/static/chunks/a1.js";
const SOURCE: &str = "webpack://shop/src/cart.js";

/// A map of one segment: generated 1:1 is `boom` at 1:1 of the cart.
pub(crate) fn map_json(debug_id: Option<&str>) -> Vec<u8> {
    let mut map = json!({
        "version": 3,
        "sources": [SOURCE],
        "sourcesContent": ["function boom() {\n  throw new Error('quantity');\n}\n"],
        "names": ["boom"],
        "mappings": "AAAAA",
    });
    if let Some(id) = debug_id {
        map["debugId"] = json!(id);
    }
    serde_json::to_vec(&map).unwrap()
}

/// A zip of `files`, deflated.
pub(crate) fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, bytes) in files {
        writer.start_file(*name, options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// A bundle with one minified file and its map, the map with or without
/// a debug id.
pub(crate) fn bundle(debug_id: Option<&str>, release: Option<&str>) -> Vec<u8> {
    let mut headers = json!({"sourcemap": "a1.js.map"});
    if let Some(id) = debug_id {
        headers["debug-id"] = json!(id);
    }
    let manifest = json!({
        "org": "shop",
        "release": release,
        "files": {
            "files/_/_/a1.js": {"url": "~/_next/static/chunks/a1.js",
                                "type": "minified_source", "headers": headers},
            "files/_/_/a1.js.map": {"url": "~/_next/static/chunks/a1.js.map",
                                    "type": "source_map"}
        }
    });
    let manifest = serde_json::to_vec(&manifest).unwrap();
    let map = map_json(debug_id);
    zip_of(&[
        ("manifest.json", &manifest),
        ("files/_/_/a1.js", b"boom();\n"),
        ("files/_/_/a1.js.map", &map),
    ])
}

pub(crate) fn project_with_token(test: &TestHub) -> (i64, String) {
    let parts = test.hub.create_project("Shop").unwrap();
    let token: UploadToken = reply(
        &test.hub,
        HubRequest::SourceMapsToken(UploadTokenNew {
            auth: auth(),
            project_id: parts.project_id,
        }),
    );
    (parts.project_id, token.upload_token)
}

/// Uploads `bytes` in chunks of `size` and assembles them.
fn upload(
    test: &TestHub,
    project_id: i64,
    bytes: &[u8],
    size: usize,
    version: Option<&str>,
) -> AssembleResponse {
    let mut names = Vec::new();
    for part in bytes.chunks(size) {
        test.hub.put_chunks(project_id, &[chunk(part)]).unwrap();
        names.push(checksum(part));
    }
    assemble(test, project_id, &checksum(bytes), &names, version)
}

fn assemble(
    test: &TestHub,
    project_id: i64,
    bundle: &str,
    chunks: &[String],
    version: Option<&str>,
) -> AssembleResponse {
    let body = json!({"checksum": bundle, "chunks": chunks, "projects": ["shop"],
                      "version": version});
    let request = parse_assemble_request(&serde_json::to_vec(&body).unwrap()).unwrap();
    test.hub.assemble(project_id, &request)
}

fn accepted(project_id: i64, payload: Value) -> Accepted {
    let bytes = serde_json::to_vec(&payload).unwrap();
    Accepted {
        project_id: project_id.to_string(),
        public_key: "k".into(),
        event: Some(normalize_event(&bytes, None).unwrap()),
        dropped: 0,
        unknown: 0,
        answer: Answer {
            status: 200,
            headers: Vec::new(),
            body: String::new(),
        },
    }
}

/// A browser error thrown at 1:1 of the chunk.
fn payload(debug_id: Option<&str>, release: Option<&str>) -> Value {
    let mut payload = json!({
        "event_id": "0123456789abcdef0123456789abcdef",
        "platform": "javascript",
        "release": release,
        "exception": {"values": [{"type": "Error", "value": "quantity", "stacktrace": {
            "frames": [{"abs_path": CHUNK_URL, "filename": "/_next/static/chunks/a1.js",
                        "function": "r", "lineno": 1, "colno": 1, "in_app": true}]
        }}]},
    });
    if let Some(id) = debug_id {
        payload["debug_meta"] = json!({"images": [
            {"type": "sourcemap", "code_file": CHUNK_URL, "debug_id": id}
        ]});
    }
    payload
}

/// The event stored last.
fn stored(test: &TestHub) -> Event {
    let store = test.hub.store.lock().unwrap();
    let id: i64 = store
        .conn
        .query_row("SELECT MAX(id) FROM events", [], |row| row.get(0))
        .unwrap();
    store.event_full(id).unwrap().unwrap().event
}

fn culprit(test: &TestHub) -> String {
    let store = test.hub.store.lock().unwrap();
    store
        .conn
        .query_row("SELECT issue FROM issues ORDER BY id DESC", [], |row| {
            row.get::<_, String>(0)
        })
        .map(|issue| serde_json::from_str::<Value>(&issue).unwrap()["culprit"].to_string())
        .unwrap()
}

fn list(test: &TestHub, project_id: i64, release: Option<&str>) -> SourceMapsList {
    reply(
        &test.hub,
        HubRequest::SourceMapsList(SourceMapsQuery {
            project_id,
            release: release.map(str::to_owned),
        }),
    )
}

#[test]
fn an_uploaded_map_names_the_original_frame_of_a_minified_event() {
    let test = hub();
    let (project_id, token) = project_with_token(&test);
    assert_eq!(test.hub.upload_project(&token), Some(project_id));
    let answer = upload(
        &test,
        project_id,
        &bundle(Some(ID), None),
        300,
        Some("shop@1.0"),
    );
    assert_eq!(answer.state, AssembleState::Ok, "{:?}", answer.detail);
    // Asking again is safe and answers the same.
    let again = assemble(
        &test,
        project_id,
        &checksum(&bundle(Some(ID), None)),
        &[],
        None,
    );
    assert_eq!(again.state, AssembleState::Ok);

    test.hub
        .ingest(accepted(project_id, payload(Some(ID), None)));
    let event = stored(&test);
    let frame = &event.exceptions[0].frames[0];
    let original = frame.original.as_deref().expect("symbolicated");
    assert_eq!(original.source.as_deref(), Some(SOURCE));
    assert_eq!((original.lineno, original.colno), (1, 1));
    assert_eq!(original.context_line.as_deref(), Some("function boom() {"));
    assert_eq!(frame.abs_path.as_deref(), Some(CHUNK_URL), "raw frame kept");
    assert!(
        culprit(&test).contains("cart.js"),
        "grouped on the original"
    );

    let listed = list(&test, project_id, Some("shop@1.0"));
    assert_eq!(listed.releases.len(), 1);
    assert_eq!(
        (listed.releases[0].bundles, listed.releases[0].maps),
        (1, 1)
    );
    assert_eq!(listed.maps[0].debug_id.as_deref(), Some(ID));
    assert_eq!(listed.maps[0].files, ["~/_next/static/chunks/a1.js"]);
    assert!(listed.has_token);
    // Chunks are gone once assembled.
    assert_eq!(
        test.hub
            .store
            .lock()
            .unwrap()
            .pending_chunk_bytes()
            .unwrap(),
        0
    );
}

#[test]
fn a_map_without_a_debug_id_is_found_by_release_and_file() {
    let test = hub();
    let (project_id, _) = project_with_token(&test);
    let answer = upload(
        &test,
        project_id,
        &bundle(None, Some("shop@2.0")),
        4096,
        None,
    );
    assert_eq!(answer.state, AssembleState::Ok, "{:?}", answer.detail);
    test.hub
        .ingest(accepted(project_id, payload(None, Some("shop@2.0"))));
    assert!(stored(&test).exceptions[0].frames[0].original.is_some());
    // Another release does not borrow its map.
    test.hub
        .ingest(accepted(project_id, payload(None, Some("shop@3.0"))));
    assert!(stored(&test).exceptions[0].frames[0].original.is_none());
}

#[test]
fn one_event_parses_at_most_eight_maps_the_cache_does_not_hold() {
    let test = hub();
    let (project_id, _) = project_with_token(&test);
    // Twelve minified files, each with its own map and debug id.
    let id = |n: usize| format!("6b1c3f0e-2a7d-4c1e-9f8a-0d5e4b3a2c{n:02}");
    let (mut files, mut manifest) = (Vec::new(), serde_json::Map::new());
    for n in 0..12 {
        let headers = json!({"sourcemap": format!("c{n}.js.map"), "debug-id": id(n)});
        manifest.insert(
            format!("files/_/_/c{n}.js"),
            json!({"url": format!("~/_next/static/chunks/c{n}.js"),
                   "type": "minified_source", "headers": headers}),
        );
        manifest.insert(
            format!("files/_/_/c{n}.js.map"),
            json!({"url": format!("~/_next/static/chunks/c{n}.js.map"), "type": "source_map"}),
        );
        files.push((format!("files/_/_/c{n}.js"), b"boom();\n".to_vec()));
        files.push((format!("files/_/_/c{n}.js.map"), map_json(Some(&id(n)))));
    }
    let manifest = json!({"org": "shop", "files": manifest});
    files.push((
        "manifest.json".into(),
        serde_json::to_vec(&manifest).unwrap(),
    ));
    let named: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    let answer = upload(&test, project_id, &zip_of(&named), 1 << 20, None);
    assert_eq!(answer.state, AssembleState::Ok, "{:?}", answer.detail);
    let url = |n: usize| format!("https://shop.example/_next/static/chunks/c{n}.js");
    let frames: Vec<Value> = (0..12)
        .map(|n| json!({"abs_path": url(n), "function": "r", "lineno": 1, "colno": 1}))
        .collect();
    let images: Vec<Value> = (0..12)
        .map(|n| json!({"type": "sourcemap", "code_file": url(n), "debug_id": id(n)}))
        .collect();
    let event = json!({
        "event_id": "0123456789abcdef0123456789abcdef",
        "platform": "javascript",
        "exception": {"values": [{"type": "Error", "value": "quantity",
                                  "stacktrace": {"frames": frames}}]},
        "debug_meta": {"images": images},
    });
    test.hub.ingest(accepted(project_id, event));
    let found: Vec<bool> = stored(&test).exceptions[0]
        .frames
        .iter()
        .map(|frame| frame.original.is_some())
        .collect();
    let mut expected = vec![true; 8];
    expected.extend([false; 4]);
    assert_eq!(found, expected, "the first eight maps are parsed");
}

#[test]
fn source_lines_from_an_uploaded_map_are_scrubbed_before_they_are_stored() {
    let test = hub();
    let (project_id, _) = project_with_token(&test);
    let map = json!({
        "version": 3,
        "sources": [SOURCE],
        "sourcesContent": ["const password = 'hunter2'; boom();\n"],
        "names": ["boom"],
        "mappings": "AAAAA",
        "debugId": ID,
    });
    let headers = json!({"sourcemap": "a1.js.map", "debug-id": ID});
    let manifest = json!({"org": "shop", "files": {
        "files/_/_/a1.js": {"url": "~/_next/static/chunks/a1.js",
                            "type": "minified_source", "headers": headers},
        "files/_/_/a1.js.map": {"url": "~/_next/static/chunks/a1.js.map",
                                "type": "source_map"}
    }});
    let bytes = zip_of(&[
        ("manifest.json", &serde_json::to_vec(&manifest).unwrap()),
        ("files/_/_/a1.js", b"boom();\n"),
        ("files/_/_/a1.js.map", &serde_json::to_vec(&map).unwrap()),
    ]);
    let answer = upload(&test, project_id, &bytes, 1 << 20, None);
    assert_eq!(answer.state, AssembleState::Ok, "{:?}", answer.detail);
    test.hub
        .ingest(accepted(project_id, payload(Some(ID), None)));
    let event = stored(&test);
    let original = event.exceptions[0].frames[0]
        .original
        .as_deref()
        .expect("symbolicated");
    let line = original.context_line.as_deref().unwrap_or_default();
    assert!(
        line.contains("password") && !line.contains("hunter2"),
        "{line}"
    );
}

#[test]
fn a_missing_unknown_or_broken_map_never_drops_the_event() {
    let test = hub();
    let (project_id, _) = project_with_token(&test);
    // No maps at all.
    test.hub
        .ingest(accepted(project_id, payload(Some(ID), None)));
    assert!(stored(&test).exceptions[0].frames[0].original.is_none());
    // Maps, but not for this debug id.
    upload(&test, project_id, &bundle(Some(ID), None), 4096, None);
    let unknown = "11111111-2222-4333-8444-555555555555";
    test.hub
        .ingest(accepted(project_id, payload(Some(unknown), None)));
    let event = stored(&test);
    assert!(event.exceptions[0].frames[0].original.is_none());
    assert_eq!(event.exceptions[0].frames[0].lineno, Some(1));
    // A stored map that no longer parses.
    test.hub
        .store
        .lock()
        .unwrap()
        .conn
        .execute("UPDATE source_maps SET body = x'7b7d'", [])
        .unwrap();
    test.hub
        .ingest(accepted(project_id, payload(Some(ID), None)));
    assert!(stored(&test).exceptions[0].frames[0].original.is_none());
    let events: i64 = test
        .hub
        .store
        .lock()
        .unwrap()
        .conn
        .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(events, 3);
}

#[test]
fn missing_chunks_are_named_and_a_poll_of_an_unknown_bundle_finds_nothing() {
    let test = hub();
    let (project_id, _) = project_with_token(&test);
    let bytes = bundle(Some(ID), None);
    let name = checksum(&bytes);
    let answer = assemble(&test, project_id, &name, std::slice::from_ref(&name), None);
    assert_eq!(answer.state, AssembleState::NotFound);
    assert_eq!(answer.missing_chunks, std::slice::from_ref(&name));
    let poll = assemble(&test, project_id, &name, &[], None);
    assert_eq!(poll.state, AssembleState::NotFound);
    assert!(poll.missing_chunks.is_empty());
}

#[test]
fn past_the_cap_the_oldest_release_goes_first() {
    let config = HubConfig {
        sourcemaps_cap_bytes: 2 * map_json(Some(ID)).len() as u64 + 10,
        ..HubConfig::default()
    };
    let test = hub_with(Net::public(), config);
    let (project_id, _) = project_with_token(&test);
    let ids = [
        "6b1c3f0e-2a7d-4c1e-9f8a-0d5e4b3a2c10",
        "6b1c3f0e-2a7d-4c1e-9f8a-0d5e4b3a2c11",
        "6b1c3f0e-2a7d-4c1e-9f8a-0d5e4b3a2c12",
    ];
    for (n, id) in ids.iter().enumerate() {
        let release = format!("shop@{n}");
        let answer = upload(
            &test,
            project_id,
            &bundle(Some(id), None),
            4096,
            Some(&release),
        );
        assert_eq!(answer.state, AssembleState::Ok, "{:?}", answer.detail);
        test.clock.advance(1000);
    }
    let releases: Vec<String> = list(&test, project_id, None)
        .releases
        .into_iter()
        .map(|release| release.release)
        .collect();
    assert_eq!(releases, ["shop@2", "shop@1"]);

    let delete = HubRequest::SourceMapsDelete(SourceMapsDelete {
        auth: auth(),
        project_id,
        release: "shop@1".into(),
    });
    let left: SourceMapsList = reply(&test.hub, delete.clone());
    assert_eq!(left.releases.len(), 1);
    assert_eq!(refused(&test.hub, delete), ErrorCode::NotFound);
}

fn chunk(bytes: &[u8]) -> Chunk<'_> {
    Chunk {
        checksum: checksum(bytes),
        bytes,
    }
}

#[test]
fn a_frame_file_is_looked_up_as_sent_and_after_the_tilde() {
    assert_eq!(
        file_urls("https://shop.example/js/a.js?v=2"),
        [
            "https://shop.example/js/a.js?v=2",
            "https://shop.example/js/a.js",
            "~/js/a.js"
        ]
    );
    assert_eq!(
        file_urls("app:///_next/a.js"),
        ["app:///_next/a.js", "~/_next/a.js"]
    );
    assert_eq!(file_urls("~/a.js"), ["~/a.js"]);
    assert_eq!(file_urls("node:internal/x"), ["node:internal/x"]);
}

mod refusals;
