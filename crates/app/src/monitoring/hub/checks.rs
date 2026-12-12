//! Uptime check definitions as the user writes them (MON-IMPL-42 to 45):
//! the draft, its checks against the hub's own limits (`docs/API.md`
//! §13.2), heartbeat tokens, and pauses.
//!
//! - A paused check carries the hub's flag `CheckSpec::paused`: the hub
//!   neither runs nor judges it and gives no signal for it. A hub older
//!   than the flag drops it, so there a pause falls back to what this
//!   desktop did before: a maintenance window of the check's own, from the
//!   moment of the pause for ten years, labelled [`PAUSE_LABEL`]. Such a
//!   window, also one an older desktop wrote, still reads as paused: the
//!   check runs but opens no incident and its alerts are not observed.
//! - A heartbeat token is 64 random hex digits made here, sent once with
//!   `hub.checks.put` and handed to the user once with its ping URL. The
//!   hub keeps its SHA-256; nothing keeps the token here.

use std::fmt;
use std::net::IpAddr;

use senvakara_monitor_core::protocol::{BodyMatch, CheckSpec, MaintenanceEntry, Target};
use senvakara_monitor_core::uptime::{MaintenanceWindow, StatusWindow};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The label of the maintenance window that stood for a pause before the
/// hub had a flag; still read and still written to an older hub.
pub(crate) const PAUSE_LABEL: &str = "senvakara:paused";
/// How long a pause lasts unless it is lifted.
const PAUSE_MS: i64 = 10 * 365 * 86_400_000;
/// Longest check name.
pub(crate) const MAX_NAME_CHARS: usize = 100;
const MAX_URL_LEN: usize = 2048;

/// A check as the user writes it; the id and a heartbeat's token are made
/// by the app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckDraft {
    pub name: String,
    /// 20 to 86,400 seconds; default 60.
    #[serde(default = "default_interval")]
    pub interval_secs: u32,
    /// 1 to 60 seconds and below the interval; default 10.
    #[serde(default = "default_timeout")]
    pub timeout_secs: u32,
    /// Default: 3 failures of the last 5 checks.
    #[serde(default)]
    pub window: StatusWindow,
    /// Lets the check reach loopback and private addresses.
    #[serde(default)]
    pub allow_private: bool,
    /// What it looks at. A heartbeat's `token` is ignored.
    pub target: Target,
    /// The web endpoint this check stands for, if any.
    #[serde(default)]
    pub component_id: Option<String>,
}

fn default_interval() -> u32 {
    60
}

fn default_timeout() -> u32 {
    10
}

/// A heartbeat's token, shown once. Its `Debug` hides the token.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct HeartbeatToken {
    pub check_id: String,
    pub token: String,
    /// `<public address>/hb/<token>`, when the hub's public address is
    /// known; a job calls it after each run.
    pub ping_url: Option<String>,
}

impl fmt::Debug for HeartbeatToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HeartbeatToken")
            .field("check_id", &self.check_id)
            .finish_non_exhaustive()
    }
}

