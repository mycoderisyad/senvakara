//! Artifact bundles of the upload contract: zip entry names, the manifest
//! and reading a bundle through the I/O layer's archive, with zip bombs,
//! lying readers and crowded or escaping zips.

use std::collections::BTreeMap;

use senvakara_monitor_core::sourcemap::upload::{
    check_entry_name, parse_manifest, read_bundle, resolve_url, split_origin, ArchiveEntry,
    BundleArchive, BundleError, FileType, MAX_BUNDLE_FILE, MAX_BUNDLE_FILES,
};
use senvakara_monitor_core::sourcemap::SourceMapError;
use serde_json::json;

#[test]
fn unsafe_zip_entry_names_are_refused() {
    for name in [
        "../../x",
        "files/../../x",
        "/etc/passwd",
        "C:/Windows/x",
        "a\\..\\b",
        "a/./b",
        "a//b",
        "",
        "/",
        "a\0b",
        "..",
    ] {
        assert_eq!(
            check_entry_name(name),
            Err(BundleError::UnsafeName),
            "{name:?}"
        );
    }
    let long = "a".repeat(1025);
    assert_eq!(check_entry_name(&long), Err(BundleError::UnsafeName));
    for name in [
        "manifest.json",
        "files/_/_/main.js",
        "files/_/_/main.js.map",
        "dir/",
    ] {
        assert_eq!(check_entry_name(name), Ok(()), "{name}");
    }
}

#[test]
fn a_manifest_with_100000_files_is_refused() {
    let files: serde_json::Map<String, serde_json::Value> = (0..100_000)
        .map(|n| (format!("f/{n}.js"), json!({"type": "source"})))
        .collect();
    let manifest = serde_json::to_vec(&json!({"files": files})).unwrap();
    assert_eq!(parse_manifest(&manifest), Err(BundleError::TooManyFiles));
    let over = serde_json::to_vec(&json!({"files": {"../../x": {"type": "source_map"}}})).unwrap();
    assert_eq!(parse_manifest(&over), Err(BundleError::UnsafeName));
    assert_eq!(parse_manifest(b"[]"), Err(BundleError::BadManifest));
}

/// A zip read by the test: entries with declared sizes and contents.
struct FakeZip {
    entries: Vec<(String, u64, Vec<u8>)>,
    /// Returns more bytes than asked, as a broken reader could.
    lies: bool,
    /// Declared size over stored size of every entry.
    squeeze: u64,
}

impl FakeZip {
    fn new(files: &[(&str, Vec<u8>)]) -> Self {
        let entries = files
            .iter()
            .map(|(name, bytes)| (name.to_string(), bytes.len() as u64, bytes.clone()))
            .collect();
        Self {
            entries,
            lies: false,
            squeeze: 4,
        }
    }
}

impl BundleArchive for FakeZip {
    fn entries(&self) -> Vec<ArchiveEntry> {
        self.entries
            .iter()
            .map(|(name, size, _)| ArchiveEntry {
                name: name.clone(),
                compressed_size: size / self.squeeze,
                uncompressed_size: *size,
            })
            .collect()
    }

    fn read(&mut self, name: &str, max: usize) -> Result<Vec<u8>, BundleError> {
        let (_, _, bytes) = self
            .entries
            .iter()
            .find(|(entry, _, _)| entry == name)
            .ok_or_else(|| BundleError::Archive("no such entry".to_owned()))?;
        if self.lies {
            return Ok([bytes.as_slice(), b"more"].concat());
        }
        if bytes.len() > max {
            return Err(BundleError::Archive("over the limit".to_owned()));
        }
        Ok(bytes.clone())
    }
}

const ID: &str = "6b1c3f0e-2a7d-4c1e-9f8a-0d5e4b3a2c19";

fn map(debug_id: Option<&str>) -> Vec<u8> {
    let mut map = json!({"version": 3, "sources": ["a.js"], "mappings": "AAAA"});
    if let Some(id) = debug_id {
        map["debugId"] = json!(id);
    }
    serde_json::to_vec(&map).unwrap()
}

fn manifest(files: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"org": "o", "release": "1.0.0", "files": files})).unwrap()
}

