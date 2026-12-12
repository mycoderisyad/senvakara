//! Requests of the hub roles (`hub_uptime`, `hub_errors`; MONITORING.md
//! §5.2 and §7, `docs/API.md` §13).
//!
//! Every hub method starts with `hub.`. Read methods are open to whoever
//! may use the agent's socket; write methods carry the per-host secret in
//! `auth` ([`WriteAuth`]) like every write request of the protocol. The
//! agent forwards them to the hub's own service (ADR-057), except the
//! internal `hub.notices.since` ([`HubRequest::is_internal`]).

mod errors;
mod notices;
mod sourcemaps;
mod uptime;

pub use errors::{
    DsnParts, EventFull, EventQuery, EventSummary, IssueAction, IssueDetail, IssueQuery, IssueRow,
    IssueSort, IssueStateSet, IssuesChunk, IssuesQuery, KeyAdd, KeyRemove, ProjectCreate,
    ProjectDelete, ProjectList, ProjectRow, MAX_EVENTS_PER_ISSUE, MAX_ISSUES_PER_LIST,
    MAX_ISSUE_OFFSET, MAX_ISSUE_TEXT, MAX_KEYS, MAX_PROJECTS,
};
pub use notices::{NoticesPage, NoticesQuery, MAX_NOTICES_PER_PAGE};
pub use sourcemaps::{
    ReleaseMaps, SourceMapRow, SourceMapsDelete, SourceMapsList, SourceMapsQuery, UploadToken,
    UploadTokenNew, MAX_MAPS_PER_LIST,
};
pub use uptime::{
    AvailabilityAnswer, AvailabilityQuery, BodyMatch, CheckSpec, CheckStatus, ChecksList,
    ChecksPut, HourRow, HttpMethod, HttpTarget, IncidentRow, IncidentsPage, IncidentsQuery,
    MaintenanceEntry, MaintenanceList, MaintenancePut, ResultsChunk, ResultsRead, ResultsTier,
    StatusList, Target, MAX_CHECKS, MAX_INCIDENTS_PER_PAGE,
};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{RequestError, WriteAuth};
use crate::rules;

/// A request for the hub.
#[derive(Debug, Clone, PartialEq)]
pub enum HubRequest {
    ChecksPut(ChecksPut),
    ChecksGet,
    Status,
    ResultsRead(ResultsRead),
    Incidents(IncidentsQuery),
    Availability(AvailabilityQuery),
    MaintenancePut(MaintenancePut),
    MaintenanceGet,
    Signals,
    ProjectsCreate(ProjectCreate),
    ProjectsList,
    ProjectsDelete(ProjectDelete),
    ProjectsKeyAdd(KeyAdd),
    ProjectsKeyRemove(KeyRemove),
    IssuesList(IssuesQuery),
    IssuesGet(IssueQuery),
    EventsGet(EventQuery),
    IssuesSetState(IssueStateSet),
    SourceMapsToken(UploadTokenNew),
    SourceMapsList(SourceMapsQuery),
    SourceMapsDelete(SourceMapsDelete),
    /// Internal: the agent collects the hub's notices (ADR-057).
    NoticesSince(NoticesQuery),
}

