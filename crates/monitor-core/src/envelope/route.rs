//! The request line and the three authentication forms of intake.
//!
//! Path: `/api/{project_id}/envelope` with or without a trailing slash, and
//! nothing else (ADR-047). Keys: `sentry_key` in `X-Sentry-Auth`, in the query
//! string, or as the user part of the `dsn` in the envelope header; any one
//! is enough and forms that disagree are refused.

use std::net::IpAddr;

use super::Reason;

/// What the listener knows before it reads the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head<'a> {
    /// The request method as sent, for example `POST`.
    pub method: &'a str,
    /// The request target: the path and an optional `?query`.
    pub target: &'a str,
    /// The client address the TLS proxy reports for this request.
    pub client: IpAddr,
    /// The `X-Sentry-Auth` header, if sent.
    pub x_sentry_auth: Option<&'a str>,
    /// The `Content-Encoding` header, if sent.
    pub content_encoding: Option<&'a str>,
    /// The `Content-Length` header, if sent (chunked bodies have none).
    pub content_length: Option<u64>,
}

/// One public key of one project, as the hub stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectKey {
    /// The project id of the DSN path.
    pub project_id: String,
    /// The public key of the DSN user part.
    pub public_key: String,
}

/// A request that passed the head checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// The project id from the path.
    pub project_id: String,
    /// The key named by the header and the query, when either named one.
    /// It is already known to belong to the project.
    pub key: Option<String>,
}

/// The two methods intake answers on its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Method {
    Post,
    Options,
}

/// Longest project id, key, `X-Sentry-Auth` value and `dsn` read.
const MAX_ID: usize = 64;
const MAX_AUTH: usize = 2048;
const MAX_DSN: usize = 2048;

/// The method and project id, or why the request is not for intake.
pub(super) fn route<'a>(head: &Head<'a>) -> Result<(Method, &'a str), Reason> {
    let path = head.target.split('?').next().unwrap_or_default();
    let project = path
        .strip_prefix("/api/")
        .and_then(|rest| {
            rest.strip_suffix("/envelope/")
                .or_else(|| rest.strip_suffix("/envelope"))
        })
        .filter(|id| is_id(id))
        .ok_or(Reason::NotFound)?;
    let method = if head.method.eq_ignore_ascii_case("POST") {
        Method::Post
    } else if head.method.eq_ignore_ascii_case("OPTIONS") {
        Method::Options
    } else {
        return Err(Reason::MethodNotAllowed);
    };
    Ok((method, project))
}

/// A project id or key: 1 to 64 ASCII letters, digits, `-` or `_`.
fn is_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_ID
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The `sentry_key` of an `X-Sentry-Auth` value such as
/// `Sentry sentry_version=7, sentry_client=x/1, sentry_key=abc`. Pairs may be
/// separated by `,` or `, ` (both seen in MON-SPIKE-06) and values may be
/// quoted. `Ok(None)` when the header names no key.
///
/// Fails with [`Reason::MalformedAuth`] when the value is too long or does not
/// start with `Sentry`, and with [`Reason::KeysDisagree`] when it names two
/// different keys.
pub fn parse_auth_header(value: &str) -> Result<Option<String>, Reason> {
    if value.len() > MAX_AUTH {
        return Err(Reason::MalformedAuth);
    }
    let value = value.trim();
    let scheme = value.get(..6).ok_or(Reason::MalformedAuth)?;
    let rest = value.get(6..).unwrap_or_default();
    if !scheme.eq_ignore_ascii_case("sentry") || !rest.starts_with([' ', '\t']) {
        return Err(Reason::MalformedAuth);
    }
    let mut found = None;
    for pair in rest.split(',') {
        let Some((name, raw)) = pair.split_once('=') else {
            continue;
        };
        if name.trim() == "sentry_key" {
            let key = raw.trim().trim_matches('"');
            agree(&mut found, key.to_owned())?;
        }
    }
    Ok(found)
}

/// The `sentry_key` of a query string, percent-decoded; `Ok(None)` when it
/// is absent. Fails with [`Reason::KeysDisagree`] when it is given twice
/// with different values.
pub(super) fn query_key(target: &str) -> Result<Option<String>, Reason> {
    let Some((_, query)) = target.split_once('?') else {
        return Ok(None);
    };
    let mut found = None;
    for pair in query.split('&') {
        if let Some(("sentry_key", raw)) = pair.split_once('=') {
            agree(&mut found, percent_decode(raw))?;
        }
    }
    Ok(found)
}

