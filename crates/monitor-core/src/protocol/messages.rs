//! JSON payloads of REQUEST, RESPONSE and CHUNK frames.
//!
//! A request is `{"method": "...", "params": {...}}`. Unknown fields are
//! ignored and optional fields have defaults, so a newer desktop and an older
//! agent of the same protocol version can add fields without a new version.
//!
//! | Method         | Params               | Answer                       |
//! |----------------|----------------------|------------------------------|
//! | `agent.info`   | none                 | RESPONSE [`AgentInfo`]       |
//! | `series.list`  | none                 | RESPONSE [`SeriesList`]      |
//! | `series.read`  | [`SeriesReadParams`] | CHUNK [`SeriesChunk`]s, END  |
//! | `events.since` | [`EventsSinceParams`]| RESPONSE [`EventsPage`]      |
//! | `rules.put`    | [`RulesPutParams`]   | RESPONSE [`RulesPutAnswer`]  |
//! | `rules.get`    | none                 | RESPONSE [`RulesGetAnswer`]  |
//! | `alerts.ack`   | [`AlertAckParams`]   | RESPONSE [`AlertChangeAnswer`] |
//! | `alerts.mute`  | [`AlertMuteParams`]  | RESPONSE [`AlertChangeAnswer`] |
//! | `sources.put`  | [`SourcesPutParams`] | RESPONSE [`SourcesPutAnswer`] |
//! | `sources.get`  | none                 | RESPONSE [`SourcesGetAnswer`] |
//! | `logs.search`  | [`LogsSearchParams`] | CHUNK [`LogsChunk`]s, END     |
//! | `logs.recent`  | [`LogsRecentParams`] | RESPONSE [`LogsRecent`]       |
//! | `containers.list` | none              | RESPONSE [`super::ContainersAnswer`] |
//!
//! `rules.put`, `alerts.ack`, `alerts.mute` and `sources.put` are writes:
//! their params carry the per-host secret (`auth`).

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::binary::PayloadError;
use super::{
    AlertAckParams, AlertMuteParams, ErrorCode, Frame, Kind, LogsRecentParams, LogsSearchParams,
    RulesPutParams, SourcesPutParams, VersionRange,
};
use crate::model::Unit;

/// Most events one `events.since` answer carries.
pub const MAX_EVENTS_PER_PAGE: u32 = 500;

/// A request the agent understands in this protocol version.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    AgentInfo,
    SeriesList,
    SeriesRead(SeriesReadParams),
    EventsSince(EventsSinceParams),
    RulesPut(RulesPutParams),
    RulesGet,
    AlertAck(AlertAckParams),
    AlertMute(AlertMuteParams),
    SourcesPut(SourcesPutParams),
    SourcesGet,
    LogsSearch(LogsSearchParams),
    LogsRecent(LogsRecentParams),
    /// The containers seen through the Docker gate (MON-IMPL-47).
    ContainersList,
    /// A `hub.*` method (`docs/API.md` §13).
    Hub(super::HubRequest),
}

/// A REQUEST payload that cannot be turned into a [`Request`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RequestError {
    #[error("the request is not a JSON object with a method: {0}")]
    NotJson(String),
    #[error("unknown method {0:?}")]
    UnknownMethod(String),
    #[error("bad params for {method}: {reason}")]
    BadParams { method: String, reason: String },
}

impl RequestError {
    /// The code an ERROR frame carries for this failure.
    pub fn code(&self) -> ErrorCode {
        match self {
            RequestError::NotJson(_) | RequestError::BadParams { .. } => ErrorCode::BadParams,
            RequestError::UnknownMethod(_) => ErrorCode::UnknownMethod,
        }
    }
}

#[derive(Deserialize)]
struct RawRequest {
    method: String,
    #[serde(default)]
    params: Value,
}

