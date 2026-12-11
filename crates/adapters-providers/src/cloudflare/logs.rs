//! Workers Logs through the observability query endpoint,
//! `POST /accounts/{account_id}/workers/observability/telemetry/query`
//! (https://developers.cloudflare.com/api/resources/workers/subresources/observability/subresources/telemetry/methods/query/).
//! The request body is built from that page's schema; it shows no full
//! example with values.

use super::wire::result;
use crate::https::Response;
use crate::model::{Level, LogLine, Window, LOG_MESSAGE_MAX};
use crate::text::{clean, one_line};
use crate::wire::{lenient_i64, status_code};
use crate::Error;
use serde::Deserialize;
use serde_json::json;

/// Events per query: the endpoint allows up to 2,000.
pub(super) const MAX_EVENTS: usize = 2000;

/// An ad-hoc `events` query for one Worker (`$metadata.service` is its
/// script name), newest events up to `limit`.
pub(super) fn query_body(script: &str, window: Window, limit: usize) -> String {
    json!({
        "queryId": "senvakara-worker-logs",
        "timeframe": { "from": window.from_ms(), "to": window.to_ms() },
        "view": "events",
        "limit": limit.clamp(1, MAX_EVENTS),
        "parameters": {
            "filters": [{
                "key": "$metadata.service",
                "type": "string",
                "operation": "eq",
                "value": script,
            }],
            "filterCombination": "and",
        },
    })
    .to_string()
}

/// `result.events.events[]` as log lines, oldest first.
pub(super) fn parse(response: &Response) -> Result<Vec<LogLine>, Error> {
    #[derive(Deserialize)]
    struct Result {
        #[serde(default)]
        events: Option<Events>,
    }
    #[derive(Deserialize)]
    struct Events {
        #[serde(default)]
        events: Vec<Event>,
    }
    #[derive(Deserialize)]
    struct Event {
        #[serde(default, deserialize_with = "lenient_i64")]
        timestamp: Option<i64>,
        #[serde(default, rename = "$metadata")]
        metadata: Option<Metadata>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Metadata {
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        error: Option<String>,
        #[serde(default)]
        level: Option<String>,
        #[serde(default)]
        service: Option<String>,
        #[serde(default)]
        url: Option<String>,
        #[serde(default, deserialize_with = "lenient_i64")]
        status_code: Option<i64>,
    }
    let (body, _) = result::<Result>(response)?;
    let mut lines: Vec<LogLine> = body
        .events
        .map(|events| events.events)
        .unwrap_or_default()
        .into_iter()
        .map(|event| {
            let metadata = event.metadata.unwrap_or(Metadata {
                message: None,
                error: None,
                level: None,
                service: None,
                url: None,
                status_code: None,
            });
            let text = metadata.message.or(metadata.error).unwrap_or_default();
            LogLine {
                time_ms: event.timestamp,
                level: Level::from_word(metadata.level.as_deref().unwrap_or("info")),
                message: clean(&text, LOG_MESSAGE_MAX),
                source: metadata.service.map(|text| one_line(&text)),
                path: metadata.url.map(|text| one_line(&text)),
                status: status_code(metadata.status_code),
            }
        })
        .collect();
    lines.sort_by_key(|line| line.time_ms);
    Ok(lines)
}
