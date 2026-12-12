//! Source maps, their lookups and symbolication, debug ids, and the pure
//! part of the upload contract (requests, multipart bodies, bundles).

use std::sync::Arc;

use senvakara_monitor_core::envelope::normalize_event;
use senvakara_monitor_core::sourcemap::upload::{
    bearer_token, boundary, check_entry_name, checksum, parse_assemble_request, parse_chunk_upload,
    parse_manifest, read_bundle, resolve_url, split_origin, upload_route, ArchiveEntry,
    BundleArchive, BundleError,
};
use senvakara_monitor_core::sourcemap::{
    debug_id_from_minified, symbolicate_event, DebugId, DebugImages, SourceMap, SourceMapError,
};
use serde_json::json;

use super::mutate::{debug_len, fixture, linear, mutate, run, text, Inputs, Rng};

const ID: &str = "6b1c3f0e-2a7d-4c1e-9f8a-0d5e4b3a2c19";

fn maps() -> Vec<Vec<u8>> {
    [
        "ecma426-example.json",
        "ecma426-index-example.json",
        "mozilla-readme-example.json",
    ]
    .iter()
    .map(|name| fixture(&format!("sourcemap/{name}")))
    .collect()
}

/// An event with frames at the given generated positions in a file the
/// debug image names.
fn event_payload(positions: &[(u64, u64)]) -> Vec<u8> {
    let frames: Vec<_> = positions
        .iter()
        .map(|(line, column)| {
            json!({"abs_path": "app:///cart.min.js", "lineno": line, "colno": column,
                   "function": "f", "in_app": true})
        })
        .collect();
    serde_json::to_vec(&json!({
        "platform": "javascript",
        "exception": {"values": [{"type": "Error", "value": "x", "stacktrace": {"frames": frames}}]},
        "debug_meta": {"images": [
            {"type": "sourcemap", "code_file": "app:///cart.min.js", "debug_id": ID}
        ]},
    }))
    .unwrap()
}

#[test]
fn hostile_maps_parse_or_fail_and_their_lookups_stay_bounded() {
    let files = maps();
    let seeds: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0801, &seeds, 800);
    let mut rng = Rng::new(0x5eed_0801);
    let lines = [0, 1, 2, 5, u32::MAX - 1, u32::MAX];
    run(
        "sourcemap/SourceMap::parse+lookup+symbolicate",
        &inputs,
        linear,
        |input| {
            let map = match SourceMap::parse(input) {
                Ok(map) => Arc::new(map),
                Err(error) => return debug_len(&error),
            };
            let mut size = map.segment_count() + map.file().map_or(0, str::len);
            let sources = map.sources().len();
            for _ in 0..16 {
                let line = *rng.pick(&lines);
                let column = *rng.pick(&lines);
                size += debug_len(&map.lookup(line, column));
                let index = rng.below(sources + 2);
                size += debug_len(&map.source_context(index, line));
                size += map.source_content(index).map_or(0, str::len);
                let _ = map.is_ignored(index) || map.is_ignored(usize::MAX);
            }
            let positions = [
                (1, 1),
                (0, 0),
                (u64::from(u32::MAX) + 1, 1),
                (u64::MAX, u64::MAX),
            ];
            let event = normalize_event(&event_payload(&positions), None).unwrap();
            let mut store = |_: &DebugId| -> Result<Option<Arc<SourceMap>>, SourceMapError> {
                Ok(Some(Arc::clone(&map)))
            };
            let symbolicated = symbolicate_event(&event, &mut store);
            let mut applied = event.clone();
            symbolicated.apply_to(&mut applied);
            size + debug_len(&symbolicated.for_grouping(&event)) + debug_len(&applied)
        },
    );
}

#[test]
fn debug_ids_of_hostile_files_and_payloads_are_found_or_not() {
    let minified = fixture("sourcemap/cart.min.js");
    let payload = event_payload(&[(1, 1)]);
    let inputs = Inputs::new(0x5eed_0802, &[&minified, &payload], 1000).with([
        [&minified[..], &vec![b'\n'; 1 << 20][..]].concat(),
        b"//# debugId=".repeat(100_000),
    ]);
    run(
        "sourcemap/debug_id_from_minified+DebugImages",
        &inputs,
        linear,
        |input| {
            let id = debug_id_from_minified(input);
            let images = DebugImages::from_payload(input);
            debug_len(&id) + debug_len(&images) + DebugId::parse(&text(input)).map_or(0, |_| 16)
        },
    );
}

const CONTENT_TYPE: &str = "multipart/form-data; boundary=----senvakara-test";

fn multipart(parts: &[&[u8]]) -> Vec<u8> {
    let mut body = Vec::new();
    for content in parts {
        body.extend_from_slice(b"------senvakara-test\r\n");
        body.extend_from_slice(
            format!(
                "Content-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\n\
                 Content-Type: application/octet-stream\r\n\r\n",
                checksum(content)
            )
            .as_bytes(),
        );
        body.extend_from_slice(content);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"------senvakara-test--\r\n");
    body
}