impl Request {
    pub fn method(&self) -> &'static str {
        match self {
            Request::AgentInfo => "agent.info",
            Request::SeriesList => "series.list",
            Request::SeriesRead(_) => "series.read",
            Request::EventsSince(_) => "events.since",
            Request::RulesPut(_) => "rules.put",
            Request::RulesGet => "rules.get",
            Request::AlertAck(_) => "alerts.ack",
            Request::AlertMute(_) => "alerts.mute",
            Request::SourcesPut(_) => "sources.put",
            Request::SourcesGet => "sources.get",
            Request::LogsSearch(_) => "logs.search",
            Request::LogsRecent(_) => "logs.recent",
            Request::ContainersList => "containers.list",
            Request::Hub(request) => request.method(),
        }
    }

    /// The request as a REQUEST payload.
    pub fn to_json(&self) -> Vec<u8> {
        let params = match self {
            Request::AgentInfo
            | Request::SeriesList
            | Request::RulesGet
            | Request::SourcesGet
            | Request::ContainersList => json!({}),
            Request::SeriesRead(params) => json!(params),
            Request::EventsSince(params) => json!(params),
            Request::RulesPut(params) => json!(params),
            Request::AlertAck(params) => json!(params),
            Request::AlertMute(params) => json!(params),
            Request::SourcesPut(params) => json!(params),
            Request::LogsSearch(params) => json!(params),
            Request::LogsRecent(params) => json!(params),
            Request::Hub(request) => request.params(),
        };
        json!({ "method": self.method(), "params": params })
            .to_string()
            .into_bytes()
    }

    /// The request as a REQUEST frame with id `id`.
    pub fn to_frame(&self, id: u32) -> Frame {
        Frame::new(Kind::Request, id, self.to_json())
    }

    /// Reads a REQUEST payload. Params of methods that take none are
    /// ignored.
    pub fn from_json(payload: &[u8]) -> Result<Self, RequestError> {
        let raw: RawRequest = serde_json::from_slice(payload)
            .map_err(|error| RequestError::NotJson(error.to_string()))?;
        let params = if raw.params.is_null() {
            json!({})
        } else {
            raw.params
        };
        match raw.method.as_str() {
            "agent.info" => Ok(Request::AgentInfo),
            "series.list" => Ok(Request::SeriesList),
            "series.read" => typed_params("series.read", params).map(Request::SeriesRead),
            "events.since" => typed_params("events.since", params).map(Request::EventsSince),
            "rules.put" => typed_params("rules.put", params).map(Request::RulesPut),
            "rules.get" => Ok(Request::RulesGet),
            "alerts.ack" => typed_params("alerts.ack", params).map(Request::AlertAck),
            "alerts.mute" => typed_params("alerts.mute", params).map(Request::AlertMute),
            "sources.put" => typed_params("sources.put", params).map(Request::SourcesPut),
            "sources.get" => Ok(Request::SourcesGet),
            "logs.search" => typed_params("logs.search", params).map(Request::LogsSearch),
            "logs.recent" => typed_params("logs.recent", params).map(Request::LogsRecent),
            "containers.list" => Ok(Request::ContainersList),
            hub if hub.starts_with("hub.") => {
                super::HubRequest::parse(hub, params).map(Request::Hub)
            }
            _ => Err(RequestError::UnknownMethod(raw.method)),
        }
    }
}

fn typed_params<T: DeserializeOwned>(method: &str, params: Value) -> Result<T, RequestError> {
    serde_json::from_value(params).map_err(|error| RequestError::BadParams {
        method: method.to_string(),
        reason: error.to_string(),
    })
}

/// A value as a RESPONSE or CHUNK payload.
///
/// Fails only for a value serde cannot write as JSON, which none of the
/// types of this module are.
pub fn to_payload<T: Serialize>(value: &T) -> Result<Vec<u8>, PayloadError> {
    serde_json::to_vec(value).map_err(|error| PayloadError::Json(error.to_string()))
}

/// Reads a RESPONSE or CHUNK payload as `T`.
pub fn from_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<T, PayloadError> {
    serde_json::from_slice(payload).map_err(|error| PayloadError::Json(error.to_string()))
}

/// A switchable job of the agent (`MONITORING.md` §5.1 and §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Host and service metrics, logs and rules of this host.
    Collector,
    /// Uptime checks run from this host (the hub).
    HubUptime,
    /// Error intake from Sentry SDKs (the hub).
    HubErrors,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::Collector => "collector",
            Role::HubUptime => "hub_uptime",
            Role::HubErrors => "hub_errors",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Role::Collector, Role::HubUptime, Role::HubErrors]
            .into_iter()
            .find(|role| role.name() == name)
    }
}

/// Answer to `agent.info`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentInfo {
    /// Version of the agent binary.
    pub version: String,
    pub protocol: VersionRange,
    pub roles: Vec<Role>,
    pub uptime_secs: u64,
    pub sample_interval_secs: u32,
    pub store: StoreInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreInfo {
    /// Bytes the store uses now.
    pub bytes: u64,
    /// The disk cap the store is pruned to.
    pub cap_bytes: u64,
    /// Series the store knows by name.
    pub series: u32,
}