impl HubRequest {
    pub fn method(&self) -> &'static str {
        match self {
            HubRequest::ChecksPut(_) => "hub.checks.put",
            HubRequest::ChecksGet => "hub.checks.get",
            HubRequest::Status => "hub.status",
            HubRequest::ResultsRead(_) => "hub.results.read",
            HubRequest::Incidents(_) => "hub.incidents",
            HubRequest::Availability(_) => "hub.availability",
            HubRequest::MaintenancePut(_) => "hub.maintenance.put",
            HubRequest::MaintenanceGet => "hub.maintenance.get",
            HubRequest::Signals => "hub.signals",
            HubRequest::ProjectsCreate(_) => "hub.projects.create",
            HubRequest::ProjectsList => "hub.projects.list",
            HubRequest::ProjectsDelete(_) => "hub.projects.delete",
            HubRequest::ProjectsKeyAdd(_) => "hub.projects.key_add",
            HubRequest::ProjectsKeyRemove(_) => "hub.projects.key_remove",
            HubRequest::IssuesList(_) => "hub.issues.list",
            HubRequest::IssuesGet(_) => "hub.issues.get",
            HubRequest::EventsGet(_) => "hub.events.get",
            HubRequest::IssuesSetState(_) => "hub.issues.set_state",
            HubRequest::SourceMapsToken(_) => "hub.sourcemaps.token",
            HubRequest::SourceMapsList(_) => "hub.sourcemaps.list",
            HubRequest::SourceMapsDelete(_) => "hub.sourcemaps.delete",
            HubRequest::NoticesSince(_) => "hub.notices.since",
        }
    }

    /// Whether only the agent may send it, on the hub's socket; the agent
    /// refuses it from the desktop.
    pub fn is_internal(&self) -> bool {
        matches!(self, HubRequest::NoticesSince(_))
    }

    /// The secret of a write request; `None` for a read request.
    pub fn auth(&self) -> Option<&WriteAuth> {
        match self {
            HubRequest::ChecksPut(params) => Some(&params.auth),
            HubRequest::MaintenancePut(params) => Some(&params.auth),
            HubRequest::ProjectsCreate(params) => Some(&params.auth),
            HubRequest::ProjectsDelete(params) => Some(&params.auth),
            HubRequest::ProjectsKeyAdd(params) => Some(&params.auth),
            HubRequest::ProjectsKeyRemove(params) => Some(&params.auth),
            HubRequest::IssuesSetState(params) => Some(&params.auth),
            HubRequest::SourceMapsToken(params) => Some(&params.auth),
            HubRequest::SourceMapsDelete(params) => Some(&params.auth),
            _ => None,
        }
    }

    /// The params as JSON, for the REQUEST payload.
    pub fn params(&self) -> Value {
        match self {
            HubRequest::ChecksPut(params) => json!(params),
            HubRequest::ResultsRead(params) => json!(params),
            HubRequest::Incidents(params) => json!(params),
            HubRequest::Availability(params) => json!(params),
            HubRequest::MaintenancePut(params) => json!(params),
            HubRequest::ProjectsCreate(params) => json!(params),
            HubRequest::ProjectsDelete(params) => json!(params),
            HubRequest::ProjectsKeyAdd(params) => json!(params),
            HubRequest::ProjectsKeyRemove(params) => json!(params),
            HubRequest::IssuesList(params) => json!(params),
            HubRequest::IssuesGet(params) => json!(params),
            HubRequest::EventsGet(params) => json!(params),
            HubRequest::IssuesSetState(params) => json!(params),
            HubRequest::SourceMapsToken(params) => json!(params),
            HubRequest::SourceMapsList(params) => json!(params),
            HubRequest::SourceMapsDelete(params) => json!(params),
            HubRequest::NoticesSince(params) => json!(params),
            HubRequest::ChecksGet
            | HubRequest::Status
            | HubRequest::MaintenanceGet
            | HubRequest::Signals
            | HubRequest::ProjectsList => json!({}),
        }
    }

    /// Reads the params of hub method `method`.
    pub fn parse(method: &str, params: Value) -> Result<Self, RequestError> {
        Ok(match method {
            "hub.checks.put" => HubRequest::ChecksPut(typed(method, params)?),
            "hub.checks.get" => HubRequest::ChecksGet,
            "hub.status" => HubRequest::Status,
            "hub.results.read" => HubRequest::ResultsRead(typed(method, params)?),
            "hub.incidents" => HubRequest::Incidents(typed(method, params)?),
            "hub.availability" => HubRequest::Availability(typed(method, params)?),
            "hub.maintenance.put" => HubRequest::MaintenancePut(typed(method, params)?),
            "hub.maintenance.get" => HubRequest::MaintenanceGet,
            "hub.signals" => HubRequest::Signals,
            "hub.projects.create" => HubRequest::ProjectsCreate(typed(method, params)?),
            "hub.projects.list" => HubRequest::ProjectsList,
            "hub.projects.delete" => HubRequest::ProjectsDelete(typed(method, params)?),
            "hub.projects.key_add" => HubRequest::ProjectsKeyAdd(typed(method, params)?),
            "hub.projects.key_remove" => HubRequest::ProjectsKeyRemove(typed(method, params)?),
            "hub.issues.list" => HubRequest::IssuesList(typed(method, params)?),
            "hub.issues.get" => HubRequest::IssuesGet(typed(method, params)?),
            "hub.events.get" => HubRequest::EventsGet(typed(method, params)?),
            "hub.issues.set_state" => HubRequest::IssuesSetState(typed(method, params)?),
            "hub.sourcemaps.token" => HubRequest::SourceMapsToken(typed(method, params)?),
            "hub.sourcemaps.list" => HubRequest::SourceMapsList(typed(method, params)?),
            "hub.sourcemaps.delete" => HubRequest::SourceMapsDelete(typed(method, params)?),
            "hub.notices.since" => HubRequest::NoticesSince(typed(method, params)?),
            _ => return Err(RequestError::UnknownMethod(method.to_owned())),
        })
    }
}