/// The public key and project id of a DSN such as
/// `https://public[:secret]@host[:port][/path]/project_id`, or `None` when it
/// is not one.
pub fn parse_dsn(dsn: &str) -> Option<(String, String)> {
    if dsn.len() > MAX_DSN {
        return None;
    }
    let (_, rest) = dsn.split_once("://")?;
    let (authority, path) = rest.split_once('/')?;
    let (userinfo, _) = authority.rsplit_once('@')?;
    let public = userinfo.split(':').next()?;
    let project = path.trim_end_matches('/').rsplit('/').next()?;
    (is_id(public) && is_id(project)).then(|| (public.to_owned(), project.to_owned()))
}

/// Keeps the first key seen and refuses a different one.
pub(super) fn agree(found: &mut Option<String>, key: String) -> Result<(), Reason> {
    match found {
        Some(first) if !same(first, &key) => Err(Reason::KeysDisagree),
        Some(_) => Ok(()),
        None => {
            *found = Some(key);
            Ok(())
        }
    }
}

/// Whether `key` is a public key of `project`.
pub(super) fn is_known(keys: &[ProjectKey], project: &str, key: &str) -> bool {
    keys.iter()
        .any(|known| known.project_id == project && same(&known.public_key, key))
}

/// Compares without stopping at the first difference. Public keys are not
/// secret (they ship inside browser bundles), but the cost is nil.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// Decodes `%XX` escapes and `+`; a broken escape is kept as it is.
fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        let escaped = (byte == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(decoded) => {
                out.push(decoded);
                i += 3;
            }
            None => {
                out.push(if byte == b'+' { b' ' } else { byte });
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(method: &'static str, target: &'static str) -> Head<'static> {
        Head {
            method,
            target,
            client: IpAddr::from([192, 0, 2, 1]),
            x_sentry_auth: None,
            content_encoding: None,
            content_length: None,
        }
    }

    #[test]
    fn only_the_envelope_path_is_routed() {
        assert_eq!(
            route(&head("POST", "/api/1/envelope/")),
            Ok((Method::Post, "1"))
        );
        assert_eq!(
            route(&head("POST", "/api/1/envelope?x=1")),
            Ok((Method::Post, "1"))
        );
        for target in [
            "/api/1/store/",
            "/api//envelope/",
            "/api/1/envelope//",
            "/api/1/2/envelope/",
            "/api/%31/envelope/",
            "/",
        ] {
            assert_eq!(route(&head("POST", target)), Err(Reason::NotFound));
        }
        assert_eq!(
            route(&head("GET", "/api/1/envelope/")),
            Err(Reason::MethodNotAllowed)
        );
    }

    #[test]
    fn the_auth_header_is_read_with_either_separator() {
        let go = "Sentry sentry_version=7, sentry_client=sentry.go/0.50.1, \
                  sentry_key=0123456789abcdef0123456789abcdef";
        let java = "Sentry sentry_version=7,sentry_client=sentry.java/8.68.0,\
                    sentry_key=00112233445566778899aabbccddeeff";
        assert_eq!(
            parse_auth_header(go),
            Ok(Some("0123456789abcdef0123456789abcdef".to_owned()))
        );
        assert_eq!(
            parse_auth_header(java),
            Ok(Some("00112233445566778899aabbccddeeff".to_owned()))
        );
        assert_eq!(parse_auth_header("Bearer x"), Err(Reason::MalformedAuth));
        assert_eq!(parse_auth_header("Sentry"), Err(Reason::MalformedAuth));
        assert_eq!(
            parse_auth_header("Sentry sentry_key=a, sentry_key=b"),
            Err(Reason::KeysDisagree)
        );
    }

    #[test]
    fn a_dsn_gives_its_key_and_project() {
        assert_eq!(
            parse_dsn("http://0123abcd@127.0.0.1:8765/1"),
            Some(("0123abcd".to_owned(), "1".to_owned()))
        );
        assert_eq!(
            parse_dsn("https://pub:secret@host/sub/path/42/"),
            Some(("pub".to_owned(), "42".to_owned()))
        );
        assert_eq!(parse_dsn("https://host/1"), None);
        assert_eq!(parse_dsn("not a dsn"), None);
    }

    #[test]
    fn the_query_key_is_decoded_and_must_not_repeat_differently() {
        assert_eq!(
            query_key("/api/1/envelope/?sentry_version=7&sentry_key=ab%63"),
            Ok(Some("abc".to_owned()))
        );
        assert_eq!(
            query_key("/x?sentry_key=a&sentry_key=b"),
            Err(Reason::KeysDisagree)
        );
        assert_eq!(query_key("/x?sentry_key=%zz"), Ok(Some("%zz".to_owned())));
    }
}