/// Answer to `series.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeriesList {
    pub series: Vec<SeriesEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeriesEntry {
    /// The normalised name the collector reported it under.
    pub name: String,
    /// Unix seconds of the first and the latest sample.
    pub first_seen: i64,
    pub last_seen: i64,
    /// The unit of the values, from [`super::series_unit`]; absent for a
    /// name no table knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<Unit>,
    /// Stored values are the measurement times this (MON-IMPL-35).
    #[serde(default = "one")]
    pub scale: u32,
}

fn one() -> u32 {
    1
}

/// A tier of the agent's store (`MONITORING.md` §5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tier {
    /// Samples as collected (15 s by default), kept 48 h.
    #[serde(rename = "raw")]
    Raw,
    /// One-minute roll-ups, kept 14 days.
    #[serde(rename = "1m")]
    Minute,
    /// Fifteen-minute roll-ups, kept 180 days.
    #[serde(rename = "15m")]
    QuarterHour,
}

/// The tier a `series.read` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TierChoice {
    /// The finest tier that still holds data at `from`.
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "raw")]
    Raw,
    #[serde(rename = "1m")]
    Minute,
    #[serde(rename = "15m")]
    QuarterHour,
}

/// Params of `series.read`: the points of one series with `from <= ts <=
/// to`, Unix seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeriesReadParams {
    pub name: String,
    pub from: i64,
    pub to: i64,
    #[serde(default)]
    pub tier: TierChoice,
}

/// One CHUNK of a `series.read` answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeriesChunk {
    pub tier: Tier,
    /// Seconds between two points of this tier.
    pub step_secs: u32,
    pub points: Vec<Point>,
}

/// One point, on the wire as `[ts, min, max, mean, count]`. A raw sample
/// has `min == max == mean` and `count == 1`; a roll-up covers `count`
/// samples starting at `ts`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "PointArray", into = "PointArray")]
pub struct Point {
    pub ts: i64,
    pub min: i64,
    pub max: i64,
    pub mean: f64,
    pub count: u32,
}

type PointArray = (i64, i64, i64, f64, u32);

impl From<PointArray> for Point {
    fn from((ts, min, max, mean, count): PointArray) -> Self {
        Self {
            ts,
            min,
            max,
            mean,
            count,
        }
    }
}

impl From<Point> for PointArray {
    fn from(point: Point) -> Self {
        (point.ts, point.min, point.max, point.mean, point.count)
    }
}

/// Params of `events.since`: events after `cursor` (0 for all), at most
/// `limit` of them (capped at [`MAX_EVENTS_PER_PAGE`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsSinceParams {
    #[serde(default)]
    pub cursor: u64,
    #[serde(default = "default_event_limit")]
    pub limit: u32,
}

fn default_event_limit() -> u32 {
    MAX_EVENTS_PER_PAGE
}

/// Answer to `events.since`. Ask again with `next_cursor` until `events`
/// comes back empty.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventsPage {
    pub events: Vec<Event>,
    pub next_cursor: u64,
    /// Events after the cursor that were pruned before they were read
    /// (count and age caps); 0 when none was lost.
    #[serde(default)]
    pub dropped: u64,
    /// The cursor is past every event this store ever recorded (the store
    /// was replaced): the answer starts from the first event kept.
    #[serde(default)]
    pub cursor_reset: bool,
}