fn good_files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        (
            "manifest.json",
            manifest(json!({
                "files/_/_/main.js": {"url": "~/main.js", "type": "minified_source",
                    "headers": {"debug-id": ID, "sourcemap": "main.js.map"}},
                "files/_/_/main.js.map": {"url": "~/main.js.map", "type": "source_map",
                    "headers": {"Debug-Id": ID}},
                "files/_/_/old.js.map": {"url": "~/old.js.map", "type": "source_map"},
                "files/_/_/notes.txt": {"url": "~/notes.txt", "type": "something_new"}
            })),
        ),
        ("files/_/_/main.js", b"x();\n".to_vec()),
        ("files/_/_/main.js.map", map(Some(ID))),
        ("files/_/_/old.js.map", map(None)),
        ("files/_/_/notes.txt", b"hello".to_vec()),
    ]
}

#[test]
fn a_bundle_yields_its_maps_by_debug_id() {
    let bundle = read_bundle(&mut FakeZip::new(&good_files())).unwrap();
    assert_eq!(bundle.maps.len(), 2);
    assert_eq!(
        bundle.maps[0].debug_id.map(|id| id.to_string()),
        Some(ID.into())
    );
    assert_eq!(bundle.maps[0].url, "~/main.js.map");
    assert_eq!(bundle.maps[0].minified, ["~/main.js"]);
    // A map without any debug id is kept for the release fallback.
    assert_eq!(bundle.maps[1].path, "files/_/_/old.js.map");
    assert_eq!(bundle.maps[1].debug_id, None);
    assert!(bundle.maps[1].minified.is_empty());
    assert_eq!(bundle.manifest.release.as_deref(), Some("1.0.0"));
    let types: BTreeMap<&str, FileType> = bundle
        .manifest
        .files
        .iter()
        .map(|(name, file)| (name.as_str(), file.ty))
        .collect();
    assert_eq!(types["files/_/_/notes.txt"], FileType::Other);
}

#[test]
fn bad_bundles_are_refused_with_their_reason() {
    let replace = |name: &str, bytes: Vec<u8>| {
        let mut files = good_files();
        for file in &mut files {
            if file.0 == name {
                file.1 = bytes.clone();
            }
        }
        FakeZip::new(&files)
    };
    let other_id = "00000000-0000-0000-0000-000000000001";
    let cases = vec![
        (
            replace("files/_/_/main.js.map", map(Some(other_id))),
            BundleError::BadDebugId,
        ),
        (
            replace("files/_/_/main.js.map", b"{\"version\":3}".to_vec()),
            BundleError::Map(SourceMapError::NotSourceMap),
        ),
        (
            replace(
                "manifest.json",
                manifest(json!({"gone.map": {"type": "source_map"}})),
            ),
            BundleError::MissingFile,
        ),
        (
            replace(
                "manifest.json",
                manifest(json!({"files/_/_/main.js": {"type": "source",
                "headers": {"debug-id": "nope"}}})),
            ),
            BundleError::BadDebugId,
        ),
        (FakeZip::new(&good_files()[1..]), BundleError::BadManifest),
    ];
    for (mut zip, expected) in cases {
        assert_eq!(read_bundle(&mut zip), Err(expected));
    }
}