/// 64 random lowercase hex digits from the OS random source (SHA-256 over
/// three v4 UUIDs, as the agent's write secret is made).
pub(crate) fn random_hex() -> String {
    let mut hasher = Sha256::new();
    for _ in 0..3 {
        hasher.update(uuid::Uuid::new_v4().as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A fresh check id: `chk-` and 32 hex digits.
pub(crate) fn new_id() -> String {
    format!("chk-{}", uuid::Uuid::new_v4().simple())
}

/// The heartbeat token of `check_id` with its ping URL.
pub(crate) fn heartbeat(check_id: &str, token: String, public_url: Option<&str>) -> HeartbeatToken {
    HeartbeatToken {
        check_id: check_id.to_string(),
        ping_url: public_url.map(|url| format!("{}/hb/{token}", url.trim_end_matches('/'))),
        token,
    }
}

fn is_host(host: &str) -> bool {
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
}

fn url_problem(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    let Some(rest) = rest else {
        return Some("The address must start with http:// or https://".into());
    };
    if url.len() > MAX_URL_LEN || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Some(format!(
            "The address must be one line without spaces, at most {MAX_URL_LEN} bytes"
        ));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Some("Leave the user and password out of the address".into());
    }
    if authority.is_empty() {
        return Some("The address needs a host".into());
    }
    None
}

fn accepted_problem(accepted: &[String]) -> Option<String> {
    if accepted.is_empty() || accepted.len() > 16 {
        return Some("Give 1 to 16 accepted status codes or ranges, such as 200-299".into());
    }
    let code = |text: &str| text.parse::<u16>().ok().filter(|c| (100..=599).contains(c));
    for entry in accepted {
        let ok = match entry.split_once('-') {
            Some((low, high)) => matches!((code(low), code(high)), (Some(l), Some(h)) if l <= h),
            None => code(entry).is_some(),
        };
        if !ok {
            return Some(format!(
                "{entry} is not a status code or a range such as 200-299"
            ));
        }
    }
    None
}

/// Whether `path` follows the hub's JSON path grammar: an optional `$`,
/// then `.key` or `[index]` steps (the first key may leave out its dot).
pub(crate) fn json_path_ok(path: &str) -> bool {
    let mut rest = path.strip_prefix('$').unwrap_or(path);
    let mut steps = 0;
    let mut first = true;
    while !rest.is_empty() {
        steps += 1;
        if steps > 32 {
            return false;
        }
        if let Some(after) = rest.strip_prefix('[') {
            let Some((index, tail)) = after.split_once(']') else {
                return false;
            };
            if index.is_empty() || index.len() > 7 || !index.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            rest = tail;
        } else {
            let after = match rest.strip_prefix('.') {
                Some(after) => after,
                None if first => rest,
                None => return false,
            };
            let end = after.find(['.', '[']).unwrap_or(after.len());
            let key = &after[..end];
            let key_ok = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
            if key.is_empty() || key.len() > 64 || !key.chars().all(key_ok) {
                return false;
            }
            rest = &after[end..];
        }
        first = false;
    }
    steps > 0
}

fn target_problem(target: &Target) -> Option<String> {
    let host_problem = |host: &str| {
        (!is_host(host)).then(|| format!("{host} is not a host name or an IP address"))
    };
    match target {
        Target::Http(http) => {
            if let Some(problem) = url_problem(&http.url) {
                return Some(problem);
            }
            if let Some(problem) = accepted_problem(&http.accepted) {
                return Some(problem);
            }
            if !(1024..=1_048_576).contains(&http.max_body_bytes) {
                return Some("Read 1,024 to 1,048,576 bytes of the body".into());
            }
            match &http.body {
                Some(BodyMatch::Text { text }) if text.is_empty() || text.len() > 1024 => {
                    Some("The text to find needs 1 to 1,024 bytes".into())
                }
                Some(BodyMatch::Regex { pattern }) if pattern.is_empty() || pattern.len() > 256 => {
                    Some("The pattern needs 1 to 256 bytes".into())
                }
                Some(BodyMatch::Json { path, .. }) if !json_path_ok(path) => Some(format!(
                    "{path} is not a JSON path such as $.status or $.items[0].ok"
                )),
                _ => None,
            }
        }
        Target::Tcp { host, port } | Target::Certificate { host, port, .. } if *port == 0 => {
            Some(format!("Give the port of {host}"))
        }
        Target::Tcp { host, .. } | Target::Ping { host } => host_problem(host),
        Target::Certificate {
            host, warn_days, ..
        } => {
            if *warn_days > 365 {
                return Some("Warn 0 to 365 days before the certificate expires".into());
            }
            host_problem(host)
        }
        Target::Dns { name, .. } => host_problem(name),
        Target::Heartbeat {
            token,
            period_secs,
            grace_secs,
        } => {
            const MONTH: u64 = 31 * 86_400;
            if !(60..=MONTH).contains(period_secs) {
                return Some("A heartbeat is expected every minute to every 31 days".into());
            }
            if *grace_secs > MONTH {
                return Some("Allow at most 31 days of extra silence".into());
            }
            let token_ok = |t: &String| {
                (32..=128).contains(&t.len())
                    && t.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            };
            token
                .as_ref()
                .filter(|t| !token_ok(t))
                .map(|_| "A heartbeat token needs 32 to 128 of A-Z a-z 0-9 - _".into())
        }
    }
}

/// What is wrong with `spec`, as a sentence, or `None` when the hub will
/// take it.
pub(crate) fn problem(spec: &CheckSpec) -> Option<String> {
    if !senvakara_storage::is_check_id(&spec.id) {
        return Some("A check id needs 1 to 64 of A-Z a-z 0-9 - _".into());
    }
    let name = spec.name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Some(format!(
            "Give the check a name of 1 to {MAX_NAME_CHARS} characters"
        ));
    }
    if !(20..=86_400).contains(&spec.interval_secs) {
        return Some("Check every 20 seconds to every day".into());
    }
    if !(1..=60).contains(&spec.timeout_secs) || spec.timeout_secs >= spec.interval_secs {
        return Some("Give each run 1 to 60 seconds, less than the interval".into());
    }
    let window = spec.window;
    if !(1..=100).contains(&window.checks)
        || window.failures == 0
        || window.failures > window.checks
    {
        return Some("Count 1 to 100 checks and 1 failure up to that number".into());
    }
    target_problem(&spec.target)
}

/// The spec of `draft` under `id`, keeping the heartbeat token out; not
/// paused.
pub(crate) fn spec_of(id: &str, draft: &CheckDraft) -> CheckSpec {
    let mut target = draft.target.clone();
    if let Target::Heartbeat { token, .. } = &mut target {
        *token = None;
    }
    CheckSpec {
        id: id.to_string(),
        name: draft.name.trim().to_string(),
        interval_secs: draft.interval_secs,
        timeout_secs: draft.timeout_secs,
        window: draft.window,
        allow_private: draft.allow_private,
        target,
        paused: false,
    }
}

/// Gives a heartbeat spec a fresh token; returns it.
pub(crate) fn give_token(spec: &mut CheckSpec) -> Option<String> {
    match &mut spec.target {
        Target::Heartbeat { token, .. } => {
            let fresh = random_hex();
            *token = Some(fresh.clone());
            Some(fresh)
        }
        _ => None,
    }
}

/// Whether `entry` is the pause of a check.
pub(crate) fn is_pause(entry: &MaintenanceEntry) -> bool {
    entry.label == PAUSE_LABEL && entry.check_id.is_some()
}

/// Whether `check_id` is paused at `now_ms` in `windows`.
pub(crate) fn paused(windows: &[MaintenanceEntry], check_id: &str, now_ms: i64) -> bool {
    windows.iter().any(|entry| {
        is_pause(entry)
            && entry.check_id.as_deref() == Some(check_id)
            && entry.window.contains(now_ms)
    })
}

/// The window that pauses `check_id` from `now_ms`.
pub(crate) fn pause(check_id: &str, now_ms: i64) -> MaintenanceEntry {
    MaintenanceEntry {
        check_id: Some(check_id.to_string()),
        window: MaintenanceWindow::Once {
            start_ms: now_ms,
            end_ms: now_ms.saturating_add(PAUSE_MS),
        },
        label: PAUSE_LABEL.to_string(),
    }
}

/// What is wrong with a maintenance window the user wrote, or `None`.
pub(crate) fn window_problem(entry: &MaintenanceEntry) -> Option<String> {
    if let Some(problem) = entry.window.problem() {
        return Some(problem.to_string());
    }
    if entry.label == PAUSE_LABEL {
        return Some("That label is kept for paused checks: choose another".into());
    }
    if entry.label.chars().count() > MAX_NAME_CHARS || entry.label.chars().any(char::is_control) {
        return Some(format!(
            "A label needs at most {MAX_NAME_CHARS} characters on one line"
        ));
    }
    entry
        .check_id
        .as_deref()
        .filter(|id| !senvakara_storage::is_check_id(id))
        .map(|_| "That is not a check id".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(target: serde_json::Value) -> CheckSpec {
        serde_json::from_value(json!({"id": "c1", "name": "Shop", "target": target})).unwrap()
    }

    #[test]
    fn a_check_the_hub_would_refuse_is_named_before_it_is_sent() {
        let ok = [
            json!({"type": "http", "url": "https://shop.example.org/health",
                   "body": {"type": "json", "path": "$.checks[0].ok"}}),
            json!({"type": "tcp", "host": "db.example.org", "port": 5432}),
            json!({"type": "dns", "name": "example.org"}),
            json!({"type": "certificate", "host": "shop.example.org"}),
            json!({"type": "ping", "host": "192.0.2.1"}),
            json!({"type": "heartbeat", "period_secs": 3600}),
        ];
        for target in ok {
            assert_eq!(problem(&spec(target.clone())), None, "{target}");
        }
        let bad = [
            json!({"type": "http", "url": "ftp://shop.example.org"}),
            json!({"type": "http", "url": "https://user:pw@shop.example.org"}),
            json!({"type": "http", "url": "https://shop.example.org", "accepted": ["2xx"]}),
            json!({"type": "http", "url": "https://shop.example.org", "accepted": ["299-200"]}),
            json!({"type": "http", "url": "https://x.example", "max_body_bytes": 10}),
            json!({"type": "http", "url": "https://x.example",
                   "body": {"type": "json", "path": "$..a"}}),
            json!({"type": "tcp", "host": "db.example.org", "port": 0}),
            json!({"type": "tcp", "host": "a b", "port": 80}),
            json!({"type": "certificate", "host": "x.example", "warn_days": 400}),
            json!({"type": "heartbeat", "period_secs": 10}),
            json!({"type": "heartbeat", "period_secs": 600, "token": "short"}),
        ];
        for target in bad {
            assert!(problem(&spec(target.clone())).is_some(), "{target}");
        }
        let mut slow = spec(json!({"type": "ping", "host": "x.example"}));
        slow.timeout_secs = 60;
        assert!(problem(&slow).is_some());
        slow.timeout_secs = 10;
        slow.window = StatusWindow {
            checks: 3,
            failures: 4,
        };
        assert!(problem(&slow).is_some());
        slow.window = StatusWindow::default();
        slow.name = " ".into();
        assert!(problem(&slow).is_some());
    }

    #[test]
    fn json_paths_follow_the_hubs_grammar() {
        for good in ["$.a", "a.b", "$[0]", "$.items[12].ok", "status"] {
            assert!(json_path_ok(good), "{good}");
        }
        for bad in ["", "$", "$.", "$..a", "$[x]", "$[12345678]", "a b", "$.a]"] {
            assert!(!json_path_ok(bad), "{bad}");
        }
    }

    #[test]
    fn a_heartbeat_token_is_random_and_never_printed() {
        let mut spec = spec(json!({"type": "heartbeat", "period_secs": 3600}));
        let token = give_token(&mut spec).unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(problem(&spec), None);
        assert_ne!(token, random_hex());
        let shown = heartbeat("c1", token.clone(), Some("https://hub.example.org/"));
        assert_eq!(
            shown.ping_url.as_deref(),
            Some(format!("https://hub.example.org/hb/{token}").as_str())
        );
        assert!(!format!("{shown:?}").contains(&token));
        let draft = CheckDraft {
            name: "Backup".into(),
            interval_secs: 60,
            timeout_secs: 10,
            window: StatusWindow::default(),
            allow_private: false,
            target: spec.target.clone(),
            component_id: None,
        };
        // A draft or spec that still holds the token prints without it.
        assert!(!format!("{draft:?}").contains(&token));
        assert!(!format!("{spec:?}").contains(&token));
        let Target::Heartbeat { token, .. } = spec_of("c2", &draft).target else {
            panic!("not a heartbeat");
        };
        assert_eq!(token, None, "a draft's token is never sent");
    }

    #[test]
    fn a_pause_is_a_window_of_its_own_that_the_user_cannot_write() {
        let entry = pause("c1", 1_000);
        assert!(is_pause(&entry));
        assert!(paused(std::slice::from_ref(&entry), "c1", 2_000));
        assert!(!paused(std::slice::from_ref(&entry), "c2", 2_000));
        assert!(!paused(std::slice::from_ref(&entry), "c1", 500));
        assert!(window_problem(&entry).is_some());
        let user = MaintenanceEntry {
            check_id: None,
            window: MaintenanceWindow::Weekly {
                weekday: 6,
                start_minute: 120,
                duration_mins: 60,
            },
            label: "Sunday backup".into(),
        };
        assert_eq!(window_problem(&user), None);
    }
}
