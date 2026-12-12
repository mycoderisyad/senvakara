//! The Errors tab's calls (MON-IMPL-49): projects and their keys and DSNs,
//! issues with filters and pages, one issue with its events, one event in
//! full with its symbolicated frames, and the issue actions.
//!
//! A project of the hub is a component `error_project` of an app whose
//! locator is the hub's project id in decimal; its alerts (error spike,
//! new issue, regression) are seeded with it.
//!
//! The hub skips to a page's offset and runs the text search itself, and
//! says so by echoing the offset on each CHUNK. A hub older than that
//! streams from the first issue: the page is then read by skipping here,
//! at most [`MAX_ISSUES_PER_LIST`] deep, and the text filter runs here.

mod projects;

use std::collections::HashMap;
use std::sync::Arc;

use senvakara_monitor_core::envelope::Event;
use senvakara_monitor_core::grouping::{IssueState, MAX_RELEASES};
use senvakara_monitor_core::model::ComponentKind;
use senvakara_monitor_core::protocol::{
    EventFull, EventQuery, EventSummary, HubRequest, IssueAction, IssueDetail, IssueQuery,
    IssueRow, IssueSort, IssueStateSet, IssuesChunk, IssuesQuery, MAX_EVENTS_PER_ISSUE,
    MAX_ISSUES_PER_LIST, MAX_ISSUE_OFFSET, MAX_ISSUE_TEXT,
};
use senvakara_storage::{ComponentRecord, Db};
use serde::{Deserialize, Serialize};

use super::event::tidy_event;
use super::text::{tidy, tidy_list, SHORT};
use super::{auth, call, invalid, open, stream, Need};
use crate::state::{db_err, CmdResult};
use crate::App;

/// Most issues one page returns.
pub const MAX_ISSUE_PAGE: u32 = 200;
/// Most characters of a project name.
const MAX_PROJECT_NAME: usize = 100;

/// One project with what the desktop knows of it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectView {
    pub id: i64,
    pub name: String,
    pub created_ms: i64,
    pub public_keys: Vec<String>,
    /// One DSN per key, empty until the hub's public address is known.
    pub dsns: Vec<String>,
    /// The `error_project` component that stands for it, if any.
    pub component_id: Option<String>,
    pub app_id: Option<String>,
}

/// A project just created.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectCreated {
    pub project: ProjectView,
    /// The component added to the app asked for.
    pub component: Option<ComponentRecord>,
}

/// What `monitoring_hub_issues` lists.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct IssueFilter {
    pub project_id: i64,
    /// Every state when absent.
    #[serde(default)]
    pub state: Option<IssueState>,
    #[serde(default)]
    pub sort: IssueSort,
    /// Only issues whose title or culprit contains it, case ignored (by
    /// the hub for ASCII letters only); at most [`MAX_ISSUE_TEXT`] bytes.
    #[serde(default)]
    pub text: Option<String>,
    /// Issues to skip (a multiple of `limit` for page n), at most
    /// [`MAX_ISSUE_OFFSET`].
    #[serde(default)]
    pub offset: u32,
    /// 1 to [`MAX_ISSUE_PAGE`].
    #[serde(default = "default_page")]
    pub limit: u32,
}

fn default_page() -> u32 {
    50
}

/// One page of issues.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IssuePage {
    pub issues: Vec<IssueRow>,
    pub offset: u32,
    /// Another page follows.
    pub more: bool,
    /// A hub older than paging on the hub ended its list at its cap of
    /// 5,000 issues: older ones cannot be paged to (narrow the filter).
    pub capped: bool,
}

/// One issue with its newest events.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IssueDetailView {
    pub issue: IssueRow,
    /// Newest first, then the first event when it is not among them.
    pub events: Vec<EventSummary>,
    /// The `error_project` component of the issue's project, if any.
    pub component_id: Option<String>,
}

/// One event in full, frames symbolicated by the hub when it had the maps.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EventView {
    pub id: i64,
    pub issue_id: i64,
    pub project_id: i64,
    pub received_ms: i64,
    /// Parts the hub removed to fit its size cap.
    pub trimmed: Vec<String>,
    /// The desktop dropped frames, breadcrumbs, exceptions or tags past
    /// its caps.
    pub cut: bool,
    pub event: Event,
}

/// The `error_project` components by the hub project id they stand for.
pub(crate) fn project_components(db: &Db) -> CmdResult<HashMap<i64, ComponentRecord>> {
    let mut found = HashMap::new();
    for app in db.list_apps().map_err(|e| db_err("monitoring", e))? {
        for component in db
            .list_components(&app.id)
            .map_err(|e| db_err("monitoring", e))?
        {
            if component.kind != ComponentKind::ErrorProject.as_str() {
                continue;
            }
            if let Ok(id) = component.locator.parse::<i64>() {
                found.entry(id).or_insert(component);
            }
        }
    }
    Ok(found)
}

/// `scheme://<key>@<host>/<project id>` from the hub's public address.
pub(crate) fn dsn(public_url: &str, key: &str, project_id: i64) -> Option<String> {
    let (scheme, host) = public_url.split_once("://")?;
    let host = host.trim_end_matches('/');
    (!host.is_empty()).then(|| format!("{scheme}://{key}@{host}/{project_id}"))
}

fn tidy_issue(row: &mut IssueRow) {
    tidy(&mut row.issue.title, SHORT);
    tidy(&mut row.issue.culprit, SHORT);
    tidy(&mut row.issue.hash, 64);
    tidy_list(&mut row.issue.releases, MAX_RELEASES, 200);
    tidy_list(&mut row.issue.environments, MAX_RELEASES, 200);
}

