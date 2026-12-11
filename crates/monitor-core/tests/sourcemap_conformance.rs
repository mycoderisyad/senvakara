//! Conformance on maps and ids taken verbatim from the specifications and
//! documentation, not built by this crate's own tests.
//!
//! - `mozilla-readme-example.json`: the map of the `mozilla/source-map`
//!   README (BSD-3-Clause, Copyright Mozilla Foundation and contributors),
//!   values verbatim, the JavaScript object's keys quoted to make it JSON,
//!   with the lookup result the README documents.
//! - `ecma426-example.json` and `ecma426-index-example.json`: the examples
//!   of ECMA-426 §9 and §10, verbatim. Both decode, by the spec's own
//!   `VLQSignedValue`, to an original column or source index below zero
//!   (`B` is -2^31, not -0), which the spec makes an optional error. They
//!   are refused here at exactly that segment.
//! - The `debug_meta` image of the Sentry developer documentation and the
//!   comment line of the TC39 debug-id proposal.

use std::path::PathBuf;

use senvakara_monitor_core::envelope::Frame;
use senvakara_monitor_core::sourcemap::{
    debug_id_from_minified, DebugId, DebugImages, SourceMap, SourceMapError,
};
use serde_json::json;

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sourcemap")
        .join(name);
    std::fs::read(path).unwrap()
}

#[test]
fn the_mozilla_readme_map_gives_the_documented_position() {
    let map = SourceMap::parse(&fixture("mozilla-readme-example.json")).unwrap();
    assert_eq!(
        map.sources(),
        &[
            Some("http://example.com/www/js/one.js".to_owned()),
            Some("http://example.com/www/js/two.js".to_owned()),
        ]
    );
    assert_eq!(map.file(), Some("min.js"));
    // README: originalPositionFor({ line: 2, column: 28 }) is
    // { source: 'http://example.com/www/js/two.js', line: 2, column: 10,
    // name: 'n' }, with lines from 1 and columns from 0.
    let token = map.lookup(1, 28).unwrap();
    assert_eq!(token.source, Some("http://example.com/www/js/two.js"));
    assert_eq!((token.line + 1, token.column), (2, 10));
    assert_eq!(token.name, Some("n"));
}

#[test]
fn the_ecma426_example_is_refused_where_the_spec_reports_an_optional_error() {
    // "A,AAAB;;ABCDE": the second segment's original column is 0 + (-2^31).
    assert_eq!(
        SourceMap::parse(&fixture("ecma426-example.json")),
        Err(SourceMapError::ValueOutOfRange {
            line: 0,
            segment: 1
        })
    );
}

#[test]
fn the_ecma426_index_example_is_refused_in_its_first_section_at_line_two() {
    // Section 0, "AAAA,E;;ABCDE": the source index of line 2 becomes -2^31.
    assert_eq!(
        SourceMap::parse(&fixture("ecma426-index-example.json")),
        Err(SourceMapError::ValueOutOfRange {
            line: 2,
            segment: 0
        })
    );
}

#[test]
fn the_documented_debug_meta_image_matches_a_frame_by_abs_path() {
    // Sentry developer documentation, "Debug Meta Interface", verbatim.
    let meta = json!({"images": [{
        "type": "sourcemap",
        "code_file": "https://example.com/static/js/main.js",
        "debug_id": "395835f4-03e0-4436-80d3-136f0749a893"
    }]});
    let images = DebugImages::from_debug_meta(Some(&meta));
    let frame = Frame {
        filename: Some("/static/js/main.js".to_owned()),
        abs_path: Some("https://example.com/static/js/main.js".to_owned()),
        module: None,
        function: None,
        lineno: Some(1),
        colno: Some(1),
        in_app: None,
        context_line: None,
        pre_context: Vec::new(),
        post_context: Vec::new(),
        vars: None,
        original: None,
    };
    assert_eq!(
        images.for_frame(&frame),
        DebugId::parse("395835f4-03e0-4436-80d3-136f0749a893")
    );
}

#[test]
fn the_proposal_comment_line_carries_its_id() {
    // TC39 debug-id proposal, the line and its placement above the
    // sourceMappingURL comment, verbatim.
    let file = b"x();\n//# debugId=85314830-023f-4cf1-a267-535f4e37bb17\n//# sourceMappingURL=app.min.js.map\n";
    assert_eq!(
        debug_id_from_minified(file).map(|id| id.to_string()),
        Some("85314830-023f-4cf1-a267-535f4e37bb17".to_owned())
    );
}
