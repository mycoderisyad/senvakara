//! The GraphQL Analytics API: one endpoint,
//! `POST https://api.cloudflare.com/client/v4/graphql` with
//! `{"query", "variables"}` (https://developers.cloudflare.com/analytics/graphql-api/).
//! Each query below is the documentation's example on one line, with ids
//! and times only ever passed as variables.

use super::{FirewallEvent, TrafficPoint, WorkerPoint};
use crate::https::Response;
use crate::model::Window;
use crate::text::one_line;
use crate::time::{format_secs, parse_ms};
use crate::wire::{json, lenient_f64, lenient_i64};
use crate::Error;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::json;

pub(super) const PATH: &str = "/client/v4/graphql";

/// Workers requests, errors, subrequests and CPU-time quantiles
/// (https://developers.cloudflare.com/analytics/graphql-api/tutorials/querying-workers-metrics/),
/// with 1,000 rows instead of the example's 100.
const WORKERS: &str = "query GetWorkersAnalytics($accountTag: string, $datetimeStart: string, $datetimeEnd: string, $scriptName: string) { viewer { accounts(filter: {accountTag: $accountTag}) { workersInvocationsAdaptive(limit: 1000, filter: {scriptName: $scriptName, datetime_geq: $datetimeStart, datetime_leq: $datetimeEnd}) { sum { subrequests requests errors } quantiles { cpuTimeP50 cpuTimeP99 } dimensions { datetime scriptName status } } } } }";

/// Zone requests, visits and bytes per hour
/// (https://developers.cloudflare.com/analytics/graphql-api/tutorials/end-customer-analytics/;
/// `count` as in https://developers.cloudflare.com/analytics/graphql-api/getting-started/querying-basics/).
const TRAFFIC: &str = "query RequestsAndDataTransferByHostname($zoneTag: string, $filter: filter) { viewer { zones(filter: {zoneTag: $zoneTag}) { httpRequestsAdaptiveGroups(limit: 1000, filter: $filter) { count sum { visits edgeResponseBytes } dimensions { datetimeHour } } } } }";

/// The newest firewall events of a zone, available on every plan
/// (https://developers.cloudflare.com/analytics/graphql-api/tutorials/querying-firewall-events/).
const FIREWALL: &str = "query ListFirewallEvents($zoneTag: string, $filter: FirewallEventsAdaptiveFilter_InputObject) { viewer { zones(filter: { zoneTag: $zoneTag }) { firewallEventsAdaptive(filter: $filter, limit: 100, orderBy: [datetime_DESC]) { action clientAsn clientCountryName clientIP clientRequestPath clientRequestQuery datetime source userAgent } } } }";

pub(super) fn workers_body(account: &str, script: &str, window: Window) -> String {
    json!({
        "query": WORKERS,
        "variables": {
            "accountTag": account,
            "datetimeStart": format_secs(window.from_ms()),
            "datetimeEnd": format_secs(window.to_ms()),
            "scriptName": script,
        }
    })
    .to_string()
}

pub(super) fn traffic_body(zone: &str, window: Window) -> String {
    json!({
        "query": TRAFFIC,
        "variables": {
            "zoneTag": zone,
            "filter": {
                "datetime_geq": format_secs(window.from_ms()),
                "datetime_lt": format_secs(window.to_ms()),
            },
        }
    })
    .to_string()
}

pub(super) fn firewall_body(zone: &str, window: Window) -> String {
    json!({
        "query": FIREWALL,
        "variables": {
            "zoneTag": zone,
            "filter": {
                "datetime_geq": format_secs(window.from_ms()),
                "datetime_leq": format_secs(window.to_ms()),
            },
        }
    })
    .to_string()
}

/// `data` of a GraphQL answer; its `errors` as an [`Error`].
fn data<T: DeserializeOwned>(response: &Response) -> Result<T, Error> {
    #[derive(Deserialize)]
    struct Answer<T> {
        data: Option<T>,
        #[serde(default)]
        errors: Option<Vec<Problem>>,
    }
    #[derive(Deserialize)]
    struct Problem {
        #[serde(default)]
        message: Option<String>,
    }
    let answer: Answer<T> = json(response.status, &response.body)?;
    if let Some(problem) = answer.errors.unwrap_or_default().into_iter().next() {
        return Err(problem_error(&one_line(
            problem.message.as_deref().unwrap_or("no reason given"),
        )));
    }
    answer
        .data
        .ok_or_else(|| Error::unreadable(response.status, "the answer holds no data"))
}

/// A GraphQL error message as an [`Error`]. The documentation quotes
/// "does not have access to the path" for a dataset the plan lacks; the
/// shape of other errors is not documented.
pub(super) fn problem_error(message: &str) -> Error {
    let lower = message.to_ascii_lowercase();
    if lower.contains("does not have access to the path") {
        Error::PlanLimit(message.into())
    } else if lower.contains("not authorized") || lower.contains("authz") {
        Error::MissingPermission(message.into())
    } else {
        Error::Rejected(message.into())
    }
}

#[derive(Deserialize)]
struct Viewer<T> {
    viewer: T,
}

