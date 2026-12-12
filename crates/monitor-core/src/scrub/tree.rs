//! Scrubbing of free-form JSON trees: extra, contexts, user data, request
//! body, breadcrumb data and frame variables.

use serde_json::{Map, Value};

use super::{is_address_key, is_sensitive_key, scrub_text, FILTERED};

/// Deepest level visited. Trees reach scrubbing already capped at six levels
/// (`envelope::event`); this guard keeps a hand-built value from recursing
/// without end.
const MAX_DEPTH: usize = 32;

/// Scrubs every value of `map` in place.
pub(super) fn scrub_map(map: &mut Map<String, Value>) {
    scrub_entries(map, 0);
}

/// Scrubs `value` in place: values under sensitive or address keys become
/// `[Filtered]`, strings are scrubbed by shape.
pub(super) fn scrub_value(value: &mut Value) {
    scrub_at(value, 0);
}

fn scrub_at(value: &mut Value, depth: usize) {
    if depth >= MAX_DEPTH {
        *value = Value::String(FILTERED.to_owned());
        return;
    }
    match value {
        Value::String(text) => *text = scrub_text(text),
        Value::Array(items) => {
            for item in items {
                scrub_at(item, depth + 1);
            }
        }
        Value::Object(map) => scrub_entries(map, depth + 1),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn scrub_entries(map: &mut Map<String, Value>, depth: usize) {
    for (key, item) in map.iter_mut() {
        if (is_sensitive_key(key) || is_address_key(key)) && !item.is_null() {
            *item = Value::String(FILTERED.to_owned());
        } else {
            scrub_at(item, depth);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn nested_secrets_and_addresses_are_filtered_and_the_rest_kept() {
        let mut value = json!({
            "form": {"password": "hunter2", "name": "Ada", "list": [{"token": 5}]},
            "client": {"ip": "198.51.100.4"},
            "note": "see api_key=abc123",
            "empty_secret": null
        });
        scrub_value(&mut value);
        assert_eq!(
            value,
            json!({
                "form": {"password": "[Filtered]", "name": "Ada", "list": [{"token": "[Filtered]"}]},
                "client": {"ip": "[Filtered]"},
                "note": "see api_key=[Filtered]",
                "empty_secret": null
            })
        );
    }
}
