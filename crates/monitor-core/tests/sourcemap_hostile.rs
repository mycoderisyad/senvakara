//! Hostile source maps and events: every one is a typed error or an empty
//! result, never a panic, and none allocates past its cap.

use senvakara_monitor_core::sourcemap::{
    debug_id_from_minified, DebugImages, SourceMap, SourceMapError, MAX_IMAGES, MAX_LINES,
    MAX_MAPPINGS, MAX_MAP_BYTES, MAX_SOURCES,
};
use serde_json::json;

/// A one-source, no-name map with `mappings`.
fn with_mappings(mappings: &str) -> Result<SourceMap, SourceMapError> {
    let json = json!({"version": 3, "sources": ["a.js"], "names": [], "mappings": mappings});
    SourceMap::parse(&serde_json::to_vec(&json).unwrap())
}

fn at(kind: fn(u32, u32) -> SourceMapError, line: u32, segment: u32) -> SourceMapError {
    kind(line, segment)
}

fn bad_vlq(line: u32, segment: u32) -> SourceMapError {
    SourceMapError::BadVlq { line, segment }
}

fn bad_segment(line: u32, segment: u32) -> SourceMapError {
    SourceMapError::BadSegment { line, segment }
}

fn out_of_range(line: u32, segment: u32) -> SourceMapError {
    SourceMapError::ValueOutOfRange { line, segment }
}

fn index_out_of_range(line: u32, segment: u32) -> SourceMapError {
    SourceMapError::IndexOutOfRange { line, segment }
}

#[test]
fn a_truncated_or_foreign_vlq_is_a_typed_error() {
    assert_eq!(with_mappings("AAAg"), Err(at(bad_vlq, 0, 0)));
    assert_eq!(with_mappings("AAAA;AAA="), Err(at(bad_vlq, 1, 0)));
    assert_eq!(with_mappings("AAAA,AA A"), Err(at(bad_vlq, 0, 1)));
    assert_eq!(with_mappings("ggggggggA"), Err(at(bad_vlq, 0, 0)));
    assert_eq!(with_mappings("AAAé"), Err(at(bad_vlq, 0, 0)));
}

#[test]
fn segments_of_two_three_six_or_no_fields_are_refused() {
    assert_eq!(with_mappings("AA"), Err(at(bad_segment, 0, 0)));
    assert_eq!(with_mappings("AAAA,AAA"), Err(at(bad_segment, 0, 1)));
    assert_eq!(with_mappings("AAAAAA"), Err(at(bad_segment, 0, 0)));
    assert_eq!(with_mappings(",AAAA"), Err(at(bad_segment, 0, 0)));
    assert_eq!(with_mappings("AAAA,,AAAA"), Err(at(bad_segment, 0, 1)));
    assert_eq!(with_mappings("AAAA,"), Err(at(bad_segment, 0, 1)));
    assert_eq!(with_mappings("AAAA,;"), Err(at(bad_segment, 0, 1)));
}

#[test]
fn values_that_run_below_zero_are_refused() {
    assert_eq!(with_mappings("D"), Err(at(out_of_range, 0, 0)));
    assert_eq!(with_mappings("AADA"), Err(at(out_of_range, 0, 0)));
    assert_eq!(with_mappings("AAAD"), Err(at(out_of_range, 0, 0)));
    // The source index runs on across lines: 0, then -1.
    assert_eq!(with_mappings("AAAA;ADAA"), Err(at(out_of_range, 1, 0)));
    // Two maximal steps up pass u32 for the original line.
    assert_eq!(
        with_mappings("AA+/////DA,AA+/////DA,AA+/////DA"),
        Err(at(out_of_range, 0, 2))
    );
}

#[test]
fn indexes_past_sources_or_names_are_refused() {
    assert_eq!(with_mappings("ACAA"), Err(at(index_out_of_range, 0, 0)));
    assert_eq!(with_mappings("AAAAA"), Err(at(index_out_of_range, 0, 0)));
    let ignore = json!({"version": 3, "sources": ["a"], "ignoreList": [1], "mappings": ""});
    assert_eq!(
        SourceMap::parse(&serde_json::to_vec(&ignore).unwrap()),
        Err(SourceMapError::BadIgnoreList)
    );
}

