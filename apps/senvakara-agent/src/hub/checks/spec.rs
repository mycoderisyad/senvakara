//! Validation of the check definitions the desktop pushes. A set with one
//! bad check is refused as a whole, before anything is stored.

use std::collections::HashSet;

use senvakara_monitor_core::protocol::{CheckSpec, HttpMethod, Target, MAX_CHECKS};

use super::{body, http, vet};

/// Longest check name, in bytes.
const MAX_NAME: usize = 200;
/// Shortest and longest heartbeat token.
pub(crate) const MIN_TOKEN: usize = 32;
pub(crate) const MAX_TOKEN: usize = 128;
const MONTH_SECS: u64 = 31 * 86_400;

/// Why the set cannot be run, naming the check at fault.
pub(crate) fn set_problem(checks: &[CheckSpec]) -> Option<String> {
    if checks.len() > MAX_CHECKS {
        return Some(format!("a hub runs at most {MAX_CHECKS} checks"));
    }
    let mut ids = HashSet::new();
    let mut tokens = HashSet::new();
    for check in checks {
        if !ids.insert(check.id.as_str()) {
            return Some(format!("check id {:?} is used twice", short(&check.id)));
        }
        if let Some(problem) = problem(check) {
            return Some(format!("check {:?}: {problem}", short(&check.id)));
        }
        if let Target::Heartbeat {
            token: Some(token), ..
        } = &check.target
        {
            if !tokens.insert(token.as_str()) {
                return Some(format!(
                    "check {:?}: its token is used by another heartbeat",
                    short(&check.id)
                ));
            }
        }
    }
    None
}

/// Why one check cannot be run, if it cannot.
pub(crate) fn problem(check: &CheckSpec) -> Option<String> {
    if !is_id(&check.id) {
        return Some("the id must be 1 to 64 of A-Z, a-z, 0-9, - and _".to_owned());
    }
    if check.name.len() > MAX_NAME || check.name.chars().any(char::is_control) {
        return Some(format!(
            "the name must be at most {MAX_NAME} bytes without control characters"
        ));
    }
    let heartbeat = matches!(check.target, Target::Heartbeat { .. });
    if !heartbeat && !(20..=86_400).contains(&check.interval_secs) {
        return Some("the interval must be 20 seconds to one day".to_owned());
    }
    if !heartbeat && !(1..=60).contains(&check.timeout_secs) {
        return Some("the time-out must be 1 to 60 seconds".to_owned());
    }
    if !heartbeat && check.timeout_secs >= check.interval_secs {
        return Some("the time-out must be shorter than the interval".to_owned());
    }
    target_problem(&check.target)
}

fn target_problem(target: &Target) -> Option<String> {
    let host = |host: &str| {
        (!vet::is_host(host)).then(|| "the host is not a valid name or address".to_owned())
    };
    match target {
        Target::Http(http) => {
            if let Err(problem) = http::parse_url(&http.url) {
                return Some(problem);
            }
            if let Some(problem) = body::accepted_problem(&http.accepted) {
                return Some(problem);
            }
            if !(1024..=1_048_576).contains(&http.max_body_bytes) {
                return Some("the body read cap must be 1 KiB to 1 MiB".to_owned());
            }
            match &http.body {
                Some(_) if http.method == HttpMethod::Head => {
                    Some("a HEAD request has no body to match; use GET".to_owned())
                }
                Some(matcher) => body::match_problem(matcher),
                None => None,
            }
        }
        Target::Tcp { host: name, port } => {
            host(name).or_else(|| (*port == 0).then(|| "the port must not be 0".to_owned()))
        }
        Target::Dns { name, .. } => host(name),
        Target::Certificate {
            host: name,
            port,
            warn_days,
        } => host(name)
            .or_else(|| (*port == 0).then(|| "the port must not be 0".to_owned()))
            .or_else(|| (*warn_days > 365).then(|| "warn at most 365 days ahead".to_owned())),
        Target::Ping { host: name } => host(name),
        Target::Heartbeat {
            token,
            period_secs,
            grace_secs,
        } => {
            if !(60..=MONTH_SECS).contains(period_secs) {
                return Some("the period must be one minute to 31 days".to_owned());
            }
            if *grace_secs > MONTH_SECS {
                return Some("the grace must be at most 31 days".to_owned());
            }
            token.as_deref().and_then(|token| {
                (!is_token(token)).then(|| {
                    format!(
                        "the token must be {MIN_TOKEN} to {MAX_TOKEN} of A-Z, a-z, 0-9, - and _"
                    )
                })
            })
        }
    }
}

