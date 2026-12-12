//! Requests as plain data, JSON bodies parsed into the crate's types, and
//! HTTP statuses mapped to [`Error`]. Nothing here touches the network, so
//! every rule is unit-tested with canned bodies.

use crate::names::encode;
use crate::{Commit, DeployKey, Error, Repo, RepoName, Run, RunState};
use serde::de::DeserializeOwned;
use serde::Deserialize;

/// Largest response body read; anything bigger is refused, not truncated.
pub(crate) const MAX_BODY_BYTES: usize = 1024 * 1024;
/// Items asked for per page of a list (GitHub's maximum).
pub(crate) const PER_PAGE: usize = 100;
/// The response headers the client looks at; the rest are dropped.
pub(crate) const WANTED_HEADERS: [&str; 5] = [
    "etag",
    "link",
    "retry-after",
    "x-ratelimit-remaining",
    "x-ratelimit-reset",
];
/// Longest message or name kept from a response, in characters.
const TEXT_MAX: usize = 200;
/// Wait used when GitHub signals a rate limit without saying for how long.
const RATE_LIMIT_FALLBACK_SECS: u64 = 60;
/// Upper bound on a wait, so a skewed clock cannot block calls for hours.
const RATE_LIMIT_MAX_SECS: u64 = 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Method {
    Get,
    Post,
}

/// A request under the API base. It holds no token, so `Debug` is safe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) method: Method,
    /// Path and query, starting with `/`.
    pub(crate) path: String,
    /// JSON body, sent with `Content-Type: application/json`.
    pub(crate) body: Option<String>,
}

/// A response with only the [`WANTED_HEADERS`], names in lower case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Response {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

pub(crate) fn get(path: String) -> Request {
    Request {
        method: Method::Get,
        path,
        body: None,
    }
}

pub(crate) fn repo_path(repo: &RepoName) -> String {
    // Encoding is a no-op for a parsed RepoName; it stays as a second guard.
    format!("/repos/{}/{}", encode(repo.owner()), encode(repo.name()))
}

pub(crate) fn repo(repo: &RepoName) -> Request {
    get(repo_path(repo))
}

/// The list endpoint, not `commits/heads/{branch}`: a single commit carries
/// up to 300 changed files with their patches and can pass the 1 MiB body
/// limit, while list items carry no file list.
pub(crate) fn head(repo: &RepoName, branch: &str) -> Request {
    get(format!(
        "{}/commits?sha={}&per_page=1",
        repo_path(repo),
        encode(branch)
    ))
}

pub(crate) fn latest_run(repo: &RepoName, branch: &str) -> Request {
    get(format!(
        "{}/actions/runs?branch={}&per_page=1",
        repo_path(repo),
        encode(branch)
    ))
}

pub(crate) fn deploy_keys(repo: &RepoName, page: usize) -> Request {
    get(format!(
        "{}/keys?per_page={PER_PAGE}&page={page}",
        repo_path(repo)
    ))
}

pub(crate) fn add_deploy_key(repo: &RepoName, title: &str, key: &str) -> Request {
    let body = serde_json::json!({ "title": title, "key": key, "read_only": true });
    Request {
        method: Method::Post,
        path: format!("{}/keys", repo_path(repo)),
        body: Some(body.to_string()),
    }
}

/// The wait in seconds when the response says the rate limit is used up:
/// a 403 or 429 with `retry-after` or `x-ratelimit-remaining: 0`, or any
/// 429. Taken from `retry-after`, else `x-ratelimit-reset` minus `now_epoch`,
/// else 60, and kept between 1 second and 1 hour.
pub(crate) fn rate_limit_wait(response: &Response, now_epoch: u64) -> Option<u64> {
    if !matches!(response.status, 403 | 429) {
        return None;
    }
    let retry_after = response.header("retry-after");
    let exhausted = response.header("x-ratelimit-remaining").map(str::trim) == Some("0");
    if retry_after.is_none() && !exhausted && response.status != 429 {
        return None;
    }
    let reset = response
        .header("x-ratelimit-reset")
        .and_then(|value| value.trim().parse::<u64>().ok());
    let wait = retry_after
        .and_then(|value| value.trim().parse::<u64>().ok())
        .or_else(|| reset.map(|reset| reset.saturating_sub(now_epoch)))
        .unwrap_or(RATE_LIMIT_FALLBACK_SECS);
    Some(wait.clamp(1, RATE_LIMIT_MAX_SECS))
}

/// `Ok` for a 2xx status, otherwise the matching [`Error`]. Rate limits are
/// checked before this, with [`rate_limit_wait`].
pub(crate) fn check_status(response: &Response) -> Result<(), Error> {
    match response.status {
        200..=299 => Ok(()),
        401 => Err(Error::Unauthorized),
        403 => Err(Error::Forbidden(message(response))),
        404 => Err(Error::NotFound),
        422 => Err(Error::Rejected(message(response))),
        status => Err(Error::Unexpected {
            status,
            message: message(response),
        }),
    }
}

/// GitHub's `message` field, cleaned to one short line.
fn message(response: &Response) -> String {
    #[derive(Deserialize)]
    struct Body {
        message: Option<String>,
    }
    let text = serde_json::from_slice::<Body>(&response.body)
        .ok()
        .and_then(|body| body.message)
        .map(|text| one_line(&text))
        .unwrap_or_default();
    if text.is_empty() {
        "no reason given".into()
    } else {
        text
    }
}

