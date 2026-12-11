//! MON-IMPL-50 pass line on a hand-built bundle: a minified trace shows the
//! original files, lines and source; an event without a map keeps its raw
//! frames; grouping on symbolicated frames survives a rebuild.
//!
//! The fixture (`tests/fixtures/sourcemap`) is three original files and a
//! hand-minified bundle of them. The map is built here by an encoder of
//! this test's own and parsed back by the crate: that proves the round
//! trip, not conformance (`sourcemap_conformance.rs` does that). No map of
//! a real Next.js production build was available, so the Next.js case of
//! the pass line stays unverified.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use senvakara_monitor_core::envelope::{normalize_event, Event};
use senvakara_monitor_core::grouping::{group, Basis};
use senvakara_monitor_core::sourcemap::{
    debug_id_from_minified, symbolicate_event, DebugId, DebugImages, MapStore, Outcome, SourceMap,
    SourceMapError,
};
use serde_json::{json, Value};

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const SOURCES: [&str; 3] = [
    "webpack://shop/src/cart.js",
    "webpack://shop/node_modules/tiny-assert/index.js",
    "webpack://shop/src/runtime.js",
];
const FILES: [&str; 3] = ["cart.js", "tiny-assert.js", "runtime.js"];
const NAMES: [&str; 4] = ["assert", "lineTotal", "cartTotal", "main"];
const CHUNK: &str = "app:///_next/static/chunks/37i13_gjsblpf.js";

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sourcemap")
        .join(name);
    // A Windows checkout may turn LF into CRLF.
    std::fs::read_to_string(path).unwrap().replace("\r\n", "\n")
}

/// Appends `value` as base64 VLQ, written from ECMA-426 §6 independently
/// of the crate's decoder.
fn vlq(out: &mut String, value: i64) {
    let mut rest = if value < 0 {
        (value.unsigned_abs() << 1) | 1
    } else {
        (value as u64) << 1
    };
    loop {
        let mut digit = rest & 31;
        rest >>= 5;
        if rest > 0 {
            digit |= 32;
        }
        out.push(BASE64[digit as usize] as char);
        if rest == 0 {
            break;
        }
    }
}

/// A generated column and, unless it is generated-only code, the source,
/// original line, original column (from 0) and name index.
type Mapping = (i64, Option<(i64, i64, i64, Option<i64>)>);

fn encode(lines: &[Vec<Mapping>]) -> String {
    let (mut source, mut line, mut column, mut name) = (0, 0, 0, 0);
    let mut out = Vec::new();
    for segments in lines {
        let mut generated = 0;
        let mut text = Vec::new();
        for &(at, original) in segments {
            let mut segment = String::new();
            vlq(&mut segment, at - generated);
            generated = at;
            if let Some((s, l, c, n)) = original {
                vlq(&mut segment, s - source);
                vlq(&mut segment, l - line);
                vlq(&mut segment, c - column);
                (source, line, column) = (s, l, c);
                if let Some(n) = n {
                    vlq(&mut segment, n - name);
                    name = n;
                }
            }
            text.push(segment);
        }
        out.push(text.join(","));
    }
    out.join(";")
}

/// Column (from 0) of `needle` in the bundle's first line.
fn col(needle: &str) -> i64 {
    let minified = fixture("cart.min.js");
    let first = minified.lines().next().unwrap();
    first.find(needle).unwrap() as i64
}

/// The map of `cart.min.js`, with `debug_id`.
fn cart_map(debug_id: &str) -> Vec<u8> {
    let at = |source, line, column, name| Some((source, line, column, name));
    let segments: Vec<Mapping> = vec![
        (col("function a("), at(1, 0, 17, Some(0))),
        (col("if(!e)"), at(1, 1, 2, None)),
        (col("throw new Error"), at(1, 2, 4, None)),
        (col("function l("), at(0, 3, 7, Some(1))),
        (col("a(t.quantity"), at(0, 4, 2, Some(0))),
        (col("return t.price"), at(0, 5, 2, None)),
        (col("function c("), at(0, 8, 7, Some(2))),
        (col("let s=0"), at(0, 9, 2, None)),
        (col("for(const"), at(0, 10, 2, None)),
        (col("s+=l(i)"), at(0, 11, 4, None)),
        (col("l(i)"), at(0, 11, 11, Some(1))),
        (col("return s}"), at(0, 13, 2, None)),
        (col("function u("), at(2, 0, 7, None)),
        (col("return t(s)"), at(2, 1, 2, None)),
        (col("t(s)"), at(2, 1, 9, Some(3))),
        (col("export{"), None),
    ];
    let contents: Vec<String> = FILES.iter().map(|name| fixture(name)).collect();
    let map = json!({
        "version": 3,
        "file": "cart.min.js",
        "sources": SOURCES,
        "sourcesContent": contents,
        "names": NAMES,
        "mappings": encode(&[segments]),
        "ignoreList": [2],
        "debugId": debug_id,
        "debug_id": debug_id,
    });
    serde_json::to_vec(&map).unwrap()
}

