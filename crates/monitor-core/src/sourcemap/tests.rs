use super::mappings::Segment;
use super::*;

fn map(json: &str) -> SourceMap {
    SourceMap::parse(json.as_bytes()).unwrap()
}

/// `a.js` with three segments on line 0, an empty line 1 and a one-field
/// segment on line 2: (0 -> 0:0), (4 -> 0:4), (9 -> 1:0 named `x`).
const SMALL: &str = r#"{"version":3,"sources":["a.js"],"names":["x"],
    "sourcesContent":["one\ntwo\r\nthree"],"mappings":"AAAA,IAAI,KACJA;;A"}"#;

#[test]
fn a_decoded_segment_costs_twenty_bytes() {
    assert_eq!(std::mem::size_of::<Segment>(), 20);
}

#[test]
fn a_column_between_segments_takes_the_one_before_it_on_its_line() {
    let small = map(SMALL);
    let at = |line, column| {
        small
            .lookup(line, column)
            .map(|t| (t.line, t.column, t.name))
    };
    assert_eq!(at(0, 0), Some((0, 0, None)));
    assert_eq!(at(0, 3), Some((0, 0, None)));
    assert_eq!(at(0, 4), Some((0, 4, None)));
    assert_eq!(at(0, 8), Some((0, 4, None)));
    assert_eq!(at(0, 9), Some((1, 0, Some("x"))));
    assert_eq!(at(0, 100_000), Some((1, 0, Some("x"))));
}

#[test]
fn empty_lines_unmapped_segments_and_lines_past_the_end_find_nothing() {
    let small = map(SMALL);
    assert_eq!(small.lookup(1, 0), None);
    assert_eq!(small.lookup(2, 5), None);
    assert_eq!(small.lookup(3, 0), None);
    assert_eq!(small.lookup(u32::MAX, u32::MAX), None);
}

#[test]
fn a_position_before_the_first_segment_of_its_line_finds_nothing() {
    let late = map(r#"{"version":3,"sources":["a.js"],"mappings":"AAAA;IAAA"}"#);
    assert_eq!(late.lookup(1, 3), None);
    assert!(late.lookup(1, 4).is_some());
}

#[test]
fn segments_out_of_column_order_are_sorted() {
    let unsorted = map(r#"{"version":3,"sources":["a.js"],"mappings":"IAAI,JAAJ"}"#);
    assert_eq!(unsorted.lookup(0, 2).map(|t| t.column), Some(0));
    assert_eq!(unsorted.lookup(0, 5).map(|t| t.column), Some(4));
}

#[test]
fn context_lines_come_from_sources_content_without_carriage_returns() {
    let small = map(SMALL);
    let context = small.source_context(0, 1).unwrap();
    assert_eq!(context.pre, vec!["one".to_owned()]);
    assert_eq!(context.line, "two");
    assert_eq!(context.post, vec!["three".to_owned()]);
    assert_eq!(small.source_context(0, 3), None);
    assert_eq!(small.source_context(1, 0), None);
}

#[test]
fn a_long_context_line_is_cut_on_a_character_boundary() {
    let line = "é".repeat(MAX_CONTEXT_LINE);
    let json = format!(
        r#"{{"version":3,"sources":["a.js"],"sourcesContent":["{line}"],"mappings":"AAAA"}}"#
    );
    let context = map(&json).source_context(0, 0).unwrap();
    assert!(context.line.len() <= MAX_CONTEXT_LINE);
    assert!(context.line.chars().all(|c| c == 'é'));
}

#[test]
fn source_root_is_joined_unless_the_source_is_an_absolute_url() {
    let rooted = map(
        r#"{"version":3,"sourceRoot":"src","sources":["a.js","webpack://app/b.js",null],
        "mappings":""}"#,
    );
    assert_eq!(
        rooted.sources(),
        &[
            Some("src/a.js".to_owned()),
            Some("webpack://app/b.js".to_owned()),
            None
        ]
    );
}

#[test]
fn the_ignore_list_falls_back_to_the_google_key() {
    let google =
        map(r#"{"version":3,"sources":["a","b"],"x_google_ignoreList":[1],"mappings":""}"#);
    assert!(!google.is_ignored(0));
    assert!(google.is_ignored(1));
    let both = map(
        r#"{"version":3,"sources":["a","b"],"ignoreList":[0],"x_google_ignoreList":[1],
        "mappings":""}"#,
    );
    assert!(both.is_ignored(0));
    assert!(!both.is_ignored(1));
}

#[test]
fn index_sections_move_lines_and_only_their_first_line_moves_columns() {
    let index = map(r#"{"version":3,"sections":[
        {"offset":{"line":0,"column":0},"map":{"version":3,"sources":["a.js"],"mappings":"AAAA"}},
        {"offset":{"line":1,"column":10},
         "map":{"version":3,"sources":["b.js"],"names":["n"],"mappings":"AAAAA;AACA"}}]}"#);
    let source = |line, column| index.lookup(line, column).and_then(|t| t.source);
    assert_eq!(source(0, 5), Some("a.js"));
    assert_eq!(source(1, 9), None);
    assert_eq!(index.lookup(1, 10).and_then(|t| t.name), Some("n"));
    assert_eq!(
        index.lookup(2, 0).map(|t| (t.source, t.line)),
        Some((Some("b.js"), 1))
    );
    assert_eq!(index.segment_count(), 3);
}

#[test]
fn the_debug_id_comes_from_either_key_and_both_must_agree() {
    let id = "85314830-023f-4cf1-a267-535f4e37bb17";
    for key in ["debugId", "debug_id"] {
        let json = format!(r#"{{"version":3,"sources":[],"mappings":"","{key}":"{id}"}}"#);
        assert_eq!(
            map(&json).debug_id().map(|d| d.to_string()),
            Some(id.to_owned())
        );
    }
    let upper = id.to_ascii_uppercase();
    let same = format!(
        r#"{{"version":3,"sources":[],"mappings":"","debugId":"{id}","debug_id":"{upper}"}}"#
    );
    assert!(map(&same).debug_id().is_some());
    let other = format!(
        r#"{{"version":3,"sources":[],"mappings":"","debugId":"{id}",
        "debug_id":"00000000-0000-0000-0000-000000000000"}}"#
    );
    assert_eq!(
        SourceMap::parse(other.as_bytes()),
        Err(SourceMapError::ConflictingDebugIds)
    );
}
