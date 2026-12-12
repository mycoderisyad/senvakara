//! The hub roles of the fake agent: `hub.*` answered from memory, with the
//! version, paging, streaming and refusals of `docs/API.md` §13. The role
//! and secret checks are in `Fake::answer`.

use std::collections::HashMap;
use std::sync::Mutex;

use senvakara_monitor_core::grouping::IssueState;
use senvakara_monitor_core::protocol::{
    to_payload, AvailabilityAnswer, CheckSpec, CheckStatus, ChecksList, DsnParts, End, EndStatus,
    ErrorCode, ErrorReply, EventFull, EventSummary, Frame, HubRequest, HubSignal, IncidentRow,
    IncidentsPage, IssueAction, IssueDetail, IssueRow, IssueSort, IssuesChunk, Kind,
    MaintenanceEntry, MaintenanceList, ProjectList, ProjectRow, ReleaseMaps, ResultsChunk,
    ResultsTier, SignalList, SourceMapsList, StatusList, Target, UploadToken,
};
use senvakara_monitor_core::uptime::{Availability, CheckResult};
use serde::Serialize;
use serde_json::json;

/// What the fake hub holds.
#[derive(Default)]
pub(crate) struct FakeHub {
    pub checks: Mutex<(u64, Vec<CheckSpec>)>,
    /// Heartbeat tokens as the desktop sent them, by check id.
    pub tokens: Mutex<HashMap<String, String>>,
    pub status: Mutex<Vec<CheckStatus>>,
    pub results: Mutex<Vec<CheckResult>>,
    pub incidents: Mutex<Vec<IncidentRow>>,
    pub windows: Mutex<Vec<MaintenanceEntry>>,
    pub signals: Mutex<Vec<HubSignal>>,
    pub projects: Mutex<Vec<ProjectRow>>,
    pub issues: Mutex<Vec<IssueRow>>,
    pub event: Mutex<Option<EventFull>>,
    pub maps: Mutex<Vec<ReleaseMaps>>,
    pub has_token: Mutex<bool>,
    /// Bytes of the projects' stored events, as `hub.sourcemaps.list`
    /// reports them.
    pub event_bytes: Mutex<u64>,
    /// Answers as a hub older than the check's `paused` flag, issue paging
    /// and search, and `event_bytes`: it drops what it does not know.
    pub old: Mutex<bool>,
}

fn reply<T: Serialize>(id: u32, answer: &T) -> Vec<Frame> {
    vec![Frame::new(Kind::Response, id, to_payload(answer).unwrap())]
}

fn error(id: u32, code: ErrorCode, message: &str) -> Vec<Frame> {
    vec![ErrorReply::new(code, message).to_frame(id)]
}

fn stream<T: Serialize>(id: u32, chunks: impl IntoIterator<Item = T>) -> Vec<Frame> {
    let mut frames: Vec<Frame> = chunks
        .into_iter()
        .map(|chunk| Frame::new(Kind::Chunk, id, to_payload(&chunk).unwrap()))
        .collect();
    frames.push(End::new(EndStatus::Complete, "").to_frame(id));
    frames
}

fn key(project_id: i64, n: usize) -> String {
    format!("{:016x}{:016x}", project_id, n)
}

impl FakeHub {
    fn maps_list(&self, project_id: i64) -> SourceMapsList {
        let releases = self.maps.lock().unwrap().clone();
        SourceMapsList {
            project_id,
            total_bytes: releases.iter().map(|r| r.bytes).sum(),
            releases,
            maps: Vec::new(),
            truncated: false,
            cap_bytes: 64 << 20,
            has_token: *self.has_token.lock().unwrap(),
            event_bytes: (!*self.old.lock().unwrap()).then(|| *self.event_bytes.lock().unwrap()),
        }
    }

    fn project(&self, project_id: i64) -> Option<ProjectRow> {
        let projects = self.projects.lock().unwrap();
        projects.iter().find(|p| p.id == project_id).cloned()
    }

