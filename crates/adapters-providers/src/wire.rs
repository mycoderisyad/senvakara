//! Parsing rules every provider shares: JSON into our own types that
//! ignore unknown fields and tolerate missing or oddly typed optional ones,
//! the shape an id must have before it goes into a path, and query values.

use crate::Error;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// Parses a 2xx body, or says it is not the JSON expected.
pub(crate) fn json<T: DeserializeOwned>(status: u16, body: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(body)
        .map_err(|_| Error::unreadable(status, "the response is not the JSON this app expects"))
}

/// Refuses an id or name unless it is 1 to 128 characters of ASCII letters,
/// digits, `-`, `_` and `.`, so it can go into a path or query as it is.
pub(crate) fn check_id(what: &str, text: &str) -> Result<(), Error> {
    let ok = !text.is_empty()
        && text.len() <= 128
        && text != "."
        && text != ".."
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "The {what} has characters this app does not send. Check the {what}."
        )))
    }
}

/// `text` percent-encoded for a query value: everything but ASCII letters,
/// digits and `-_.~` is encoded.
pub(crate) fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A whole number given as a number or as a string of digits; anything else
/// is treated as absent. Use with `#[serde(default)]`.
pub(crate) fn lenient_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    Ok(match Option::<Value>::deserialize(d)? {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value as i64)),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    })
}

/// A number given as a number or a string; anything else is absent.
pub(crate) fn lenient_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    Ok(match Option::<Value>::deserialize(d)? {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    })
}

/// A flag given as a boolean or as `"true"`/`"false"`; anything else is
/// absent.
pub(crate) fn lenient_bool<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    Ok(match Option::<Value>::deserialize(d)? {
        Some(Value::Bool(flag)) => Some(flag),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    })
}

/// Text given as a string or a number; anything else is absent.
pub(crate) fn lenient_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Option::<Value>::deserialize(d)? {
        Some(Value::String(text)) => Some(text),
        Some(Value::Number(number)) => Some(number.to_string()),
        _ => None,
    })
}

/// A status code as `u16`, when it is one.
pub(crate) fn status_code(value: Option<i64>) -> Option<u16> {
    value
        .and_then(|code| u16::try_from(code).ok())
        .filter(|code| (100..=599).contains(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Sample {
        #[serde(default, deserialize_with = "lenient_i64")]
        n: Option<i64>,
        #[serde(default, deserialize_with = "lenient_bool")]
        b: Option<bool>,
        #[serde(default, deserialize_with = "lenient_string")]
        s: Option<String>,
    }

    #[test]
    fn numbers_flags_and_text_are_read_whether_typed_or_quoted() {
        let typed: Sample = serde_json::from_str(r#"{"n":5,"b":true,"s":"x"}"#).unwrap();
        let quoted: Sample =
            serde_json::from_str(r#"{"n":"5","b":"true","s":7,"other":1}"#).unwrap();
        assert_eq!((typed.n, typed.b), (Some(5), Some(true)));
        assert_eq!((quoted.n, quoted.b), (Some(5), Some(true)));
        assert_eq!(quoted.s.as_deref(), Some("7"));
        let missing: Sample = serde_json::from_str(r#"{"n":null,"b":[]}"#).unwrap();
        assert_eq!((missing.n, missing.b, missing.s), (None, None, None));
    }

    #[test]
    fn ids_are_plain_and_query_values_are_encoded() {
        assert!(check_id("project", "prj_12.ab-C").is_ok());
        for bad in ["", "..", "a/b", "a b", "a?b", "a%2F", &"a".repeat(129)] {
            assert!(check_id("project", bad).is_err(), "{bad:?}");
        }
        assert_eq!(encode("a b/c&d='é'"), "a%20b%2Fc%26d%3D%27%C3%A9%27");
    }

    #[test]
    fn only_real_status_codes_are_kept() {
        assert_eq!(status_code(Some(404)), Some(404));
        assert_eq!(status_code(Some(0)), None);
        assert_eq!(status_code(Some(70000)), None);
    }
}
