//! The Management API's JSON read into our types. Shapes are from its
//! OpenAPI description (https://api.supabase.com/api/v1-json) and the
//! endpoint pages named in `supabase.rs`; the pages show no example
//! answers.

use super::{Health, Project, ProjectStatus, RequestCount, ServiceHealth};
use crate::api::RateLimit;
use crate::https::Response;
use crate::model::{Level, LogLine, LOG_MESSAGE_MAX};
use crate::text::{clean, one_line};
use crate::time::parse_ms;
use crate::wire::{json, lenient_i64, lenient_string, status_code};
use crate::Error;
use serde::Deserialize;
use serde_json::Value;

/// The error for a non-2xx answer. Errors carry `{"message"}` (seen on a
/// 401 without a valid token; the API documents no general error shape),
/// and a plan refusal `{"message", "error": {"code":
/// "entitlement_required"}}` (`PlanGateErrorBody` in the OpenAPI file).
pub(super) fn describe(response: &Response) -> Error {
    #[derive(Deserialize)]
    struct Body {
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        error: Option<Value>,
    }
    let body = serde_json::from_slice::<Body>(&response.body).ok();
    let message = body
        .as_ref()
        .and_then(|body| body.message.as_deref())
        .map(one_line)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "no reason given".into());
    let plan_gate = body
        .and_then(|body| body.error)
        .and_then(|error| error.get("code")?.as_str().map(str::to_owned))
        .is_some_and(|code| code == "entitlement_required");
    if plan_gate {
        return Error::PlanLimit(message);
    }
    Error::from_status(response.status, message)
}

/// `X-RateLimit-Limit`, `-Remaining` and `-Reset`, the last in seconds
/// until the reset (https://supabase.com/docs/reference/api/introduction).
pub(super) fn rate_limit(response: &Response, _now_epoch: u64) -> Option<RateLimit> {
    let number = |name: &str| response.header(name)?.trim().parse::<u64>().ok();
    let rate = RateLimit {
        limit: number("x-ratelimit-limit"),
        remaining: number("x-ratelimit-remaining"),
        reset_in_secs: number("x-ratelimit-reset"),
    };
    (rate != RateLimit::default()).then_some(rate)
}

/// `GET /v1/profile`: the user name, else the e-mail address.
pub(super) fn parse_profile(response: &Response) -> Result<String, Error> {
    #[derive(Deserialize)]
    struct Profile {
        #[serde(default)]
        username: Option<String>,
        #[serde(default)]
        primary_email: Option<String>,
    }
    let profile: Profile = json(response.status, &response.body)?;
    Ok(one_line(
        profile
            .username
            .filter(|name| !name.trim().is_empty())
            .or(profile.primary_email)
            .as_deref()
            .unwrap_or_default(),
    ))
}

/// `GET /v1/organizations`: the organisations' names.
pub(super) fn parse_organizations(response: &Response) -> Result<Vec<String>, Error> {
    #[derive(Deserialize)]
    struct Item {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        slug: Option<String>,
    }
    let items: Vec<Item> = json(response.status, &response.body)?;
    Ok(items
        .into_iter()
        .filter_map(|item| item.name.or(item.slug))
        .map(|name| one_line(&name))
        .collect())
}

pub(super) fn parse_projects(response: &Response) -> Result<Vec<Project>, Error> {
    #[derive(Deserialize)]
    struct Item {
        #[serde(rename = "ref")]
        reference: String,
        name: String,
        #[serde(default)]
        region: Option<String>,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        organization_slug: Option<String>,
        #[serde(default)]
        organization_id: Option<String>,
        #[serde(default)]
        created_at: Option<String>,
    }
    let items: Vec<Item> = json(response.status, &response.body)?;
    Ok(items
        .into_iter()
        .map(|item| Project {
            reference: one_line(&item.reference),
            name: one_line(&item.name),
            region: item.region.map(|text| one_line(&text)),
            status: project_status(item.status.as_deref().unwrap_or_default()),
            organization: item
                .organization_slug
                .or(item.organization_id)
                .map(|text| one_line(&text)),
            created_ms: item.created_at.as_deref().and_then(parse_ms),
        })
        .collect())
}

/// The project `status` enum of the OpenAPI file.
pub(super) fn project_status(word: &str) -> ProjectStatus {
    match word {
        "ACTIVE_HEALTHY" => ProjectStatus::Healthy,
        "ACTIVE_UNHEALTHY" => ProjectStatus::Unhealthy,
        "INACTIVE" => ProjectStatus::Paused,
        "COMING_UP" | "RESTORING" | "UPGRADING" | "PAUSING" | "RESTARTING" | "RESIZING"
        | "PROMOTING" | "RIGHTSIZING" | "GOING_DOWN" => ProjectStatus::Busy,
        "INIT_FAILED" | "RESTORE_FAILED" | "PAUSE_FAILED" => ProjectStatus::Failed,
        other => ProjectStatus::Other(one_line(other)),
    }
}