pub(super) fn parse_workers(response: &Response) -> Result<Vec<WorkerPoint>, Error> {
    #[derive(Deserialize)]
    struct Accounts {
        #[serde(default)]
        accounts: Vec<Account>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Account {
        #[serde(default)]
        workers_invocations_adaptive: Vec<Row>,
    }
    #[derive(Deserialize)]
    struct Row {
        #[serde(default)]
        dimensions: Option<Dimensions>,
        #[serde(default)]
        quantiles: Option<Quantiles>,
        #[serde(default)]
        sum: Option<Sum>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Dimensions {
        #[serde(default)]
        datetime: Option<String>,
        #[serde(default)]
        script_name: Option<String>,
        #[serde(default)]
        status: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Quantiles {
        #[serde(default, deserialize_with = "lenient_f64")]
        cpu_time_p50: Option<f64>,
        #[serde(default, deserialize_with = "lenient_f64")]
        cpu_time_p99: Option<f64>,
    }
    #[derive(Deserialize)]
    struct Sum {
        #[serde(default, deserialize_with = "lenient_i64")]
        requests: Option<i64>,
        #[serde(default, deserialize_with = "lenient_i64")]
        errors: Option<i64>,
        #[serde(default, deserialize_with = "lenient_i64")]
        subrequests: Option<i64>,
    }
    let viewer: Viewer<Accounts> = data(response)?;
    let mut points: Vec<WorkerPoint> = viewer
        .viewer
        .accounts
        .into_iter()
        .flat_map(|account| account.workers_invocations_adaptive)
        .map(|row| {
            let dimensions = row.dimensions;
            let quantiles = row.quantiles;
            let sum = row.sum;
            let count = |value: Option<i64>| value.and_then(|n| u64::try_from(n).ok()).unwrap_or(0);
            WorkerPoint {
                time_ms: dimensions
                    .as_ref()
                    .and_then(|d| d.datetime.as_deref())
                    .and_then(parse_ms),
                script: dimensions
                    .as_ref()
                    .and_then(|d| d.script_name.as_deref())
                    .map(one_line)
                    .unwrap_or_default(),
                status: dimensions
                    .as_ref()
                    .and_then(|d| d.status.as_deref())
                    .map(one_line)
                    .unwrap_or_default(),
                requests: count(sum.as_ref().and_then(|s| s.requests)),
                errors: count(sum.as_ref().and_then(|s| s.errors)),
                subrequests: count(sum.as_ref().and_then(|s| s.subrequests)),
                cpu_time_p50: quantiles.as_ref().and_then(|q| q.cpu_time_p50),
                cpu_time_p99: quantiles.as_ref().and_then(|q| q.cpu_time_p99),
            }
        })
        .collect();
    points.sort_by_key(|point| point.time_ms);
    Ok(points)
}

pub(super) fn parse_traffic(response: &Response) -> Result<Vec<TrafficPoint>, Error> {
    #[derive(Deserialize)]
    struct Zones {
        #[serde(default)]
        zones: Vec<ZoneRows>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ZoneRows {
        #[serde(default)]
        http_requests_adaptive_groups: Vec<Row>,
    }
    #[derive(Deserialize)]
    struct Row {
        #[serde(default, deserialize_with = "lenient_i64")]
        count: Option<i64>,
        #[serde(default)]
        sum: Option<Sum>,
        #[serde(default)]
        dimensions: Option<Dimensions>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Sum {
        #[serde(default, deserialize_with = "lenient_i64")]
        visits: Option<i64>,
        #[serde(default, deserialize_with = "lenient_i64")]
        edge_response_bytes: Option<i64>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Dimensions {
        #[serde(default)]
        datetime_hour: Option<String>,
    }
    let viewer: Viewer<Zones> = data(response)?;
    let unsigned = |value: Option<i64>| value.and_then(|n| u64::try_from(n).ok());
    let mut points: Vec<TrafficPoint> = viewer
        .viewer
        .zones
        .into_iter()
        .flat_map(|zone| zone.http_requests_adaptive_groups)
        .map(|row| TrafficPoint {
            hour_ms: row
                .dimensions
                .and_then(|d| d.datetime_hour)
                .as_deref()
                .and_then(parse_ms),
            requests: unsigned(row.count),
            visits: unsigned(row.sum.as_ref().and_then(|s| s.visits)),
            bytes: unsigned(row.sum.as_ref().and_then(|s| s.edge_response_bytes)),
        })
        .collect();
    points.sort_by_key(|point| point.hour_ms);
    Ok(points)
}

pub(super) fn parse_firewall(response: &Response) -> Result<Vec<FirewallEvent>, Error> {
    #[derive(Deserialize)]
    struct Zones {
        #[serde(default)]
        zones: Vec<ZoneRows>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ZoneRows {
        #[serde(default)]
        firewall_events_adaptive: Vec<Row>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Row {
        #[serde(default)]
        action: Option<String>,
        #[serde(default)]
        client_country_name: Option<String>,
        #[serde(default, rename = "clientIP")]
        client_ip: Option<String>,
        #[serde(default)]
        client_request_path: Option<String>,
        #[serde(default)]
        datetime: Option<String>,
        #[serde(default)]
        source: Option<String>,
        #[serde(default)]
        user_agent: Option<String>,
    }
    let viewer: Viewer<Zones> = data(response)?;
    let text = |value: Option<String>| value.map(|text| one_line(&text)).unwrap_or_default();
    Ok(viewer
        .viewer
        .zones
        .into_iter()
        .flat_map(|zone| zone.firewall_events_adaptive)
        .map(|row| FirewallEvent {
            time_ms: row.datetime.as_deref().and_then(parse_ms),
            action: text(row.action),
            source: text(row.source),
            client_ip: text(row.client_ip),
            country: text(row.client_country_name),
            path: text(row.client_request_path),
            user_agent: text(row.user_agent),
        })
        .collect())
}