/// Something the agent recorded: a rule that fired or resolved, a restart.
/// The kinds and bodies are defined by the tasks that raise them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Increasing per agent store; the cursor of `events.since`.
    pub seq: u64,
    pub ts: i64,
    pub kind: String,
    pub body: Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_round_trip_through_json() {
        let requests = [
            Request::AgentInfo,
            Request::SeriesList,
            Request::SeriesRead(SeriesReadParams {
                name: "host.cpu.user".into(),
                from: 10,
                to: 20,
                tier: TierChoice::Minute,
            }),
            Request::EventsSince(EventsSinceParams {
                cursor: 7,
                limit: 10,
            }),
            Request::RulesGet,
            Request::SourcesGet,
            Request::ContainersList,
            Request::LogsRecent(LogsRecentParams {
                source: "web".into(),
            }),
            Request::LogsSearch(LogsSearchParams {
                query: "level>=error".into(),
                sources: vec!["web".into()],
                from: 10,
                to: 20,
                max_lines: 50,
            }),
            Request::SourcesPut(SourcesPutParams {
                auth: super::super::WriteAuth {
                    secret: "ab".repeat(32),
                },
                version: 2,
                sources: vec![super::super::LogSource {
                    id: "web".into(),
                    app: "shop".into(),
                    component: "nginx".into(),
                    target: super::super::SourceTarget::File {
                        path: "/var/log/nginx/access.log".into(),
                        access: true,
                    },
                }],
            }),
            Request::AlertAck(AlertAckParams {
                auth: super::super::WriteAuth {
                    secret: "ab".repeat(32),
                },
                rule: crate::rules::RuleId::new("r"),
                subject: Some(crate::rules::SubjectId::new("host")),
            }),
        ];
        for request in requests {
            assert_eq!(Request::from_json(&request.to_json()), Ok(request));
        }
    }

    #[test]
    fn a_rule_push_reads_back_with_its_rules_and_an_unmute_needs_no_time() {
        let scope = crate::rules::Scope::Component {
            component: crate::rules::SubjectId::new("web-1"),
        };
        let rules = crate::rules::default_rules(&crate::rules::KindKey::new("host"), &scope)
            .into_iter()
            .map(|rule| super::super::HostRule {
                rule,
                subjects: None,
            })
            .collect();
        let put = Request::RulesPut(RulesPutParams {
            auth: super::super::WriteAuth {
                secret: "ab".repeat(32),
            },
            version: 3,
            rules,
        });
        assert_eq!(Request::from_json(&put.to_json()), Ok(put));
        let json = br#"{"method":"alerts.mute","params":{"auth":{"secret":"x"},"rule":"r"}}"#;
        let Ok(Request::AlertMute(mute)) = Request::from_json(json) else {
            panic!("not parsed");
        };
        assert_eq!((mute.subject, mute.until_ms), (None, None));
    }

    #[test]
    fn unknown_fields_are_ignored_and_defaults_fill_missing_ones() {
        let json =
            br#"{"method":"series.read","params":{"name":"a","from":1,"to":2,"later":true},"x":1}"#;
        let Ok(Request::SeriesRead(params)) = Request::from_json(json) else {
            panic!("not parsed");
        };
        assert_eq!(params.tier, TierChoice::Auto);
        let json = br#"{"method":"events.since"}"#;
        assert_eq!(
            Request::from_json(json),
            Ok(Request::EventsSince(EventsSinceParams {
                cursor: 0,
                limit: MAX_EVENTS_PER_PAGE
            }))
        );
    }

    #[test]
    fn bad_requests_name_what_is_wrong() {
        let error = Request::from_json(b"not json").unwrap_err();
        assert_eq!(error.code(), ErrorCode::BadParams);
        let error = Request::from_json(br#"{"method":"rules.drop"}"#).unwrap_err();
        assert_eq!(error, RequestError::UnknownMethod("rules.drop".into()));
        assert_eq!(error.code(), ErrorCode::UnknownMethod);
        let error =
            Request::from_json(br#"{"method":"series.read","params":{"name":"a"}}"#).unwrap_err();
        assert!(
            matches!(error, RequestError::BadParams { ref method, .. } if method == "series.read")
        );
    }

    #[test]
    fn a_point_travels_as_a_five_element_array() {
        let point = Point {
            ts: 60,
            min: 1,
            max: 9,
            mean: 4.5,
            count: 4,
        };
        let json = serde_json::to_string(&point).unwrap();
        assert_eq!(json, "[60,1,9,4.5,4]");
        assert_eq!(serde_json::from_str::<Point>(&json).unwrap(), point);
        let chunk: SeriesChunk =
            from_payload(br#"{"tier":"15m","step_secs":900,"points":[[0,1,2,1.5,2]]}"#).unwrap();
        assert_eq!(chunk.tier, Tier::QuarterHour);
    }

    #[test]
    fn roles_have_stable_names() {
        for role in [Role::Collector, Role::HubUptime, Role::HubErrors] {
            assert_eq!(Role::from_name(role.name()), Some(role));
            assert_eq!(json!(role), json!(role.name()));
        }
        assert_eq!(Role::from_name("hub"), None);
    }
}
