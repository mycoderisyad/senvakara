//! Accepted status codes and body matches of HTTP checks (pure).
//!
//! JSON path grammar (an own small subset, not JSONPath): an optional `$`,
//! then steps; a step is `.key` or `[index]`; a key is 1 to 64 of
//! `A-Z a-z 0-9 - _`, an index is 0 to 9,999,999. A path may start with a
//! key without the dot (`data.items[0].id`). At most 32 steps.

use regex::{Regex, RegexBuilder};
use senvakara_monitor_core::protocol::BodyMatch;
use serde_json::Value;

/// Longest text or regular expression of a body match, in bytes.
pub(crate) const MAX_PATTERN_BYTES: usize = 256;
/// Compiled size and lazy-DFA cache of one body regex. A regex is compiled
/// for each run and dropped after it, so only the running checks hold one.
const REGEX_SIZE_LIMIT: usize = 256 * 1024;
const REGEX_NEST_LIMIT: u32 = 32;
const MAX_STEPS: usize = 32;
const MAX_KEY: usize = 64;

/// One step of a JSON path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Key(String),
    Index(usize),
}

/// Whether `status` is in one of the `accepted` codes or ranges.
pub(crate) fn accepts(accepted: &[String], status: u16) -> bool {
    accepted
        .iter()
        .filter_map(|entry| range(entry))
        .any(|(low, high)| (low..=high).contains(&status))
}

/// Why the list of accepted codes is wrong, if it is.
pub(crate) fn accepted_problem(accepted: &[String]) -> Option<String> {
    if accepted.is_empty() || accepted.len() > 20 {
        return Some("list 1 to 20 accepted status codes".to_owned());
    }
    accepted
        .iter()
        .find(|entry| range(entry).is_none())
        .map(|entry| {
            format!(
                "{:?} is not a status code from 100 to 599 or a range such as 200-299",
                cut(entry)
            )
        })
}

/// `"200"` or `"200-299"` as an inclusive range of codes from 100 to 599.
fn range(entry: &str) -> Option<(u16, u16)> {
    let code = |text: &str| {
        let text = text.trim();
        (text.len() == 3 && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<u16>().ok())
            .flatten()
            .filter(|code| (100..=599).contains(code))
    };
    match entry.split_once('-') {
        Some((low, high)) => {
            let (low, high) = (code(low)?, code(high)?);
            (low <= high).then_some((low, high))
        }
        None => code(entry).map(|code| (code, code)),
    }
}

/// Why a body match cannot be used, if it cannot.
pub(crate) fn match_problem(body: &BodyMatch) -> Option<String> {
    match body {
        BodyMatch::Text { text } if text.is_empty() || text.len() > MAX_PATTERN_BYTES => Some(
            format!("the text to find must be 1 to {MAX_PATTERN_BYTES} bytes"),
        ),
        BodyMatch::Regex { pattern } => compile(pattern).err(),
        BodyMatch::Json { path, .. } => json_path(path).err(),
        BodyMatch::Text { .. } => None,
    }
}

/// Compiles a body regex under the size limits.
pub(crate) fn compile(pattern: &str) -> Result<Regex, String> {
    if pattern.is_empty() || pattern.len() > MAX_PATTERN_BYTES {
        return Err(format!(
            "the regular expression must be 1 to {MAX_PATTERN_BYTES} bytes"
        ));
    }
    RegexBuilder::new(pattern)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_SIZE_LIMIT)
        .nest_limit(REGEX_NEST_LIMIT)
        .build()
        .map_err(|_| "the regular expression is not valid or too large".to_owned())
}

/// The steps of a JSON path, or why it is not one.
pub(crate) fn json_path(path: &str) -> Result<Vec<Step>, String> {
    let bad = || {
        format!(
            "{:?} is not a JSON path such as $.data.items[0].id",
            cut(path)
        )
    };
    let mut rest = path.strip_prefix('$').unwrap_or(path);
    let mut steps = Vec::new();
    let mut first = !path.starts_with('$');
    while !rest.is_empty() {
        if steps.len() == MAX_STEPS {
            return Err(format!("a JSON path has at most {MAX_STEPS} steps"));
        }
        if let Some(after) = rest.strip_prefix('[') {
            let (digits, after) = after.split_once(']').ok_or_else(bad)?;
            let valid = !digits.is_empty()
                && digits.len() <= 7
                && digits.bytes().all(|b| b.is_ascii_digit());
            let index = digits.parse().ok().filter(|_| valid).ok_or_else(bad)?;
            steps.push(Step::Index(index));
            rest = after;
        } else {
            let after = match rest.strip_prefix('.') {
                Some(after) => after,
                None if first => rest,
                None => return Err(bad()),
            };
            let end = after.find(['.', '[']).unwrap_or(after.len());
            let key = &after[..end];
            let valid = !key.is_empty()
                && key.len() <= MAX_KEY
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
            if !valid {
                return Err(bad());
            }
            steps.push(Step::Key(key.to_owned()));
            rest = &after[end..];
        }
        first = false;
    }
    if steps.is_empty() {
        return Err(bad());
    }
    Ok(steps)
}