/// `body` with every copy of `secret` replaced by `[redacted]`.
pub(crate) fn blank(body: &[u8], secret: &[u8]) -> Vec<u8> {
    if secret.is_empty() {
        return body.to_vec();
    }
    let mut out = Vec::with_capacity(body.len());
    let mut rest = body;
    while !rest.is_empty() {
        if rest.starts_with(secret) {
            out.extend_from_slice(b"[redacted]");
            rest = &rest[secret.len()..];
        } else {
            out.push(rest[0]);
            rest = &rest[1..];
        }
    }
    out
}

/// The error for a body over `limit` bytes.
pub(crate) fn too_large(status: u16, limit: usize) -> Error {
    let size = if limit.is_multiple_of(1024 * 1024) {
        format!("{} MiB", limit / (1024 * 1024))
    } else {
        format!("{} KiB", limit / 1024)
    };
    Error::Unexpected {
        status,
        message: format!("the response is larger than {size}"),
    }
}

pub(crate) fn unreadable(status: u16, what: &str) -> Error {
    Error::Unexpected {
        status,
        message: what.into(),
    }
}

pub(crate) fn json<T: DeserializeOwned>(response: &Response) -> Result<T, Error> {
    serde_json::from_slice(&response.body).map_err(|_| {
        unreadable(
            response.status,
            "the response is not the JSON this app expects",
        )
    })
}

/// A repository as GitHub sends it, in its own answer or inside a list.
#[derive(Deserialize)]
pub(crate) struct RepoWire {
    full_name: String,
    private: bool,
    default_branch: String,
}

impl From<RepoWire> for Repo {
    fn from(wire: RepoWire) -> Repo {
        Repo {
            full_name: one_line(&wire.full_name),
            private: wire.private,
            default_branch: one_line(&wire.default_branch),
        }
    }
}

pub(crate) fn parse_repo(response: &Response) -> Result<Repo, Error> {
    json::<RepoWire>(response).map(Repo::from)
}

pub(crate) fn parse_head(response: &Response) -> Result<Commit, Error> {
    #[derive(Deserialize)]
    struct Item {
        sha: String,
        commit: Inner,
    }
    #[derive(Deserialize)]
    struct Inner {
        message: Option<String>,
        author: Option<Author>,
    }
    #[derive(Deserialize)]
    struct Author {
        date: Option<String>,
    }
    let items: Vec<Item> = json(response)?;
    let Some(item) = items.into_iter().next() else {
        return Err(unreadable(
            response.status,
            "GitHub listed no commits for this branch",
        ));
    };
    if !is_sha(&item.sha) {
        return Err(unreadable(
            response.status,
            "the commit id is not 40 or 64 hex characters",
        ));
    }
    let message = item.commit.message.unwrap_or_default();
    Ok(Commit {
        sha: item.sha,
        message: one_line(message.lines().next().unwrap_or_default()),
        date: item
            .commit
            .author
            .and_then(|author| author.date)
            .map(|date| one_line(&date)),
    })
}

pub(crate) fn parse_latest_run(response: &Response) -> Result<Option<Run>, Error> {
    #[derive(Deserialize)]
    struct Runs {
        workflow_runs: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        name: Option<String>,
        status: Option<String>,
        conclusion: Option<String>,
        html_url: Option<String>,
    }
    let runs: Runs = json(response)?;
    Ok(runs.workflow_runs.into_iter().next().map(|item| Run {
        name: one_line(item.name.as_deref().unwrap_or_default()),
        state: run_state(
            item.status.as_deref().unwrap_or_default(),
            item.conclusion.as_deref(),
        ),
        url: item
            .html_url
            .filter(|url| {
                url.starts_with("https://github.com/")
                    && !url.chars().any(|c| c.is_control() || c.is_whitespace())
            })
            .unwrap_or_default(),
    }))
}

/// Maps a workflow run's `status` and `conclusion` (field names from the
/// GitHub workflow-runs REST page) to a [`RunState`].
pub(crate) fn run_state(status: &str, conclusion: Option<&str>) -> RunState {
    match status {
        "completed" => match conclusion {
            Some("success") => RunState::Passed,
            Some(word) if !word.is_empty() => RunState::Failed(one_line(word)),
            _ => RunState::Failed("unknown".into()),
        },
        "in_progress" => RunState::Running,
        "queued" | "requested" | "waiting" | "pending" => RunState::Queued,
        other => RunState::Other(one_line(other)),
    }
}

#[derive(Deserialize)]
struct KeyWire {
    id: u64,
    title: Option<String>,
    key: String,
    read_only: bool,
}

impl From<KeyWire> for DeployKey {
    fn from(wire: KeyWire) -> DeployKey {
        DeployKey {
            id: wire.id,
            title: one_line(wire.title.as_deref().unwrap_or_default()),
            key: one_line(&wire.key),
            read_only: wire.read_only,
        }
    }
}

pub(crate) fn parse_deploy_keys(response: &Response) -> Result<Vec<DeployKey>, Error> {
    let keys: Vec<KeyWire> = json(response)?;
    Ok(keys.into_iter().map(DeployKey::from).collect())
}

pub(crate) fn parse_deploy_key(response: &Response) -> Result<DeployKey, Error> {
    json::<KeyWire>(response).map(DeployKey::from)
}

fn is_sha(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `text` as one line of at most 200 characters: control and invisible
/// direction-changing characters dropped, runs of whitespace made one space.
pub(crate) fn one_line(text: &str) -> String {
    let mut out = String::new();
    let words = text
        .split(|c: char| c.is_whitespace() || c.is_control() || is_invisible(c))
        .filter(|word| !word.is_empty());
    for word in words {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.chars().count() > TEXT_MAX {
        out = out.chars().take(TEXT_MAX - 1).collect();
        out.push('…');
    }
    out
}

/// Zero-width and bidirectional formatting characters, which could make a
/// message read differently from what it holds.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

#[cfg(test)]
mod tests;
