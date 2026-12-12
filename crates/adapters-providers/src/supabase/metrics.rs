//! The Prometheus text format the metrics endpoint answers with, read
//! into samples. Comment lines (`# HELP`, `# TYPE`) are skipped and a
//! malformed line is dropped, never an error.

use super::Sample;
use crate::text::one_line;

/// Samples kept at most from one answer.
const MAX_SAMPLES: usize = 20_000;

pub(super) fn parse(text: &str) -> Vec<Sample> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(parse_line)
        .take(MAX_SAMPLES)
        .collect()
}

/// `name{label="value",...} value [timestamp]` or `name value [timestamp]`.
fn parse_line(line: &str) -> Option<Sample> {
    let name_end = line
        .find(|c: char| c == '{' || c.is_whitespace())
        .unwrap_or(line.len());
    let name = &line[..name_end];
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':')
    {
        return None;
    }
    let mut rest = &line[name_end..];
    let mut labels = Vec::new();
    if let Some(inner) = rest.strip_prefix('{') {
        let (parsed, after) = parse_labels(inner)?;
        labels = parsed;
        rest = after;
    }
    let value = rest.split_whitespace().next()?.parse::<f64>().ok()?;
    Some(Sample {
        name: name.to_owned(),
        labels,
        value,
    })
}

/// The labels up to the closing `}` and the text after it.
fn parse_labels(mut text: &str) -> Option<(Vec<(String, String)>, &str)> {
    let mut labels = Vec::new();
    loop {
        text = text.trim_start_matches([' ', ',']);
        if let Some(after) = text.strip_prefix('}') {
            return Some((labels, after));
        }
        let (key, rest) = text.split_once('=')?;
        let rest = rest.strip_prefix('"')?;
        let mut value = String::new();
        let mut chars = rest.char_indices();
        let end = loop {
            match chars.next()? {
                (at, '"') => break at,
                (_, '\\') => match chars.next()?.1 {
                    'n' => value.push('\n'),
                    other => value.push(other),
                },
                (_, other) => value.push(other),
            }
        };
        labels.push((one_line(key.trim()), one_line(&value)));
        text = &rest[end + 1..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prometheus_text_becomes_samples() {
        let text = "# HELP x y\n# TYPE node_load1 gauge\nnode_load1{service_type=\"db\",host=\"a\\\"b\"} 0.42\nup 1 1700000000000\nbad line\nnan_metric NaN\n";
        let samples = parse(text);
        assert_eq!(samples.len(), 3);
        assert_eq!(samples[0].name, "node_load1");
        assert_eq!(
            samples[0].labels,
            [
                ("service_type".into(), "db".into()),
                ("host".into(), "a\"b".into())
            ]
        );
        assert_eq!(samples[0].value, 0.42);
        assert_eq!((samples[1].name.as_str(), samples[1].value), ("up", 1.0));
        assert!(samples[2].value.is_nan());
    }

    #[test]
    fn broken_label_sets_are_dropped() {
        assert!(parse("m{a=\"x} 1\nm{a=x} 1\nm{a=\"x\" 1").is_empty());
    }
}