    pub(crate) fn answer(&self, request: HubRequest, id: u32) -> Vec<Frame> {
        match request {
            HubRequest::ChecksPut(put) => {
                let mut checks = self.checks.lock().unwrap();
                if put.version <= checks.0 {
                    return error(id, ErrorCode::BadParams, "version is not newer");
                }
                let mut stored = put.checks;
                let old = *self.old.lock().unwrap();
                for spec in &mut stored {
                    spec.paused &= !old;
                    if let Target::Heartbeat { token, .. } = &mut spec.target {
                        if let Some(token) = token.take() {
                            self.tokens.lock().unwrap().insert(spec.id.clone(), token);
                        }
                    }
                }
                *checks = (put.version, stored.clone());
                reply(
                    id,
                    &ChecksList {
                        version: put.version,
                        checks: stored,
                    },
                )
            }
            HubRequest::ChecksGet => {
                let (version, checks) = self.checks.lock().unwrap().clone();
                reply(id, &ChecksList { version, checks })
            }
            HubRequest::Status => reply(
                id,
                &StatusList {
                    checks: self.status.lock().unwrap().clone(),
                },
            ),
            HubRequest::ResultsRead(read) => {
                let results: Vec<CheckResult> = self
                    .results
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|r| r.at_ms >= read.from_ms && r.at_ms < read.to_ms)
                    .cloned()
                    .collect();
                stream(
                    id,
                    results.chunks(1000).map(|run| ResultsChunk {
                        tier: ResultsTier::Raw,
                        results: run.to_vec(),
                        hours: Vec::new(),
                    }),
                )
            }
            HubRequest::Incidents(query) => {
                let mut rows: Vec<IncidentRow> = self
                    .incidents
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|i| query.check_id.as_ref().is_none_or(|c| *c == i.check_id))
                    .filter(|i| query.before_id.is_none_or(|b| i.id < b))
                    .cloned()
                    .collect();
                rows.sort_by_key(|r| std::cmp::Reverse(r.id));
                let more = rows.len() > query.limit as usize;
                rows.truncate(query.limit as usize);
                let next_before_id = more.then(|| rows.last().map(|r| r.id)).flatten();
                reply(
                    id,
                    &IncidentsPage {
                        incidents: rows,
                        next_before_id,
                    },
                )
            }
            HubRequest::Availability(query) => reply(
                id,
                &AvailabilityAnswer {
                    source: ResultsTier::Raw,
                    from_ms: query.from_ms,
                    to_ms: query.to_ms,
                    counted: Availability {
                        up_ms: 900,
                        down_ms: 100,
                        no_data_ms: 0,
                        maintenance_ms: 0,
                    },
                    percent: Some(90.0),
                    rows: 10,
                },
            ),
            HubRequest::MaintenancePut(put) => {
                if put.windows.len() > 200 {
                    return error(id, ErrorCode::BadParams, "too many windows");
                }
                *self.windows.lock().unwrap() = put.windows.clone();
                reply(
                    id,
                    &MaintenanceList {
                        windows: put.windows,
                    },
                )
            }
            HubRequest::MaintenanceGet => reply(
                id,
                &MaintenanceList {
                    windows: self.windows.lock().unwrap().clone(),
                },
            ),
            HubRequest::Signals => reply(
                id,
                &SignalList {
                    signals: self.signals.lock().unwrap().clone(),
                },
            ),
            HubRequest::ProjectsCreate(create) => {
                let mut projects = self.projects.lock().unwrap();
                let project_id = projects.len() as i64 + 1;
                let public_key = key(project_id, 0);
                projects.push(ProjectRow {
                    id: project_id,
                    name: create.name,
                    created_ms: 1_000,
                    public_keys: vec![public_key.clone()],
                });
                reply(
                    id,
                    &DsnParts {
                        project_id,
                        public_key,
                        envelope_path: format!("/api/{project_id}/envelope/"),
                    },
                )
            }
            HubRequest::ProjectsList => reply(
                id,
                &ProjectList {
                    projects: self.projects.lock().unwrap().clone(),
                },
            ),
            HubRequest::ProjectsDelete(delete) => {
                let mut projects = self.projects.lock().unwrap();
                let before = projects.len();
                projects.retain(|p| p.id != delete.project_id);
                if projects.len() == before {
                    return error(id, ErrorCode::NotFound, "no such project");
                }
                reply(id, &json!({"deleted": delete.project_id}))
            }
            HubRequest::ProjectsKeyAdd(add) => {
                let mut projects = self.projects.lock().unwrap();
                let Some(project) = projects.iter_mut().find(|p| p.id == add.project_id) else {
                    return error(id, ErrorCode::NotFound, "no such project");
                };
                let public_key = key(project.id, project.public_keys.len());
                project.public_keys.push(public_key.clone());
                reply(
                    id,
                    &DsnParts {
                        project_id: project.id,
                        public_key,
                        envelope_path: format!("/api/{}/envelope/", project.id),
                    },
                )
            }
            HubRequest::ProjectsKeyRemove(remove) => {
                let mut projects = self.projects.lock().unwrap();
                let Some(project) = projects.iter_mut().find(|p| p.id == remove.project_id) else {
                    return error(id, ErrorCode::NotFound, "no such project");
                };
                project.public_keys.retain(|k| *k != remove.public_key);
                reply(id, &project.clone())
            }
            HubRequest::IssuesList(query) => {
                let mut issues: Vec<IssueRow> = self
                    .issues
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|i| i.project_id == query.project_id)
                    .filter(|i| query.state.is_none_or(|s| s == i.issue.state))
                    .cloned()
                    .collect();
                match query.sort {
                    IssueSort::LastSeen => {
                        issues.sort_by_key(|i| std::cmp::Reverse(i.issue.last_seen_ms))
                    }
                    IssueSort::Count => issues.sort_by_key(|i| std::cmp::Reverse(i.issue.count)),
                }
                let old = *self.old.lock().unwrap();
                if !old {
                    let text = query.text.as_deref().unwrap_or_default().trim();
                    let text = text.to_ascii_lowercase();
                    issues.retain(|i| {
                        i.issue.title.to_ascii_lowercase().contains(&text)
                            || i.issue.culprit.to_ascii_lowercase().contains(&text)
                    });
                    issues.drain(..issues.len().min(query.offset as usize));
                }
                issues.truncate(query.limit as usize);
                let chunks: Vec<IssuesChunk> = issues
                    .chunks(200)
                    .map(|run| IssuesChunk {
                        issues: run.to_vec(),
                        offset: (!old).then_some(query.offset),
                    })
                    .collect();
                stream(id, chunks)
            }
            HubRequest::IssuesGet(query) => {
                let issues = self.issues.lock().unwrap();
                let Some(issue) = issues.iter().find(|i| i.id == query.issue_id).cloned() else {
                    return error(id, ErrorCode::NotFound, "no such issue");
                };
                let events = (0..query.events.min(3) as i64)
                    .map(|n| EventSummary {
                        id: issue.id * 100 + n,
                        event_id: format!("{:032x}", n),
                        received_ms: issue.issue.last_seen_ms - n,
                        level: issue.issue.level,
                        release: Some("1.0.0".into()),
                        environment: None,
                        size: 100,
                        first: n == 0,
                    })
                    .collect();
                reply(id, &IssueDetail { issue, events })
            }
            HubRequest::EventsGet(query) => match self.event.lock().unwrap().clone() {
                Some(event) if event.id == query.id => reply(id, &event),
                _ => error(id, ErrorCode::NotFound, "no such event"),
            },
            HubRequest::IssuesSetState(set) => {
                let mut issues = self.issues.lock().unwrap();
                let Some(row) = issues.iter_mut().find(|i| i.id == set.issue_id) else {
                    return error(id, ErrorCode::NotFound, "no such issue");
                };
                row.issue.state = match set.action {
                    IssueAction::Resolve => IssueState::Resolved,
                    IssueAction::Ignore => IssueState::Ignored,
                    IssueAction::Reopen => IssueState::Unresolved,
                };
                reply(id, &row.clone())
            }
            HubRequest::SourceMapsToken(new) => {
                if self.project(new.project_id).is_none() {
                    return error(id, ErrorCode::NotFound, "no such project");
                }
                *self.has_token.lock().unwrap() = true;
                reply(
                    id,
                    &UploadToken {
                        project_id: new.project_id,
                        upload_token: "sntrys_fake_upload_token_0123456789".into(),
                    },
                )
            }
            HubRequest::SourceMapsList(query) => reply(id, &self.maps_list(query.project_id)),
            HubRequest::SourceMapsDelete(delete) => {
                self.maps
                    .lock()
                    .unwrap()
                    .retain(|r| r.release != delete.release);
                reply(id, &self.maps_list(delete.project_id))
            }
            // Internal to the host (ADR-057): a real agent refuses it.
            HubRequest::NoticesSince(_) => error(id, ErrorCode::UnknownMethod, "internal"),
        }
    }
}