/// An error thrown in the vendored assert, called from the cart code
/// through the bundler runtime, as a browser SDK would report it. With
/// `unmapped`, two bundle frames at positions the map does not cover.
fn payload(chunk: &str, debug_id: &str, unmapped: bool) -> Vec<u8> {
    let frame = |function: &str, needle: &str| {
        json!({"filename": chunk, "function": function, "lineno": 1,
               "colno": col(needle) + 1, "in_app": true})
    };
    let mut frames = vec![json!({"filename": "node:internal/process/task_queues",
           "function": "processTicksAndRejections", "lineno": 95, "colno": 5, "in_app": false})];
    if unmapped {
        frames.push(json!({"filename": chunk, "function": "?", "lineno": 1,
                           "colno": col("export{") + 1, "in_app": true}));
        frames.push(
            json!({"filename": chunk, "function": "?", "lineno": 2, "colno": 1,
                           "in_app": true}),
        );
    }
    frames.extend([
        frame("u", "t(s)"),
        frame("c", "l(i)"),
        frame("l", "a(t.quantity"),
        frame("a", "throw new Error"),
    ]);
    serde_json::to_vec(&json!({
        "event_id": "0123456789abcdef0123456789abcdef",
        "platform": "javascript",
        "exception": {"values": [{"type": "Error", "value": "quantity below zero: SKU-1",
                                  "stacktrace": {"frames": frames}}]},
        "debug_meta": {"images": [
            {"type": "sourcemap", "code_file": chunk, "debug_id": debug_id},
            {"type": "elf", "code_file": "/usr/lib/libc.so", "debug_id": debug_id},
        ]},
    }))
    .unwrap()
}

fn bundle_id() -> DebugId {
    debug_id_from_minified(fixture("cart.min.js").as_bytes()).unwrap()
}

/// The event and its images, which `normalize_event` reads in the same
/// pass as everything else.
fn event_of(payload: &[u8]) -> (Event, DebugImages) {
    let event = normalize_event(payload, None).unwrap();
    assert_eq!(event.debug_images, DebugImages::from_payload(payload));
    let images = event.debug_images.clone();
    (event, images)
}

#[test]
fn a_minified_trace_shows_original_files_lines_and_source() {
    let id = bundle_id();
    let map = Arc::new(SourceMap::parse(&cart_map(&id.to_string())).unwrap());
    assert_eq!(map.debug_id(), Some(id));
    let (event, images) = event_of(&payload(CHUNK, &id.to_string(), true));
    assert_eq!(
        images.images().len(),
        1,
        "the elf image is not a source map"
    );
    let calls = Cell::new(0);
    let mut store = |asked: &DebugId| -> Result<Option<Arc<SourceMap>>, SourceMapError> {
        calls.set(calls.get() + 1);
        Ok((*asked == id).then(|| map.clone()))
    };
    let result = symbolicate_event(&event, &mut store);
    assert_eq!(calls.get(), 1, "one store call per debug id and event");
    let frames = &result.exceptions[0];
    let outcomes: Vec<Outcome> = frames.iter().map(|f| f.outcome).collect();
    assert_eq!(
        outcomes,
        [
            Outcome::NoDebugId,
            Outcome::PositionNotFound,
            Outcome::PositionNotFound,
            Outcome::Symbolicated,
            Outcome::Symbolicated,
            Outcome::Symbolicated,
            Outcome::Symbolicated,
        ]
    );

    let thrown = frames[6].original.as_ref().unwrap();
    assert_eq!(thrown.source.as_deref(), Some(SOURCES[1]));
    assert_eq!((thrown.lineno, thrown.colno), (3, 5));
    assert_eq!(
        thrown.context_line.as_deref(),
        Some("    throw new Error(message);")
    );
    assert_eq!(
        thrown.pre_context,
        [
            "module.exports = function assert(ok, message) {",
            "  if (!ok) {"
        ]
    );
    assert_eq!(thrown.post_context, ["  }", "};"]);
    assert!(!thrown.in_app, "node_modules is not the application's code");

    let caller = frames[5].original.as_ref().unwrap();
    assert_eq!(caller.source.as_deref(), Some(SOURCES[0]));
    assert_eq!((caller.lineno, caller.colno), (5, 3));
    assert_eq!(caller.name.as_deref(), Some("assert"));
    assert!(caller
        .context_line
        .as_deref()
        .unwrap()
        .contains("item.quantity >= 0"));
    assert!(caller.in_app);

    let total = frames[4].original.as_ref().unwrap();
    assert_eq!((total.lineno, total.colno), (12, 12));
    assert_eq!(
        total.context_line.as_deref(),
        Some("    sum += lineTotal(item);")
    );

    let runtime = frames[3].original.as_ref().unwrap();
    assert_eq!(runtime.source.as_deref(), Some(SOURCES[2]));
    assert_eq!((runtime.lineno, runtime.colno), (2, 10));
    assert!(!runtime.in_app, "the ignore list marks bundler code");

    // Raw locations are kept on every frame, symbolicated or not.
    for (frame, raw) in frames.iter().zip(&event.exceptions[0].frames) {
        assert_eq!(&frame.raw, raw);
    }
    assert!(result.any_symbolicated());
}