#[test]
fn hostile_upload_requests_are_read_or_refused() {
    let assemble = serde_json::to_vec(&json!({
        "checksum": "a".repeat(40), "chunks": ["b".repeat(40), "c".repeat(40)],
        "projects": ["shop"], "version": "1.0.0", "dist": "web"
    }))
    .unwrap();
    let body = multipart(&[b"first chunk", b"second\r\n--chunk"]);
    let heads: Vec<Vec<u8>> = [
        CONTENT_TYPE,
        "multipart/form-data; boundary=\"quoted; boundary\"",
        "Bearer svk_0123456789abcdef",
        "https://hub.example/api/0/organizations/my-org/chunk-upload/",
        "/api/0/organizations/my-org/artifactbundle/assemble/",
        "files/_/_/main.js.map",
        "~/static/js/../main.js?x#y",
    ]
    .iter()
    .map(|s| s.as_bytes().to_vec())
    .collect();
    let mut seeds: Vec<&[u8]> = vec![&assemble, &body];
    seeds.extend(heads.iter().map(Vec::as_slice));
    let inputs = Inputs::new(0x5eed_0803, &seeds, 2000).with([
        b"../".repeat(100_000),
        b"/./".repeat(100_000),
        b"boundary=".repeat(50_000),
    ]);
    let mut rng = Rng::new(0x5eed_0803);
    run("sourcemap/upload requests", &inputs, linear, |input| {
        let value = text(input);
        let base = rng.pick(&["https://hub.example/a/b.js", "~/a/b.js", "", "/x", "app://"]);
        let joined = resolve_url(base, &value);
        let rejoined = resolve_url(&value, &value);
        let route = upload_route(rng.pick(&["GET", "POST", ""]), &value).map(|r| r.org.len());
        debug_len(&parse_assemble_request(input))
            + debug_len(&boundary(&value))
            + debug_len(&parse_chunk_upload(CONTENT_TYPE, input))
            + debug_len(&parse_chunk_upload(&value, &body))
            + debug_len(&check_entry_name(&value))
            + joined.len()
            + rejoined.len()
            + debug_len(&split_origin(&value))
            + debug_len(&bearer_token(&value))
            + debug_len(&route)
    });
}

/// A zip read by the test: entries with their contents, read within the
/// asked limit as the trait requires.
struct FakeZip {
    entries: Vec<(String, u64, Vec<u8>)>,
}

impl BundleArchive for FakeZip {
    fn entries(&self) -> Vec<ArchiveEntry> {
        self.entries
            .iter()
            .map(|(name, declared, bytes)| ArchiveEntry {
                name: name.clone(),
                compressed_size: bytes.len() as u64 / 4,
                uncompressed_size: *declared,
            })
            .collect()
    }

    fn read(&mut self, name: &str, max: usize) -> Result<Vec<u8>, BundleError> {
        let (_, _, bytes) = self
            .entries
            .iter()
            .find(|(entry, _, _)| entry == name)
            .ok_or_else(|| BundleError::Archive("no such entry".to_owned()))?;
        if bytes.len() > max {
            return Err(BundleError::Archive("over the limit".to_owned()));
        }
        Ok(bytes.clone())
    }
}

#[test]
fn hostile_bundles_are_read_or_refused_without_reading_past_their_caps() {
    let manifest = serde_json::to_vec(&json!({"org": "o", "release": "1.0.0", "files": {
        "files/_/_/main.js": {"url": "~/main.js", "type": "minified_source",
            "headers": {"debug-id": ID, "sourcemap": "main.js.map"}},
        "files/_/_/main.js.map": {"url": "~/main.js.map", "type": "source_map",
            "headers": {"Debug-Id": ID}},
        "files/_/_/b.js.map": {"url": "~/b.js.map", "type": "source_map"},
    }}))
    .unwrap();
    let files = maps();
    let inputs = Inputs::new(0x5eed_0804, &[&manifest], 600);
    let mut rng = Rng::new(0x5eed_0804);
    run(
        "sourcemap/parse_manifest+read_bundle",
        &inputs,
        linear,
        |input| {
            let parsed = parse_manifest(input);
            let base = rng.pick(&files);
            let map = mutate(&mut rng, base);
            let declared = *rng.pick(&[map.len() as u64, 0, u64::MAX, 1 << 40]);
            let mut zip = FakeZip {
                entries: vec![
                    ("manifest.json".into(), input.len() as u64, input.to_vec()),
                    ("files/_/_/main.js".into(), 5, b"x();\n".to_vec()),
                    ("files/_/_/main.js.map".into(), declared, map),
                    (
                        "files/_/_/b.js.map".into(),
                        files[0].len() as u64,
                        files[0].clone(),
                    ),
                ],
            };
            debug_len(&parsed) + debug_len(&read_bundle(&mut zip))
        },
    );
}