fn typed<T: DeserializeOwned>(method: &str, params: Value) -> Result<T, RequestError> {
    serde_json::from_value(params).map_err(|error| RequestError::BadParams {
        method: method.to_owned(),
        reason: error.to_string(),
    })
}

/// Answer to `hub.signals`: the values the hub's rules watch
/// (`rules::DEFAULT_RULES`), one per subject.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalList {
    pub signals: Vec<HubSignal>,
}

/// One observed value: `uptime.status` and `tls.days_left` per check id;
/// `errors.events_5m`, `errors.newest_issue` (the newest issue's id) and
/// `errors.newest_regression` (`<issue id>:<count when it regressed>`)
/// per project id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HubSignal {
    pub subject: String,
    pub signal: String,
    pub value: rules::Value,
}

#[cfg(test)]
mod tests {
    use super::super::Request;
    use super::*;

    const SECRET: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn hub_requests_round_trip_through_the_request_payload() {
        let auth = WriteAuth {
            secret: SECRET.into(),
        };
        let check: CheckSpec = serde_json::from_value(json!({
            "id": "site",
            "target": {"type": "http", "url": "https://example.org/"}
        }))
        .unwrap();
        let requests = [
            HubRequest::ChecksPut(ChecksPut {
                auth: auth.clone(),
                version: 3,
                checks: vec![check],
            }),
            HubRequest::ChecksGet,
            HubRequest::Status,
            HubRequest::ResultsRead(ResultsRead {
                check_id: "site".into(),
                from_ms: 1,
                to_ms: 2,
                tier: ResultsTier::Hour,
            }),
            HubRequest::Signals,
            HubRequest::ProjectsCreate(ProjectCreate {
                auth: auth.clone(),
                name: "Shop".into(),
            }),
            HubRequest::IssuesList(IssuesQuery {
                project_id: 1,
                state: Some(crate::grouping::IssueState::Resolved),
                sort: IssueSort::Count,
                limit: 10,
                offset: 20,
                text: Some("TypeError".into()),
            }),
            HubRequest::IssuesSetState(IssueStateSet {
                auth: auth.clone(),
                issue_id: 4,
                action: IssueAction::Ignore,
            }),
            HubRequest::SourceMapsToken(UploadTokenNew {
                auth: auth.clone(),
                project_id: 2,
            }),
            HubRequest::SourceMapsList(SourceMapsQuery {
                project_id: 2,
                release: Some("shop@1.4.0".into()),
            }),
            HubRequest::SourceMapsDelete(SourceMapsDelete {
                auth: auth.clone(),
                project_id: 2,
                release: String::new(),
            }),
            HubRequest::NoticesSince(NoticesQuery {
                cursor: 7,
                limit: 100,
            }),
        ];
        for request in requests {
            let request = Request::Hub(request);
            assert_eq!(Request::from_json(&request.to_json()), Ok(request));
        }
    }

    #[test]
    fn a_check_gets_its_defaults_and_only_writes_carry_auth() {
        let check: CheckSpec = serde_json::from_value(json!({
            "id": "db",
            "target": {"type": "tcp", "host": "db.example.org", "port": 5432}
        }))
        .unwrap();
        assert_eq!((check.interval_secs, check.timeout_secs), (60, 10));
        assert!(!check.allow_private);
        assert_eq!(check.target.kind(), "tcp");
        let Target::Certificate {
            port, warn_days, ..
        } = serde_json::from_value(json!({"type": "certificate", "host": "a.example"})).unwrap()
        else {
            panic!("not a certificate target");
        };
        assert_eq!((port, warn_days), (443, 14));
        assert!(HubRequest::Status.auth().is_none());
        let notices = HubRequest::parse("hub.notices.since", json!({})).unwrap();
        assert_eq!(
            notices,
            HubRequest::NoticesSince(NoticesQuery {
                cursor: 0,
                limit: MAX_NOTICES_PER_PAGE
            })
        );
        assert!(notices.is_internal() && notices.auth().is_none());
        assert!(!HubRequest::Status.is_internal());
        let list = HubRequest::parse("hub.sourcemaps.list", json!({"project_id": 1})).unwrap();
        assert!(list.auth().is_none());
        assert_eq!(
            list,
            HubRequest::SourceMapsList(SourceMapsQuery {
                project_id: 1,
                release: None
            })
        );
        let delete = json!({"auth": {"secret": SECRET}, "project_id": 1});
        assert!(
            HubRequest::parse("hub.sourcemaps.delete", delete).is_err(),
            "a delete names its release, even the empty one"
        );
    }