#[test]
fn an_event_without_a_map_still_shows_its_raw_frames() {
    let id = bundle_id();
    let (event, _) = event_of(&payload(CHUNK, &id.to_string(), true));
    let mut empty = |_: &DebugId| -> Result<Option<Arc<SourceMap>>, SourceMapError> { Ok(None) };
    let result = symbolicate_event(&event, &mut empty);
    let frames = &result.exceptions[0];
    assert_eq!(frames[0].outcome, Outcome::NoDebugId);
    assert!(frames[1..].iter().all(|f| f.outcome == Outcome::MapMissing));
    assert!(frames.iter().all(|f| f.original.is_none()));
    assert!(!result.any_symbolicated());
    // Grouping sees exactly the event it would have seen without maps.
    assert_eq!(result.for_grouping(&event), event);
    assert_eq!(group(&result.for_grouping(&event)), group(&event));
}

#[test]
fn a_broken_stored_map_is_reported_and_the_raw_frames_stay() {
    let (event, _) = event_of(&payload(CHUNK, &bundle_id().to_string(), true));
    let mut broken = |_: &DebugId| -> Result<Option<Arc<SourceMap>>, SourceMapError> {
        Err(SourceMap::parse(b"{\"version\":3,\"sources\":[],\"mappings\":\"!\"}").unwrap_err())
    };
    let result = symbolicate_event(&event, &mut broken);
    assert_eq!(
        result.exceptions[0][6].outcome,
        Outcome::MapMalformed(SourceMapError::BadVlq {
            line: 0,
            segment: 0
        })
    );
    assert_eq!(result.exceptions[0][6].raw, event.exceptions[0].frames[6]);
}

#[test]
fn grouping_on_symbolicated_frames_survives_a_rebuild() {
    // The same code built twice: a new chunk name and a new debug id each
    // time, as Next.js does; the map content is the same.
    let builds = [
        (CHUNK, "6b1c3f0e-2a7d-4c1e-9f8a-0d5e4b3a2c19"),
        (
            "app:///_next/static/chunks/0q7x_zzkp1m.js",
            "9e2d4a10-77b3-4f0c-8d21-c4a9e8f1b602",
        ),
    ];
    let mut maps: HashMap<DebugId, Arc<SourceMap>> = HashMap::new();
    for (_, id) in builds {
        let map = SourceMap::parse(&cart_map(id)).unwrap();
        maps.insert(DebugId::parse(id).unwrap(), Arc::new(map));
    }
    let mut store = |id: &DebugId| -> Result<Option<Arc<SourceMap>>, SourceMapError> {
        Ok(maps.get(id).cloned())
    };
    let mut raw = Vec::new();
    let mut symbolicated = Vec::new();
    for (chunk, id) in builds {
        let (event, _) = event_of(&payload(chunk, id, false));
        raw.push(group(&event));
        let result = symbolicate_event(&event, &mut store);
        symbolicated.push(group(&result.for_grouping(&event)));
    }
    assert_ne!(raw[0].hash, raw[1].hash, "raw frames split on every build");
    assert_eq!(symbolicated[0].hash, symbolicated[1].hash);
    assert_eq!(symbolicated[0].basis, Basis::Frames);
    assert_eq!(symbolicated[0].culprit, "cart.js");
}

