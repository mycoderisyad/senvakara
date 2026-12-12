//! Vercel's JSON read into our types. Field names are from the endpoint
//! pages named in `vercel.rs`; the rendered examples there print numbers
//! and flags as strings, so both forms are read.

use super::{Domain, Project};
use crate::api::RateLimit;
use crate::https::Response;
use crate::model::{https_url, DeployState, Deployment, Level, LogLine, LOG_MESSAGE_MAX};
use crate::text::{clean, one_line};
use crate::wire::{json, lenient_bool, lenient_i64, lenient_string, status_code};
use crate::Error;
use serde::Deserialize;

/// The error for a non-2xx answer: `{"error":{"code","message"}}`
/// (https://vercel.com/docs/rest-api/errors).
pub(super) fn describe(response: &Response) -> Error {
    #[derive(Deserialize)]
    struct Body {
        error: Option<Inner>,
    }
    #[derive(Deserialize)]
    struct Inner {
        message: Option<String>,
    }
    let message = serde_json::from_slice::<Body>(&response.body)
        .ok()
        .and_then(|body| body.error?.message)
        .map(|text| one_line(&text))
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "no reason given".into());
    Error::from_status(response.status, message)
}

/// `X-RateLimit-Limit`, `-Remaining` and `-Reset`, the last a Unix time in
/// seconds (https://vercel.com/docs/rest-api/rate-limits).
pub(super) fn rate_limit(response: &Response, now_epoch: u64) -> Option<RateLimit> {
    let number = |name: &str| response.header(name)?.trim().parse::<u64>().ok();
    let rate = RateLimit {
        limit: number("x-ratelimit-limit"),
        remaining: number("x-ratelimit-remaining"),
        reset_in_secs: number("x-ratelimit-reset").map(|reset| reset.saturating_sub(now_epoch)),
    };
    (rate != RateLimit::default()).then_some(rate)
}

/// `GET /v2/user`: the user name, and whether Vercel sent the limited form
/// it sends when the token may not read the full user.
pub(super) fn parse_user(response: &Response) -> Result<(String, bool), Error> {
    #[derive(Deserialize)]
    struct Body {
        user: User,
    }
    #[derive(Deserialize)]
    struct User {
        username: Option<String>,
        email: Option<String>,
        #[serde(default, deserialize_with = "lenient_bool")]
        limited: Option<bool>,
    }
    let body: Body = json(response.status, &response.body)?;
    let owner = body
        .user
        .username
        .or(body.user.email)
        .map(|name| one_line(&name))
        .unwrap_or_default();
    Ok((owner, body.user.limited.unwrap_or(false)))
}

/// `GET /v5/user/tokens/current`: when the token expires, in ms.
pub(super) fn parse_token_expiry(response: &Response) -> Result<Option<i64>, Error> {
    #[derive(Deserialize)]
    struct Body {
        token: Meta,
    }
    #[derive(Deserialize)]
    struct Meta {
        #[serde(default, rename = "expiresAt", deserialize_with = "lenient_i64")]
        expires_at: Option<i64>,
    }
    let body: Body = json(response.status, &response.body)?;
    Ok(body.token.expires_at)
}

/// The `pagination` object of the list endpoints. `next` is a timestamp,
/// or a continuation token for projects.
#[derive(Deserialize, Default)]
struct Pagination {
    #[serde(default, deserialize_with = "lenient_string")]
    next: Option<String>,
}

#[derive(Deserialize)]
struct ProjectWire {
    id: String,
    name: String,
    #[serde(default)]
    framework: Option<String>,
    #[serde(default, rename = "updatedAt", deserialize_with = "lenient_i64")]
    updated_at: Option<i64>,
    #[serde(default)]
    link: Option<LinkWire>,
}

#[derive(Deserialize)]
struct LinkWire {
    #[serde(default, rename = "productionBranch")]
    production_branch: Option<String>,
}