/// Whether `body` (the bytes read, perhaps cut at the read cap) satisfies
/// the match; the error is the reason shown when it does not.
pub(crate) fn check(matcher: &BodyMatch, body: &[u8]) -> Result<(), String> {
    match matcher {
        BodyMatch::Text { text } => {
            let found = body
                .windows(text.len().max(1))
                .any(|window| window == text.as_bytes());
            found
                .then_some(())
                .ok_or_else(|| "the body does not contain the expected text".to_owned())
        }
        BodyMatch::Regex { pattern } => {
            let regex = compile(pattern)?;
            let text = String::from_utf8_lossy(body);
            regex
                .is_match(&text)
                .then_some(())
                .ok_or_else(|| "the body does not match the regular expression".to_owned())
        }
        BodyMatch::Json { path, equals } => {
            let steps = json_path(path)?;
            let value: Value = serde_json::from_slice(body)
                .map_err(|_| "the body is not JSON (or longer than the read cap)".to_owned())?;
            let found = lookup(&value, &steps);
            let ok = match (found, equals) {
                (Some(found), Some(expected)) => found == expected,
                (Some(found), None) => !matches!(found, Value::Null | Value::Bool(false)),
                (None, _) => false,
            };
            ok.then_some(()).ok_or_else(|| match equals {
                Some(_) => "the JSON value at the path is not the expected one".to_owned(),
                None => "the JSON path is missing, null or false".to_owned(),
            })
        }
    }
}

fn lookup<'a>(value: &'a Value, steps: &[Step]) -> Option<&'a Value> {
    steps.iter().try_fold(value, |value, step| match step {
        Step::Key(key) => value.get(key.as_str()),
        Step::Index(index) => value.get(*index),
    })
}

/// At most 64 bytes of user text, cut at a character boundary, for a
/// message.
fn cut(text: &str) -> &str {
    let mut end = text.len().min(64);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn list(entries: &[&str]) -> Vec<String> {
        entries.iter().map(|e| (*e).to_owned()).collect()
    }

    #[test]
    fn status_codes_and_ranges_are_accepted_as_listed() {
        let accepted = list(&["200-299", "301", " 418 "]);
        assert!(accepted_problem(&accepted).is_none());
        for (status, expected) in [(200, true), (299, true), (300, false), (301, true)] {
            assert_eq!(accepts(&accepted, status), expected, "{status}");
        }
        assert!(accepts(&accepted, 418));
        for bad in ["2xx", "99", "600", "300-200", "", "2000"] {
            assert!(accepted_problem(&list(&[bad])).is_some(), "{bad}");
        }
        assert!(accepted_problem(&[]).is_some());
    }

    #[test]
    fn json_paths_follow_the_small_grammar() {
        assert_eq!(
            json_path("$.data.items[2].id").unwrap(),
            vec![
                Step::Key("data".into()),
                Step::Key("items".into()),
                Step::Index(2),
                Step::Key("id".into())
            ]
        );
        assert_eq!(
            json_path("status").unwrap(),
            vec![Step::Key("status".into())]
        );
        assert_eq!(json_path("$[0]").unwrap(), vec![Step::Index(0)]);
        for bad in [
            "",
            "$",
            "$.",
            "a..b",
            "$.a[",
            "$.a[x]",
            "$.a b",
            "a[99999999]",
            "$a",
        ] {
            assert!(json_path(bad).is_err(), "{bad}");
        }
        assert!(json_path(&".a".repeat(33)).is_err());
    }

    #[test]
    fn a_body_matches_by_text_regex_and_json_path() {
        let body = br#"{"status":"ok","checks":[{"db":true},{"cache":false}],"n":3}"#;
        let text = BodyMatch::Text {
            text: "\"ok\"".into(),
        };
        assert!(check(&text, body).is_ok());
        let missing = BodyMatch::Text {
            text: "degraded".into(),
        };
        assert!(check(&missing, body).is_err());
        let regex = BodyMatch::Regex {
            pattern: r#""n":\d+"#.into(),
        };
        assert!(check(&regex, body).is_ok());
        let present = |path: &str| BodyMatch::Json {
            path: path.into(),
            equals: None,
        };
        assert!(check(&present("$.checks[0].db"), body).is_ok());
        assert!(check(&present("$.checks[1].cache"), body).is_err(), "false");
        assert!(check(&present("$.checks[5]"), body).is_err());
        let equals = BodyMatch::Json {
            path: "n".into(),
            equals: Some(json!(3)),
        };
        assert!(check(&equals, body).is_ok());
        assert!(check(&equals, b"{\"n\":4}").is_err());
        assert!(check(&equals, b"not json").is_err());
    }

    #[test]
    fn oversized_or_broken_patterns_are_refused_before_use() {
        let long = BodyMatch::Regex {
            pattern: "a".repeat(MAX_PATTERN_BYTES + 1),
        };
        assert!(match_problem(&long).is_some());
        let broken = BodyMatch::Regex {
            pattern: "(unclosed".into(),
        };
        assert!(match_problem(&broken).is_some());
        let huge = BodyMatch::Regex {
            pattern: r"\w{200}\w{200}".into(),
        };
        assert!(match_problem(&huge).is_some(), "over the size limit");
    }
}