#[test]
fn the_recorded_nextjs_events_name_a_debug_id_for_every_bundle_frame() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/test-fixtures/sentry-envelopes");
    for name in ["nextjs-browser", "nextjs-server"] {
        let text = std::fs::read_to_string(dir.join(format!("{name}.envelope")))
            .unwrap()
            .replace("\r\n", "\n");
        let payload = text.lines().nth(2).unwrap().as_bytes();
        let (event, images) = event_of(payload);
        assert_eq!(images.images().len(), 2, "{name}");
        let mut empty =
            |_: &DebugId| -> Result<Option<Arc<SourceMap>>, SourceMapError> { Ok(None) };
        let result = symbolicate_event(&event, &mut empty);
        for frame in &result.exceptions[0] {
            let bundled = frame
                .raw
                .filename
                .as_deref()
                .is_some_and(|f| f.starts_with("app:///_next"));
            let expected = if bundled {
                Outcome::MapMissing
            } else {
                Outcome::NoDebugId
            };
            assert_eq!(frame.outcome, expected, "{name}: {:?}", frame.raw.filename);
        }
        assert_eq!(result.for_grouping(&event), event, "{name}");
    }
    // The server event's own context shows the comment the id came from.
    let server: Value = serde_json::from_str(
        std::fs::read_to_string(dir.join("nextjs-server.envelope"))
            .unwrap()
            .replace("\r\n", "\n")
            .lines()
            .nth(2)
            .unwrap(),
    )
    .unwrap();
    let frames = server["exception"]["values"][0]["stacktrace"]["frames"]
        .as_array()
        .unwrap();
    let tail: Vec<&str> = frames
        .iter()
        .flat_map(|f| f["post_context"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    let comment = tail.join("\n");
    assert_eq!(
        debug_id_from_minified(comment.as_bytes()).map(|id| id.to_string()),
        Some("5602dc8a-effa-ca86-af9b-9badcefb421a".to_owned())
    );
}

/// Finds maps by file only, as the hub does for a frame no image names,
/// and records what it was asked.
struct ByFile {
    map: Arc<SourceMap>,
    asked: Vec<String>,
}

impl MapStore for ByFile {
    fn source_map(&mut self, _: &DebugId) -> Result<Option<Arc<SourceMap>>, SourceMapError> {
        Ok(None)
    }

    fn source_map_for_file(
        &mut self,
        path: &str,
    ) -> Result<Option<Arc<SourceMap>>, SourceMapError> {
        self.asked.push(path.to_owned());
        Ok((path == CHUNK).then(|| self.map.clone()))
    }
}

#[test]
fn a_frame_without_a_debug_id_is_found_by_its_file_and_stored_with_its_origin() {
    let id = bundle_id();
    let map = Arc::new(SourceMap::parse(&cart_map(&id.to_string())).unwrap());
    let mut sent: Value = serde_json::from_slice(&payload(CHUNK, &id.to_string(), true)).unwrap();
    sent.as_object_mut().unwrap().remove("debug_meta");
    let mut event = normalize_event(&serde_json::to_vec(&sent).unwrap(), None).unwrap();
    assert!(event.debug_images.is_empty());
    let mut store = ByFile {
        map,
        asked: Vec::new(),
    };
    let result = symbolicate_event(&event, &mut store);
    assert_eq!(store.asked, ["node:internal/process/task_queues", CHUNK]);
    let frames = &result.exceptions[0];
    assert_eq!(frames[0].outcome, Outcome::NoDebugId);
    assert_eq!(frames[6].outcome, Outcome::Symbolicated);
    assert_eq!(frames[6].debug_id, None);

    result.apply_to(&mut event);
    let stored: Event = serde_json::from_str(&serde_json::to_string(&event).unwrap()).unwrap();
    assert_eq!(stored, event, "the original location survives storing");
    let thrown = &stored.exceptions[0].frames[6];
    let original = thrown.original.as_deref().unwrap();
    assert_eq!(original.source.as_deref(), Some(SOURCES[1]));
    assert_eq!((original.lineno, original.colno), (3, 5));
    assert_eq!(
        thrown.filename.as_deref(),
        Some(CHUNK),
        "the raw frame stays"
    );
    assert!(stored.exceptions[0].frames[0].original.is_none());
}

#[test]
fn an_sdk_cannot_send_an_original_location_itself() {
    let mut sent: Value =
        serde_json::from_slice(&payload(CHUNK, &bundle_id().to_string(), true)).unwrap();
    sent["exception"]["values"][0]["stacktrace"]["frames"][0]["original"] = json!({"source": "forged.js", "lineno": 1, "colno": 1, "in_app": true,
               "pre_context": [], "post_context": []});
    let event = normalize_event(&serde_json::to_vec(&sent).unwrap(), None).unwrap();
    assert!(event.exceptions[0]
        .frames
        .iter()
        .all(|frame| frame.original.is_none()));
}