    #[test]
    fn the_paused_flag_is_sent_only_when_set_and_defaults_to_running() {
        let mut check: CheckSpec = serde_json::from_value(json!({
            "id": "db",
            "target": {"type": "tcp", "host": "db.example.org", "port": 5432}
        }))
        .unwrap();
        assert!(!check.paused, "a set from an older desktop runs");
        assert!(serde_json::to_value(&check)
            .unwrap()
            .get("paused")
            .is_none());
        check.paused = true;
        let sent = serde_json::to_value(&check).unwrap();
        assert_eq!(sent["paused"], json!(true));
        assert_eq!(serde_json::from_value::<CheckSpec>(sent).unwrap(), check);
        let status: CheckStatus = serde_json::from_value(json!({
            "id": "db", "name": "", "kind": "tcp", "status": "up",
            "last": null, "open_incident": null, "days_left": null
        }))
        .unwrap();
        assert!(!status.paused, "an older hub's status reads as running");
    }

    #[test]
    fn issue_paging_and_search_are_additive_fields() {
        let older: IssuesQuery = serde_json::from_value(json!({"project_id": 1})).unwrap();
        assert_eq!(
            (older.offset, older.text.as_deref(), older.limit),
            (0, None, 500)
        );
        let sent = serde_json::to_value(&older).unwrap();
        assert!(sent.get("offset").is_none() && sent.get("text").is_none());
        let chunk: IssuesChunk = serde_json::from_value(json!({"issues": []})).unwrap();
        assert_eq!(chunk.offset, None, "an older hub's chunk has no offset");
    }

    #[test]
    fn the_event_bytes_of_a_source_map_list_are_additive() {
        let older: SourceMapsList = serde_json::from_value(json!({
            "project_id": 1, "releases": [], "maps": [], "truncated": false,
            "total_bytes": 0, "cap_bytes": 1, "has_token": false
        }))
        .unwrap();
        assert_eq!(older.event_bytes, None, "an older hub does not say");
        let newer = SourceMapsList {
            event_bytes: Some(4_096),
            ..older
        };
        let sent = serde_json::to_value(&newer).unwrap();
        assert_eq!(sent["event_bytes"], 4_096);
    }

    #[test]
    fn debug_output_of_every_type_with_a_token_or_secret_hides_it() {
        const TOKEN: &str = "hb_token_0123456789abcdef0123456789abcdef";
        const UPLOAD: &str = "svk_upload_feedfacefeedfacefeedfacefeedface";
        let auth = WriteAuth {
            secret: SECRET.into(),
        };
        let check: CheckSpec = serde_json::from_value(json!({
            "id": "backup",
            "target": {"type": "heartbeat", "token": TOKEN, "period_secs": 3600}
        }))
        .unwrap();
        let put = ChecksPut {
            auth: auth.clone(),
            version: 1,
            checks: vec![check.clone()],
        };
        let token = UploadToken {
            project_id: 2,
            upload_token: UPLOAD.into(),
        };
        let printed = [
            format!("{:?}", check.target),
            format!("{check:?}"),
            format!("{put:?}"),
            format!(
                "{:?}",
                ChecksList {
                    version: 1,
                    checks: vec![check],
                }
            ),
            format!("{:?}", Request::Hub(HubRequest::ChecksPut(put))),
            format!("{token:?}"),
            format!(
                "{:?}",
                HubRequest::SourceMapsToken(UploadTokenNew {
                    auth,
                    project_id: 2,
                })
            ),
        ];
        for text in printed {
            for secret in [TOKEN, UPLOAD, SECRET] {
                assert!(!text.contains(secret), "{text}");
            }
        }
        let shown = format!("{token:?}");
        assert!(shown.contains("<redacted>") && shown.contains("project_id: 2"));
        let empty = Target::Heartbeat {
            token: None,
            period_secs: 60,
            grace_secs: 0,
        };
        assert!(format!("{empty:?}").contains("token: None"));
    }

    #[test]
    fn unknown_hub_methods_and_bad_params_are_named() {
        let error = Request::from_json(br#"{"method":"hub.nothing"}"#).unwrap_err();
        assert_eq!(error, RequestError::UnknownMethod("hub.nothing".into()));
        let error = Request::from_json(br#"{"method":"hub.checks.put","params":{}}"#).unwrap_err();
        assert!(matches!(error, RequestError::BadParams { .. }));
    }
}