fn tidy_summary(summary: &mut EventSummary) {
    tidy(&mut summary.event_id, 64);
    if let Some(release) = &mut summary.release {
        tidy(release, 200);
    }
    if let Some(environment) = &mut summary.environment {
        tidy(environment, 200);
    }
}

fn components(app: &App) -> CmdResult<HashMap<i64, ComponentRecord>> {
    project_components(&app.state.db.lock().unwrap())
}

impl App {
    /// One page of a project's issues.
    pub async fn monitoring_hub_issues(
        self: &Arc<Self>,
        filter: IssueFilter,
    ) -> CmdResult<IssuePage> {
        let limit = filter.limit.clamp(1, MAX_ISSUE_PAGE);
        let sent = filter
            .text
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        if sent.as_ref().is_some_and(|t| t.len() > MAX_ISSUE_TEXT) {
            return Err(invalid("The search text is too long"));
        }
        let offset = filter.offset;
        if offset > MAX_ISSUE_OFFSET {
            return Err(invalid("That page is too far into the list"));
        }
        let text = sent.as_deref().map(str::to_lowercase);
        let wanted = offset as usize + limit as usize;
        // Enough for a hub that streams from the first issue; one that
        // pages itself is cut after `limit + 1`.
        let hub_limit = if text.is_some() {
            MAX_ISSUES_PER_LIST
        } else {
            (wanted as u32).saturating_add(1).min(MAX_ISSUES_PER_LIST)
        };
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Errors).await?;
            let query = IssuesQuery {
                project_id: filter.project_id,
                state: filter.state,
                sort: filter.sort,
                limit: hub_limit,
                offset,
                text: sent,
            };
            // Whether the hub skipped and searched itself, from its first
            // CHUNK.
            let mut paged_by_hub = None;
            let mut seen = 0usize;
            let mut matched: Vec<IssueRow> = Vec::new();
            let mut more = false;
            stream(
                &hub,
                HubRequest::IssuesList(query),
                Need::Errors,
                |chunk: IssuesChunk| {
                    let by_hub = *paged_by_hub.get_or_insert(chunk.offset.is_some());
                    for mut row in chunk.issues {
                        seen += 1;
                        tidy_issue(&mut row);
                        if by_hub {
                            if matched.len() == limit as usize {
                                more = true;
                                return false;
                            }
                            matched.push(row);
                            continue;
                        }
                        let hit = text.as_ref().is_none_or(|t| {
                            row.issue.title.to_lowercase().contains(t)
                                || row.issue.culprit.to_lowercase().contains(t)
                        });
                        if !hit {
                            continue;
                        }
                        if matched.len() == wanted {
                            more = true;
                            return false;
                        }
                        matched.push(row);
                    }
                    // The hub stops at `hub_limit`; a hub that sends more is
                    // cut here.
                    seen < MAX_ISSUES_PER_LIST as usize
                },
            )
            .await?;
            let by_hub = paged_by_hub == Some(true);
            let capped = !by_hub && !more && seen >= MAX_ISSUES_PER_LIST as usize;
            let skip = if by_hub { 0 } else { offset as usize };
            Ok(IssuePage {
                issues: matched.into_iter().skip(skip).collect(),
                offset,
                more,
                capped,
            })
        })
        .await
    }

    /// One issue with up to `events` (0 to 31) of its newest events.
    pub async fn monitoring_hub_issue(
        self: &Arc<Self>,
        issue_id: i64,
        events: u32,
    ) -> CmdResult<IssueDetailView> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Errors).await?;
            let query = IssueQuery {
                issue_id,
                events: events.min(MAX_EVENTS_PER_ISSUE),
            };
            let mut detail: IssueDetail =
                call(&hub, HubRequest::IssuesGet(query), Need::Errors).await?;
            tidy_issue(&mut detail.issue);
            detail.events.truncate(MAX_EVENTS_PER_ISSUE as usize + 1);
            detail.events.iter_mut().for_each(tidy_summary);
            let component_id = components(&app)?
                .remove(&detail.issue.project_id)
                .map(|c| c.id);
            Ok(IssueDetailView {
                issue: detail.issue,
                events: detail.events,
                component_id,
            })
        })
        .await
    }

    /// One stored event in full (`id` from an issue's events).
    pub async fn monitoring_hub_event(self: &Arc<Self>, id: i64) -> CmdResult<EventView> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Errors).await?;
            let mut full: EventFull =
                call(&hub, HubRequest::EventsGet(EventQuery { id }), Need::Errors).await?;
            let cut = tidy_event(&mut full.event);
            tidy_list(&mut full.trimmed, 32, 64);
            Ok(EventView {
                id: full.id,
                issue_id: full.issue_id,
                project_id: full.project_id,
                received_ms: full.received_ms,
                trimmed: full.trimmed,
                cut,
                event: full.event,
            })
        })
        .await
    }

    /// Resolves, ignores or reopens an issue; returns it as it now is.
    pub async fn monitoring_hub_set_issue_state(
        self: &Arc<Self>,
        issue_id: i64,
        action: IssueAction,
    ) -> CmdResult<IssueRow> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Errors).await?;
            let set = IssueStateSet {
                auth: auth(&app, &hub)?,
                issue_id,
                action,
            };
            let mut row: IssueRow =
                call(&hub, HubRequest::IssuesSetState(set), Need::Errors).await?;
            tidy_issue(&mut row);
            Ok(row)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dsn_is_the_key_at_the_public_host_with_the_project_id() {
        assert_eq!(
            dsn("https://hub.example.org", "abc", 7).as_deref(),
            Some("https://abc@hub.example.org/7")
        );
        assert_eq!(
            dsn("http://10.0.0.2:8790/", "k", 1).as_deref(),
            Some("http://k@10.0.0.2:8790/1")
        );
        assert_eq!(dsn("hub.example.org", "k", 1), None);
    }
}