#[test]
fn zip_bombs_lying_readers_and_crowded_zips_are_refused() {
    let mut bomb = FakeZip::new(&good_files());
    bomb.entries[2].1 = MAX_BUNDLE_FILE as u64 + 1;
    assert_eq!(read_bundle(&mut bomb), Err(BundleError::TooLarge));

    let mut total = FakeZip::new(&good_files());
    for entry in total.entries.iter_mut().skip(1) {
        entry.1 = MAX_BUNDLE_FILE as u64;
    }
    for n in 0..8 {
        total
            .entries
            .push((format!("pad/{n}"), MAX_BUNDLE_FILE as u64, Vec::new()));
    }
    assert_eq!(read_bundle(&mut total), Err(BundleError::TooLarge));

    // A large entry that claims to shrink more than any map does.
    let mut ratio = FakeZip::new(&good_files());
    ratio.entries[2].1 = 4 * 1024 * 1024;
    ratio.squeeze = 1000;
    assert_eq!(read_bundle(&mut ratio), Err(BundleError::TooLarge));
    // Small entries are not judged by their ratio.
    let mut small = FakeZip::new(&good_files());
    small.squeeze = 1000;
    assert!(read_bundle(&mut small).is_ok());

    let mut liar = FakeZip::new(&good_files());
    liar.lies = true;
    assert_eq!(read_bundle(&mut liar), Err(BundleError::SizeMismatch));

    let mut short = FakeZip::new(&good_files());
    short.entries[2].1 += 10;
    assert_eq!(read_bundle(&mut short), Err(BundleError::SizeMismatch));

    let mut crowded = FakeZip::new(&good_files());
    for n in 0..MAX_BUNDLE_FILES {
        crowded.entries.push((format!("pad/{n}"), 0, Vec::new()));
    }
    assert_eq!(read_bundle(&mut crowded), Err(BundleError::TooManyFiles));

    let mut twice = FakeZip::new(&good_files());
    twice.entries.push(twice.entries[1].clone());
    assert_eq!(read_bundle(&mut twice), Err(BundleError::DuplicateEntry));

    let mut escaping = FakeZip::new(&good_files());
    escaping
        .entries
        .push(("../../x".to_owned(), 1, b"x".to_vec()));
    assert_eq!(read_bundle(&mut escaping), Err(BundleError::UnsafeName));
}

#[test]
fn a_sourcemap_header_is_resolved_against_its_minified_file() {
    for (base, reference, expected) in [
        ("~/static/js/app.js", "app.js.map", "~/static/js/app.js.map"),
        (
            "~/static/js/app.js",
            "../maps/app.map",
            "~/static/maps/app.map",
        ),
        ("~/a.js", "../../../x.map", "~/x.map"),
        ("~/static/js/app.js", "/maps/app.map", "~/maps/app.map"),
        (
            "https://cdn.example/js/app.js?v=3",
            "app.js.map",
            "https://cdn.example/js/app.js.map",
        ),
        ("app:///_next/a.js", "a.js.map", "app:///_next/a.js.map"),
        ("main.js", "main.js.map", "main.js.map"),
        (
            "~/a.js",
            "https://cdn.example/a.map",
            "https://cdn.example/a.map",
        ),
        ("~/a.js", "~/b/a.map", "~/b/a.map"),
    ] {
        assert_eq!(
            resolve_url(base, reference),
            expected,
            "{base} + {reference}"
        );
    }
    assert_eq!(split_origin("app:///_next/a.js"), ("app://", "/_next/a.js"));
    assert_eq!(split_origin("~/a.js"), ("~", "/a.js"));
    assert_eq!(split_origin("a.js"), ("", "a.js"));
}

#[test]
fn a_minified_file_is_tied_to_its_map_by_header_or_by_name() {
    let files = vec![
        (
            "manifest.json",
            manifest(json!({
                "files/_/_/a.js": {"url": "~/js/a.js", "type": "minified_source",
                    "headers": {"Sourcemap": "maps/a.map"}},
                "files/_/_/maps/a.map": {"url": "~/js/maps/a.map", "type": "source_map"},
                "files/_/_/b.js": {"url": "~/js/b.js", "type": "minified_source"},
                "files/_/_/b.js.map": {"url": "~/js/b.js.map", "type": "source_map"},
                "files/_/_/c.js": {"url": "~/js/c.js", "type": "minified_source",
                    "headers": {"sourcemap": "gone.map"}}
            })),
        ),
        ("files/_/_/a.js", b"a();\n".to_vec()),
        ("files/_/_/maps/a.map", map(None)),
        ("files/_/_/b.js", b"b();\n".to_vec()),
        ("files/_/_/b.js.map", map(None)),
        ("files/_/_/c.js", b"c();\n".to_vec()),
    ];
    let bundle = read_bundle(&mut FakeZip::new(&files)).unwrap();
    let linked: Vec<(&str, &[String])> = bundle
        .maps
        .iter()
        .map(|map| (map.url.as_str(), map.minified.as_slice()))
        .collect();
    assert_eq!(
        linked,
        [
            ("~/js/b.js.map", ["~/js/b.js".to_owned()].as_slice()),
            ("~/js/maps/a.map", ["~/js/a.js".to_owned()].as_slice()),
        ]
    );
}