impl From<ProjectWire> for Project {
    fn from(wire: ProjectWire) -> Project {
        Project {
            id: one_line(&wire.id),
            name: one_line(&wire.name),
            framework: wire.framework.map(|text| one_line(&text)),
            updated_ms: wire.updated_at,
            production_branch: wire
                .link
                .and_then(|link| link.production_branch)
                .map(|text| one_line(&text)),
        }
    }
}

/// `GET /v10/projects`: a bare array or `{projects, pagination}`; returns
/// the projects and whether Vercel has more.
pub(super) fn parse_projects(
    response: &Response,
    asked: usize,
) -> Result<(Vec<Project>, bool), Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Body {
        Bare(Vec<ProjectWire>),
        Wrapped {
            projects: Vec<ProjectWire>,
            #[serde(default)]
            pagination: Option<Pagination>,
        },
    }
    let (items, more) = match json(response.status, &response.body)? {
        Body::Bare(items) => {
            let more = items.len() >= asked;
            (items, more)
        }
        Body::Wrapped {
            projects,
            pagination,
        } => (projects, pagination.and_then(|page| page.next).is_some()),
    };
    Ok((items.into_iter().map(Project::from).collect(), more))
}

/// `GET /v7/deployments`: the deployments and the `until` of the next page.
pub(super) fn parse_deployments(
    response: &Response,
) -> Result<(Vec<Deployment>, Option<i64>), Error> {
    #[derive(Deserialize)]
    struct Body {
        deployments: Vec<Item>,
        #[serde(default)]
        pagination: Pagination,
    }
    #[derive(Deserialize)]
    struct Item {
        uid: Option<String>,
        id: Option<String>,
        #[serde(default)]
        url: Option<String>,
        #[serde(default, rename = "readyState")]
        ready_state: Option<String>,
        #[serde(default)]
        state: Option<String>,
        #[serde(default)]
        target: Option<String>,
        #[serde(default, deserialize_with = "lenient_i64")]
        created: Option<i64>,
        #[serde(default, rename = "createdAt", deserialize_with = "lenient_i64")]
        created_at: Option<i64>,
        #[serde(default, rename = "errorMessage")]
        error_message: Option<String>,
    }
    let body: Body = json(response.status, &response.body)?;
    let next = body.pagination.next.and_then(|next| next.parse().ok());
    let items = body
        .deployments
        .into_iter()
        .filter_map(|item| {
            let id = item.uid.or(item.id)?;
            let state = item.ready_state.or(item.state).unwrap_or_default();
            Some(Deployment {
                id: one_line(&id),
                state: deploy_state(&state),
                environment: item.target.map(|text| one_line(&text)),
                url: item
                    .url
                    .and_then(|host| https_url(&format!("https://{host}"))),
                created_ms: item.created.or(item.created_at),
                branch: None,
                commit: None,
                message: item.error_message.map(|text| one_line(&text)),
            })
        })
        .collect();
    Ok((items, next))
}

/// Vercel's `readyState` words (list-deployments page).
pub(super) fn deploy_state(word: &str) -> DeployState {
    match word {
        "QUEUED" | "INITIALIZING" => DeployState::Queued,
        "BUILDING" => DeployState::Building,
        "READY" => DeployState::Ready,
        "ERROR" => DeployState::Failed,
        "CANCELED" => DeployState::Canceled,
        other => DeployState::Other(one_line(other)),
    }
}