/// 1 to 64 of `A-Z a-z 0-9 - _`.
pub(crate) fn is_id(text: &str) -> bool {
    (1..=64).contains(&text.len()) && text.bytes().all(is_word)
}

pub(crate) fn is_token(text: &str) -> bool {
    (MIN_TOKEN..=MAX_TOKEN).contains(&text.len()) && text.bytes().all(is_word)
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn short(text: &str) -> String {
    text.chars().take(64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check(target: serde_json::Value) -> CheckSpec {
        serde_json::from_value(json!({"id": "c1", "target": target})).unwrap()
    }

    #[test]
    fn good_checks_of_every_kind_pass() {
        for target in [
            json!({"type": "http", "url": "https://example.org/", "body": {"type": "regex", "pattern": "ok"}}),
            json!({"type": "tcp", "host": "db.example.org", "port": 5432}),
            json!({"type": "dns", "name": "example.org", "expect": "93.184.215.14"}),
            json!({"type": "certificate", "host": "example.org"}),
            json!({"type": "ping", "host": "192.0.2.1"}),
            json!({"type": "heartbeat", "token": "a".repeat(32), "period_secs": 3600}),
        ] {
            let check = check(target.clone());
            assert_eq!(problem(&check), None, "{target}");
        }
    }

    #[test]
    fn bad_checks_are_refused_with_the_reason() {
        let mut slow = check(json!({"type": "tcp", "host": "e.org", "port": 1}));
        slow.timeout_secs = 60;
        assert!(problem(&slow)
            .unwrap()
            .contains("shorter than the interval"));
        for (target, says) in [
            (json!({"type": "http", "url": "file:///etc/passwd"}), "http"),
            (
                json!({"type": "http", "url": "https://e.org/", "method": "HEAD", "body": {"type": "text", "text": "x"}}),
                "HEAD",
            ),
            (
                json!({"type": "http", "url": "https://e.org/", "accepted": ["2xx"]}),
                "status code",
            ),
            (json!({"type": "tcp", "host": "e.org", "port": 0}), "port"),
            (json!({"type": "dns", "name": "not a name"}), "host"),
            (
                json!({"type": "heartbeat", "token": "short", "period_secs": 3600}),
                "token",
            ),
            (json!({"type": "heartbeat", "period_secs": 10}), "period"),
        ] {
            let found = problem(&check(target.clone())).unwrap_or_default();
            assert!(found.contains(says), "{target}: {found}");
        }
        let mut bad_id = check(json!({"type": "ping", "host": "e.org"}));
        bad_id.id = "a/b".into();
        assert!(problem(&bad_id).is_some());
    }

    #[test]
    fn a_set_with_duplicate_ids_or_tokens_is_refused() {
        let one = check(json!({"type": "ping", "host": "e.org"}));
        assert!(set_problem(&[one.clone(), one]).unwrap().contains("twice"));
        let token = "b".repeat(40);
        let mut first = check(json!({"type": "heartbeat", "token": token, "period_secs": 60}));
        let mut second = first.clone();
        first.id = "x".into();
        second.id = "y".into();
        assert!(set_problem(&[first, second]).unwrap().contains("token"));
    }
}