#[test]
fn a_huge_mappings_string_is_refused_by_size_count_or_lines() {
    let mut huge = br#"{"version":3,"sources":["a"],"mappings":""#.to_vec();
    huge.resize(MAX_MAP_BYTES + 1, b'A');
    assert_eq!(SourceMap::parse(&huge), Err(SourceMapError::TooLarge));

    let many = "A,".repeat(MAX_MAPPINGS) + "A";
    assert_eq!(with_mappings(&many), Err(SourceMapError::TooManyMappings));
    assert_eq!(
        with_mappings(&"A,".repeat(MAX_MAPPINGS - 1)).map(|_| ()),
        Err(at(bad_segment, 0, MAX_MAPPINGS as u32 - 1)),
        "a trailing comma is still a bad segment below the cap"
    );
    assert!(with_mappings(&("A,".repeat(MAX_MAPPINGS - 1) + "A")).is_ok());

    let lines = ";".repeat(MAX_LINES);
    assert_eq!(with_mappings(&lines), Err(SourceMapError::TooManyLines));
}

#[test]
fn truncated_mistyped_and_foreign_json_is_not_a_map() {
    let good = r#"{"version":3,"sources":["a.js"],"mappings":"AAAA"}"#;
    for cut in 0..good.len() - 1 {
        let part = good.get(..cut).unwrap();
        assert_eq!(
            SourceMap::parse(part.as_bytes()),
            Err(SourceMapError::NotSourceMap),
            "{part}"
        );
    }
    for text in [
        "[]",
        "null",
        r#"{"version":3,"sources":"a.js","mappings":"AAAA"}"#,
        r#"{"version":3,"mappings":"AAAA"}"#,
        r#"{"version":3,"sources":[]}"#,
        r#"{"version":3,"sources":[1],"mappings":""}"#,
        r#"{"version":3,"sources":[],"names":[null],"mappings":""}"#,
        r#"{"version":"3","sources":[],"mappings":""}"#,
    ] {
        assert_eq!(
            SourceMap::parse(text.as_bytes()),
            Err(SourceMapError::NotSourceMap),
            "{text}"
        );
    }
    assert_eq!(
        SourceMap::parse(b"\xff\xfe{}"),
        Err(SourceMapError::NotSourceMap)
    );
    let deep = "[".repeat(10_000);
    let nested = format!(r#"{{"version":3,"sources":[],"mappings":"","x":{deep}}}"#);
    assert_eq!(
        SourceMap::parse(nested.as_bytes()),
        Err(SourceMapError::NotSourceMap)
    );
    for version in ["2", "4", "3.5", "null"] {
        let text = format!(r#"{{"version":{version},"sources":[],"mappings":""}}"#);
        let error = SourceMap::parse(text.as_bytes()).unwrap_err();
        assert!(
            matches!(
                error,
                SourceMapError::Version | SourceMapError::NotSourceMap
            ),
            "{version}: {error:?}"
        );
    }
    let missing = r#"{"sources":[],"mappings":""}"#;
    assert_eq!(
        SourceMap::parse(missing.as_bytes()),
        Err(SourceMapError::Version)
    );
}

#[test]
fn lists_over_their_caps_are_refused_while_reading() {
    let sources = vec![json!(null); MAX_SOURCES + 1];
    let json = json!({"version": 3, "sources": sources, "mappings": ""});
    assert_eq!(
        SourceMap::parse(&serde_json::to_vec(&json).unwrap()),
        Err(SourceMapError::TooManyEntries)
    );
}

#[test]
fn bad_debug_ids_in_a_map_are_refused() {
    for id in ["", "not-a-uuid", "{85314830-023f-4cf1-a267-535f4e37bb17}"] {
        let json = json!({"version": 3, "sources": [], "mappings": "", "debugId": id});
        assert_eq!(
            SourceMap::parse(&serde_json::to_vec(&json).unwrap()),
            Err(SourceMapError::BadDebugId),
            "{id}"
        );
    }
}

fn index(sections: serde_json::Value) -> Result<SourceMap, SourceMapError> {
    let json = json!({"version": 3, "sections": sections});
    SourceMap::parse(&serde_json::to_vec(&json).unwrap())
}

fn section(line: u32, column: u32, mappings: &str) -> serde_json::Value {
    json!({"offset": {"line": line, "column": column},
           "map": {"version": 3, "sources": ["a.js"], "mappings": mappings}})
}

#[test]
fn index_maps_with_overlapping_or_unsorted_sections_are_refused() {
    // The first section maps columns 0 and 5 of line 0; the second starts
    // at column 3, inside it.
    assert_eq!(
        index(json!([section(0, 0, "AAAA,KAAA"), section(0, 3, "AAAA")])),
        Err(SourceMapError::OverlappingSections { section: 1 })
    );
    assert_eq!(
        index(json!([section(5, 0, "AAAA"), section(1, 0, "AAAA")])),
        Err(SourceMapError::OverlappingSections { section: 1 })
    );
    assert_eq!(
        index(json!([section(0, 0, "AAAA"), section(0, 0, "AAAA")])),
        Err(SourceMapError::OverlappingSections { section: 1 })
    );
    assert!(index(json!([section(0, 0, "AAAA,KAAA"), section(0, 6, "AAAA")])).is_ok());
}

#[test]
fn index_sections_with_urls_nesting_or_no_map_are_refused() {
    let url = json!([{"offset": {"line": 0, "column": 0}, "url": "a.js.map"}]);
    assert_eq!(index(url), Err(SourceMapError::BadSection { section: 0 }));
    let nested = json!([section(0, 0, "AAAA"),
        {"offset": {"line": 1, "column": 0},
         "map": {"version": 3, "sections": [section(0, 0, "AAAA")]}}]);
    assert_eq!(
        index(nested),
        Err(SourceMapError::BadSection { section: 1 })
    );
    let bare = json!([{"offset": {"line": 0, "column": 0}}]);
    assert_eq!(index(bare), Err(SourceMapError::BadSection { section: 0 }));
    let past = json!([section(0, u32::MAX - 1, "CAAA")]);
    assert_eq!(
        index(past),
        Err(SourceMapError::ValueOutOfRange {
            line: 0,
            segment: 0
        })
    );
    let far = json!([section(MAX_LINES as u32, 0, "AAAA")]);
    assert_eq!(index(far), Err(SourceMapError::TooManyLines));
}

#[test]
fn hostile_debug_meta_yields_at_most_the_capped_images() {
    assert!(DebugImages::from_payload(b"not json").is_empty());
    assert!(DebugImages::from_payload(br#"{"debug_meta":{"images":7}}"#).is_empty());
    let image = json!({"type": "sourcemap", "code_file": "a.js",
                       "debug_id": "85314830-023f-4cf1-a267-535f4e37bb17"});
    let wrong = json!({"type": "sourcemap", "code_file": 7, "debug_id": "x"});
    let long = json!({"type": "sourcemap", "code_file": "x".repeat(2000),
                      "debug_id": "85314830-023f-4cf1-a267-535f4e37bb17"});
    let mut images = vec![wrong, long];
    images.extend(std::iter::repeat_n(image, 1000));
    let payload = json!({"debug_meta": {"images": images}});
    let read = DebugImages::from_payload(&serde_json::to_vec(&payload).unwrap());
    assert_eq!(read.images().len(), MAX_IMAGES);
}

#[test]
fn a_huge_minified_file_is_searched_only_at_its_tail() {
    let mut file = vec![b'x'; 16 * 1024 * 1024];
    file.extend_from_slice(b"\n//# debugId=85314830-023f-4cf1-a267-535f4e37bb17");
    assert!(debug_id_from_minified(&file).is_some());
    assert_eq!(debug_id_from_minified(&[b'\n'; 1000]), None);
    assert_eq!(debug_id_from_minified(b"//# debugId="), None);
    assert_eq!(debug_id_from_minified(b"\xff\xfe//# debugId=\xff"), None);
}