/// `GET /v3/deployments/{idOrUrl}/events`: build log lines in the order
/// Vercel sent them. Events without text (state changes) are left out.
pub(super) fn parse_events(response: &Response) -> Result<Vec<LogLine>, Error> {
    #[derive(Deserialize)]
    struct Event {
        #[serde(default, rename = "type")]
        kind: Option<String>,
        #[serde(default, deserialize_with = "lenient_i64")]
        created: Option<i64>,
        #[serde(default, deserialize_with = "lenient_i64")]
        date: Option<i64>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        level: Option<String>,
        #[serde(default)]
        payload: Option<Payload>,
    }
    #[derive(Deserialize)]
    struct Payload {
        #[serde(default)]
        text: Option<String>,
        #[serde(default, deserialize_with = "lenient_i64")]
        date: Option<i64>,
        #[serde(default, rename = "statusCode", deserialize_with = "lenient_i64")]
        status_code: Option<i64>,
    }
    let events: Vec<serde_json::Value> = json(response.status, &response.body)?;
    Ok(events
        .into_iter()
        .filter_map(|value| serde_json::from_value::<Event>(value).ok())
        .filter_map(|event| {
            let (text, date, status) = match event.payload {
                Some(payload) => (
                    payload.text.or(event.text),
                    payload.date.or(event.date),
                    payload.status_code,
                ),
                None => (event.text, event.date, None),
            };
            let message = clean(&text?, LOG_MESSAGE_MAX);
            if message.is_empty() {
                return None;
            }
            let kind = event.kind.unwrap_or_default();
            let level = match (event.level.as_deref(), kind.as_str()) {
                (Some(word), _) => Level::from_word(word),
                (None, "fatal") => Level::Fatal,
                // Output on stderr is often a warning, not a failure.
                (None, "stderr") => Level::Warning,
                (None, _) => Level::Info,
            };
            Some(LogLine {
                time_ms: event.created.or(date),
                level,
                message,
                source: Some(one_line(&kind)).filter(|text| !text.is_empty()),
                path: None,
                status: status_code(status),
            })
        })
        .collect())
}

/// One line of the runtime-log stream (`application/stream+json`), or
/// `None` when the line is not the object the logs page describes.
pub(super) fn parse_runtime_line(line: &[u8]) -> Option<LogLine> {
    #[derive(Deserialize)]
    struct Line {
        #[serde(default)]
        level: Option<String>,
        #[serde(default)]
        message: Option<String>,
        #[serde(
            default,
            rename = "messageTruncated",
            deserialize_with = "lenient_bool"
        )]
        message_truncated: Option<bool>,
        #[serde(default, rename = "requestPath")]
        request_path: Option<String>,
        #[serde(
            default,
            rename = "responseStatusCode",
            deserialize_with = "lenient_i64"
        )]
        response_status_code: Option<i64>,
        #[serde(default)]
        source: Option<String>,
        #[serde(default, rename = "timestampInMs", deserialize_with = "lenient_i64")]
        timestamp_in_ms: Option<i64>,
    }
    let line: Line = serde_json::from_slice(line).ok()?;
    let mut message = clean(line.message.as_deref().unwrap_or_default(), LOG_MESSAGE_MAX);
    if line.message_truncated == Some(true) && !message.ends_with('…') {
        message.push_str(" …");
    }
    Some(LogLine {
        time_ms: line.timestamp_in_ms,
        level: Level::from_word(line.level.as_deref().unwrap_or("info")),
        message,
        source: line.source.map(|text| one_line(&text)),
        path: line.request_path.map(|text| one_line(&text)),
        status: status_code(line.response_status_code),
    })
}

/// `GET /v9/projects/{idOrName}/domains`: the domains and the `until` of
/// the next page.
pub(super) fn parse_domains(response: &Response) -> Result<(Vec<Domain>, Option<i64>), Error> {
    #[derive(Deserialize)]
    struct Body {
        domains: Vec<Item>,
        #[serde(default)]
        pagination: Pagination,
    }
    #[derive(Deserialize)]
    struct Item {
        name: String,
        #[serde(default, deserialize_with = "lenient_bool")]
        verified: Option<bool>,
        #[serde(default)]
        redirect: Option<String>,
    }
    let body: Body = json(response.status, &response.body)?;
    let next = body.pagination.next.and_then(|next| next.parse().ok());
    let items = body
        .domains
        .into_iter()
        .map(|item| Domain {
            name: one_line(&item.name),
            verified: item.verified.unwrap_or(false),
            redirect: item.redirect.map(|text| one_line(&text)),
        })
        .collect();
    Ok((items, next))
}
