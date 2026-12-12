//! Keys for the top tables: paths with their ids folded, and coarse
//! classes of user agents.

use serde::{Deserialize, Serialize};

use super::request::cap;

/// Longest path key of the top tables, in bytes.
pub(super) const MAX_PATH_KEY_BYTES: usize = 256;

/// The key a path is counted under in the top tables, so `/users/123` and
/// `/users/456` make one row, `/users/:id`. The query string is already
/// gone. A segment between slashes becomes `:id` when it is:
///
/// - all decimal digits (`123`);
/// - a UUID (`8-4-4-4-12` hex digits);
/// - 16 or more hex digits (hashes, object ids);
/// - 20 or more letters and digits with at least one of each (tokens);
///
/// and `:id.ext` when such a segment has an extension of up to five
/// letters or digits (`123.json`). Everything else, slugs included, is
/// kept as written, and the key is cut at 256 bytes.
pub fn normalize_path(path: &str) -> String {
    let mut key = String::with_capacity(path.len().min(MAX_PATH_KEY_BYTES));
    for (index, segment) in path.split('/').enumerate() {
        if index > 0 {
            key.push('/');
        }
        if key.len() > MAX_PATH_KEY_BYTES {
            break;
        }
        key.push_str(&fold_segment(segment));
    }
    cap(&key, MAX_PATH_KEY_BYTES)
}

fn fold_segment(segment: &str) -> String {
    if is_id(segment) {
        return ":id".to_string();
    }
    if let Some((stem, extension)) = segment.rsplit_once('.') {
        let short_extension = (1..=5).contains(&extension.len())
            && extension.bytes().all(|b| b.is_ascii_alphanumeric());
        if short_extension && is_id(stem) {
            return format!(":id.{extension}");
        }
    }
    segment.to_string()
}

fn is_id(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if bytes.iter().all(u8::is_ascii_digit) {
        return true;
    }
    if is_uuid(bytes) {
        return true;
    }
    if bytes.len() >= 16 && bytes.iter().all(u8::is_ascii_hexdigit) {
        return true;
    }
    bytes.len() >= 20
        && bytes.iter().all(u8::is_ascii_alphanumeric)
        && bytes.iter().any(u8::is_ascii_digit)
        && bytes.iter().any(u8::is_ascii_alphabetic)
}

fn is_uuid(bytes: &[u8]) -> bool {
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// Coarse class of a user agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentClass {
    /// A browser: starts with `Mozilla/` or `Opera/` and names no bot.
    Browser,
    /// Names itself a bot, crawler or spider (Googlebot does so inside a
    /// `Mozilla/5.0` string).
    Bot,
    /// A command-line tool or HTTP library: curl, Wget, python-requests,
    /// Go-http-client and the like.
    Tool,
    /// Anything else.
    Other,
    /// No user agent was sent.
    Missing,
}

/// Words that mark a bot, matched without regard to case.
const BOT_WORDS: [&str; 6] = [
    "bot",
    "crawl",
    "spider",
    "slurp",
    "facebookexternalhit",
    "mediapartners",
];

/// Prefixes of tools and libraries, compared in lower case.
const TOOL_PREFIXES: [&str; 17] = [
    "curl/",
    "wget/",
    "python-requests/",
    "python-urllib/",
    "python-httpx/",
    "aiohttp/",
    "go-http-client/",
    "java/",
    "okhttp/",
    "axios/",
    "node-fetch",
    "undici",
    "libwww-perl/",
    "httpie/",
    "postmanruntime/",
    "apache-httpclient/",
    "guzzlehttp/",
];

impl AgentClass {
    pub fn of(user_agent: Option<&str>) -> AgentClass {
        let Some(agent) = user_agent.filter(|agent| !agent.is_empty()) else {
            return AgentClass::Missing;
        };
        let lower = agent.to_ascii_lowercase();
        if BOT_WORDS.iter().any(|word| lower.contains(word)) {
            AgentClass::Bot
        } else if TOOL_PREFIXES.iter().any(|tool| lower.starts_with(tool)) {
            AgentClass::Tool
        } else if lower.starts_with("mozilla/") || lower.starts_with("opera/") {
            AgentClass::Browser
        } else {
            AgentClass::Other
        }
    }
}