pub(super) fn parse_health(response: &Response) -> Result<Vec<ServiceHealth>, Error> {
    #[derive(Deserialize)]
    struct Item {
        name: String,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        error: Option<String>,
    }
    let items: Vec<Item> = json(response.status, &response.body)?;
    Ok(items
        .into_iter()
        .map(|item| ServiceHealth {
            service: one_line(&item.name),
            health: match item.status.as_deref().unwrap_or_default() {
                "ACTIVE_HEALTHY" => Health::Healthy,
                "UNHEALTHY" => Health::Unhealthy,
                "COMING_UP" => Health::ComingUp,
                other => Health::Other(one_line(other)),
            },
            error: item
                .error
                .map(|text| one_line(&text))
                .filter(|text| !text.is_empty()),
        })
        .collect())
}

/// `{result, error}` of the analytics endpoints; an `error` in a 200
/// answer (string or object) is a refusal of the query.
fn analytics_rows(response: &Response) -> Result<Vec<Value>, Error> {
    #[derive(Deserialize)]
    struct Body {
        #[serde(default)]
        result: Option<Vec<Value>>,
        #[serde(default)]
        error: Option<Value>,
    }
    let body: Body = json(response.status, &response.body)?;
    match body.error {
        None | Some(Value::Null) => Ok(body.result.unwrap_or_default()),
        Some(Value::String(text)) => Err(Error::Rejected(one_line(&text))),
        Some(other) => Err(Error::Rejected(one_line(
            other
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("the query failed"),
        ))),
    }
}

/// Rows of our log query (`id, timestamp, event_message, severity_text`,
/// plus `path` and `status` for edge logs) as log lines, oldest first.
pub(super) fn parse_logs(response: &Response, source: &str) -> Result<Vec<LogLine>, Error> {
    #[derive(Deserialize)]
    struct Row {
        #[serde(default)]
        timestamp: Option<Value>,
        #[serde(default, deserialize_with = "lenient_string")]
        event_message: Option<String>,
        #[serde(default, deserialize_with = "lenient_string")]
        severity_text: Option<String>,
        #[serde(default, deserialize_with = "lenient_string")]
        path: Option<String>,
        #[serde(default, deserialize_with = "lenient_i64")]
        status: Option<i64>,
    }
    let mut lines: Vec<LogLine> = analytics_rows(response)?
        .into_iter()
        .filter_map(|value| serde_json::from_value::<Row>(value).ok())
        .map(|row| LogLine {
            time_ms: row.timestamp.as_ref().and_then(timestamp_ms),
            level: Level::from_word(row.severity_text.as_deref().unwrap_or("info")),
            message: clean(
                row.event_message.as_deref().unwrap_or_default(),
                LOG_MESSAGE_MAX,
            ),
            source: Some(source.to_owned()),
            path: row
                .path
                .map(|text| one_line(&text))
                .filter(|text| !text.is_empty()),
            status: status_code(row.status),
        })
        .collect();
    lines.sort_by_key(|line| line.time_ms);
    Ok(lines)
}

/// A log timestamp in ms. The new logs endpoint does not document its
/// format, so an ISO string is read, and a number by its size: seconds,
/// milliseconds or microseconds since 1970.
pub(super) fn timestamp_ms(value: &Value) -> Option<i64> {
    match value {
        Value::String(text) => {
            parse_ms(text).or_else(|| text.trim().parse::<i64>().ok().map(scale))
        }
        Value::Number(number) => number.as_i64().map(scale),
        _ => None,
    }
}

fn scale(number: i64) -> i64 {
    match number.abs() {
        n if n >= 100_000_000_000_000 => number / 1000,
        n if n >= 100_000_000_000 => number,
        _ => number * 1000,
    }
}

/// `usage.api-counts`: requests per service per time bucket.
pub(super) fn parse_counts(response: &Response) -> Result<Vec<RequestCount>, Error> {
    #[derive(Deserialize)]
    struct Row {
        #[serde(default, deserialize_with = "lenient_string")]
        timestamp: Option<String>,
        #[serde(default, deserialize_with = "lenient_i64")]
        total_auth_requests: Option<i64>,
        #[serde(default, deserialize_with = "lenient_i64")]
        total_realtime_requests: Option<i64>,
        #[serde(default, deserialize_with = "lenient_i64")]
        total_rest_requests: Option<i64>,
        #[serde(default, deserialize_with = "lenient_i64")]
        total_storage_requests: Option<i64>,
    }
    let count = |value: Option<i64>| value.and_then(|n| u64::try_from(n).ok()).unwrap_or(0);
    let mut rows: Vec<RequestCount> = analytics_rows(response)?
        .into_iter()
        .filter_map(|value| serde_json::from_value::<Row>(value).ok())
        .map(|row| RequestCount {
            time_ms: row.timestamp.as_deref().and_then(parse_ms),
            auth: count(row.total_auth_requests),
            realtime: count(row.total_realtime_requests),
            rest: count(row.total_rest_requests),
            storage: count(row.total_storage_requests),
        })
        .collect();
    rows.sort_by_key(|row| row.time_ms);
    Ok(rows)
}

/// `usage.api-requests-count`: `result[0].count`.
pub(super) fn parse_total(response: &Response) -> Result<u64, Error> {
    #[derive(Deserialize)]
    struct Row {
        #[serde(default, deserialize_with = "lenient_i64")]
        count: Option<i64>,
    }
    let rows = analytics_rows(response)?;
    let row = rows
        .into_iter()
        .next()
        .and_then(|value| serde_json::from_value::<Row>(value).ok());
    Ok(row
        .and_then(|row| row.count)
        .and_then(|count| u64::try_from(count).ok())
        .unwrap_or(0))
}
