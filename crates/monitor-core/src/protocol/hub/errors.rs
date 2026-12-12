//! Params and answers of the error methods of the hub (MON-IMPL-46 to 48,
//! `docs/API.md` §13).
//!
//! Projects and their public keys are created on the hub by write
//! requests; SDKs send events to the intake listener; the desktop reads
//! issues and events here. Event text is plain text from the internet:
//! never render it as markup, never run it, never use it in a path.

use serde::{Deserialize, Serialize};

use crate::envelope::{Event, Level};
use crate::grouping::{Action, Issue};
use crate::protocol::WriteAuth;

/// Most projects one hub keeps.
pub const MAX_PROJECTS: usize = 100;
/// Most public keys per project.
pub const MAX_KEYS: usize = 10;
/// Most issues one `hub.issues.list` streams.
pub const MAX_ISSUES_PER_LIST: u32 = 5_000;
/// Most issues `hub.issues.list` skips before the first one it sends.
pub const MAX_ISSUE_OFFSET: u32 = 100_000;
/// Most bytes of the text `hub.issues.list` searches for.
pub const MAX_ISSUE_TEXT: usize = 200;
/// Most event summaries one `hub.issues.get` carries.
pub const MAX_EVENTS_PER_ISSUE: u32 = 31;

/// Params of `hub.projects.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCreate {
    pub auth: WriteAuth,
    /// Plain text, 1 to 100 characters.
    pub name: String,
}

/// One project. Public keys are not secret: they sit in every client
/// that reports to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRow {
    pub id: i64,
    pub name: String,
    pub created_ms: i64,
    pub public_keys: Vec<String>,
}

/// Answer to `hub.projects.create` and `hub.projects.key_add`: what the
/// desktop needs to write a DSN, `https://<public_key>@<hub host>/<id>`;
/// SDKs then post to `https://<hub host>` + `envelope_path`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DsnParts {
    pub project_id: i64,
    pub public_key: String,
    pub envelope_path: String,
}

/// Answer to `hub.projects.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectList {
    pub projects: Vec<ProjectRow>,
}

/// Params of `hub.projects.delete`: the project with its keys, issues and
/// events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDelete {
    pub auth: WriteAuth,
    pub project_id: i64,
}

/// Params of `hub.projects.key_add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyAdd {
    pub auth: WriteAuth,
    pub project_id: i64,
}

/// Params of `hub.projects.key_remove`; events sent with the key are
/// refused from then on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRemove {
    pub auth: WriteAuth,
    pub project_id: i64,
    pub public_key: String,
}

/// How `hub.issues.list` orders issues.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueSort {
    /// Latest event first.
    #[default]
    LastSeen,
    /// Most events first.
    Count,
}

/// Params of `hub.issues.list` (streamed: CHUNKs of [`IssuesChunk`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuesQuery {
    pub project_id: i64,
    /// Only issues in this state; every state when absent.
    #[serde(default)]
    pub state: Option<crate::grouping::IssueState>,
    #[serde(default)]
    pub sort: IssueSort,
    #[serde(default = "default_issue_limit")]
    pub limit: u32,
    /// Issues to skip, in this order, before the first one sent: 0 to
    /// [`MAX_ISSUE_OFFSET`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: u32,
    /// Only issues whose title or culprit contains this text, ASCII
    /// letters matched without case; at most [`MAX_ISSUE_TEXT`] bytes, and
    /// blank text filters nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

fn default_issue_limit() -> u32 {
    500
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// One issue as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueRow {
    pub id: i64,
    pub project_id: i64,
    #[serde(flatten)]
    pub issue: Issue,
}

/// One CHUNK of `hub.issues.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuesChunk {
    pub issues: Vec<IssueRow>,
    /// The offset the hub applied, on every chunk of a hub that pages and
    /// searches. Absent from an older hub, which ignored `offset` and
    /// `text` and listed from the first issue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
}

/// Params of `hub.issues.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueQuery {
    pub issue_id: i64,
    /// Newest events to summarise, 0 to [`MAX_EVENTS_PER_ISSUE`].
    #[serde(default = "default_issue_events")]
    pub events: u32,
}

fn default_issue_events() -> u32 {
    10
}

/// One stored event, without its body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSummary {
    /// Row id, for `hub.events.get`.
    pub id: i64,
    /// The SDK's event id, 32 hex digits.
    pub event_id: String,
    pub received_ms: i64,
    pub level: Level,
    pub release: Option<String>,
    pub environment: Option<String>,
    /// Bytes stored.
    pub size: u64,
    /// The issue's first event, kept whatever the cap.
    pub first: bool,
}

/// Answer to `hub.issues.get`: the issue and its newest events, newest
/// first, then the first event when it is not among them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueDetail {
    pub issue: IssueRow,
    pub events: Vec<EventSummary>,
}

/// Params of `hub.events.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventQuery {
    /// Row id from [`EventSummary`].
    pub id: i64,
}

/// Answer to `hub.events.get`: one event in full, after scrubbing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventFull {
    pub id: i64,
    pub issue_id: i64,
    pub project_id: i64,
    pub received_ms: i64,
    /// Optional parts the hub removed to fit its size cap, by name.
    pub trimmed: Vec<String>,
    pub event: Event,
}

/// A user action on an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueAction {
    Resolve,
    Ignore,
    Reopen,
}

impl IssueAction {
    pub fn action(self) -> Action {
        match self {
            IssueAction::Resolve => Action::Resolve,
            IssueAction::Ignore => Action::Ignore,
            IssueAction::Reopen => Action::Reopen,
        }
    }
}

/// Params of `hub.issues.set_state`; answered with the [`IssueRow`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueStateSet {
    pub auth: WriteAuth,
    pub issue_id: i64,
    pub action: IssueAction,
}
