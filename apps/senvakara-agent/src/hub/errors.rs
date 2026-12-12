//! The issue store of `hub_errors` (MON-IMPL-48): projects and keys,
//! storing accepted events, issue states, and the `errors.*` signals.
//!
//! Every accepted event goes through `scrub::scrub_event` before anything
//! else, then symbolication with the project's source maps
//! (`sourcemaps.rs`), then `grouping::group` on the original frames where
//! they were found, then `Issue::open` or `Issue::record`; only the
//! scrubbed event, with the original location beside each raw frame, is
//! ever stored. A new issue and a regression
//! are appended to the agent's event log as `hub.issue.new` and
//! `hub.issue.regression`, new issues within a per-project throttle
//! (`notices.rs`). Public keys are never logged.

mod notices;
mod read;

pub(crate) use notices::NoticeGate;
pub(crate) use read::stream_issues;

use notices::{Pass, NOTICES_PER_WINDOW};

use std::sync::atomic::Ordering;

use senvakara_monitor_core::envelope::{Accepted, Event, ProjectKey};
use senvakara_monitor_core::grouping::{group, Notice};
use senvakara_monitor_core::protocol::{
    DsnParts, ErrorCode, ErrorReply, IssueAction, IssueRow, ProjectList, MAX_KEYS, MAX_PROJECTS,
};
use senvakara_monitor_core::scrub::{scrub_event, scrub_originals};
use senvakara_monitor_core::sourcemap::DebugImages;
use serde_json::json;

use super::store::NewEvent;
use super::uptime::store_failed;
use super::{log, Hub};

pub(crate) const ISSUE_NEW: &str = "hub.issue.new";
pub(crate) const ISSUE_REGRESSION: &str = "hub.issue.regression";
/// A project opened more issues than its notices may announce
/// (`notices.rs`).
pub(crate) const ISSUE_THROTTLED: &str = "hub.issue.throttled";
/// Largest stored event; larger ones lose optional parts first.
pub(crate) const MAX_STORED_EVENT: usize = 256 * 1024;
/// Frames kept per stack when an event is trimmed to fit.
const TRIMMED_FRAMES: usize = 50;
const MAX_NAME: usize = 100;

/// A fresh public key: 32 lowercase hex digits from the system's secure
/// random source (through rustls's ring provider).
fn new_key() -> Result<String, ErrorReply> {
    let mut bytes = [0u8; 16];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| ErrorReply::new(ErrorCode::Internal, "no random numbers"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn dsn(project_id: i64, public_key: String) -> DsnParts {
    DsnParts {
        project_id,
        public_key,
        envelope_path: format!("/api/{project_id}/envelope/"),
    }
}

fn bad(message: impl Into<String>) -> ErrorReply {
    ErrorReply::new(ErrorCode::BadParams, message)
}

fn not_found(what: &str) -> ErrorReply {
    ErrorReply::new(ErrorCode::NotFound, format!("no such {what}"))
}

/// The event as JSON within [`MAX_STORED_EVENT`], and the optional parts
/// removed to get there, in the order they go.
pub(crate) fn fit(event: &mut Event) -> (String, Vec<String>) {
    type Step = (&'static str, fn(&mut Event));
    const STEPS: [Step; 7] = [
        ("debug_meta", |event| {
            event.debug_images = DebugImages::default()
        }),
        ("breadcrumbs", |event| event.breadcrumbs.clear()),
        ("extra", |event| event.extra.clear()),
        ("contexts", |event| event.contexts.clear()),
        ("request", |event| event.request = None),
        ("tags", |event| event.tags.clear()),
        ("frames", |event| {
            for frames in event
                .exceptions
                .iter_mut()
                .map(|exception| &mut exception.frames)
                .chain([&mut event.stacktrace])
            {
                let extra = frames.len().saturating_sub(TRIMMED_FRAMES);
                frames.drain(..extra);
            }
        }),
    ];
    let encode = |event: &Event| serde_json::to_string(event).unwrap_or_default();
    let mut body = encode(event);
    let mut trimmed = Vec::new();
    for (name, step) in STEPS {
        if body.len() <= MAX_STORED_EVENT {
            break;
        }
        step(event);
        trimmed.push(name.to_owned());
        body = encode(event);
    }
    (body, trimmed)
}

impl Hub {
    /// Creates a project with one key (`hub.projects.create`).
    pub(crate) fn create_project(&self, name: &str) -> Result<DsnParts, ErrorReply> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control)
        {
            return Err(bad(format!(
                "a project name is plain text of 1 to {MAX_NAME} characters"
            )));
        }
        let key = new_key()?;
        let mut store = self.store.lock().unwrap();
        if store.project_count().map_err(store_failed)? >= MAX_PROJECTS {
            return Err(bad(format!("a hub keeps at most {MAX_PROJECTS} projects")));
        }
        let id = store
            .create_project(name, &key, self.now_ms())
            .map_err(store_failed)?;
        self.keys_generation.fetch_add(1, Ordering::SeqCst);
        Ok(dsn(id, key))
    }

    pub(crate) fn projects_list(&self) -> Result<ProjectList, ErrorReply> {
        let projects = self
            .store
            .lock()
            .unwrap()
            .projects()
            .map_err(store_failed)?;
        Ok(ProjectList { projects })
    }

    /// Deletes a project with its keys, issues and events.
    pub(crate) fn delete_project(&self, id: i64) -> Result<ProjectList, ErrorReply> {
        let removed = self
            .store
            .lock()
            .unwrap()
            .delete_project(id)
            .map_err(store_failed)?;
        if !removed {
            return Err(not_found("project"));
        }
        self.notices.lock().unwrap().forget(id);
        self.keys_generation.fetch_add(1, Ordering::SeqCst);
        self.projects_list()
    }

    /// Adds a key to a project, for rotation.
    pub(crate) fn add_key(&self, project_id: i64) -> Result<DsnParts, ErrorReply> {
        let key = new_key()?;
        let store = self.store.lock().unwrap();
        let project = store
            .project(project_id)
            .map_err(store_failed)?
            .ok_or_else(|| not_found("project"))?;
        if project.public_keys.len() >= MAX_KEYS {
            return Err(bad(format!("a project has at most {MAX_KEYS} keys")));
        }
        store
            .add_key(project_id, &key, self.now_ms())
            .map_err(store_failed)?;
        self.keys_generation.fetch_add(1, Ordering::SeqCst);
        Ok(dsn(project_id, key))
    }

    /// Removes a key; events sent with it are refused from then on.
    pub(crate) fn remove_key(&self, project_id: i64, key: &str) -> Result<ProjectList, ErrorReply> {
        let removed = self
            .store
            .lock()
            .unwrap()
            .remove_key(project_id, key)
            .map_err(store_failed)?;
        if !removed {
            return Err(not_found("key of that project"));
        }
        self.keys_generation.fetch_add(1, Ordering::SeqCst);
        self.projects_list()
    }

    /// Every public key, for `envelope::check_head`.
    pub(crate) fn project_keys(&self) -> Vec<ProjectKey> {
        match self.store.lock().unwrap().project_keys() {
            Ok(keys) => keys,
            Err(error) => {
                log(format_args!("cannot read the project keys: {error}"));
                Vec::new()
            }
        }
    }

    pub(crate) fn keys_generation(&self) -> u64 {
        self.keys_generation.load(Ordering::SeqCst)
    }

    /// Stores an accepted envelope's event: scrub, group, store, notify.
    pub(crate) fn ingest(&self, accepted: Accepted) {
        let Some(mut event) = accepted.event else {
            return;
        };
        let Ok(project_id) = accepted.project_id.parse::<i64>() else {
            return;
        };
        scrub_event(&mut event);
        // A missing or broken map leaves the frames as sent.
        let grouping = match self.symbolicate(project_id, &event) {
            Some(symbolicated) => {
                let grouping = group(&symbolicated.for_grouping(&event));
                symbolicated.apply_to(&mut event);
                // The map's source lines were never scrubbed.
                scrub_originals(&mut event);
                grouping
            }
            None => group(&event),
        };
        let (body, trimmed) = fit(&mut event);
        let new = NewEvent {
            project_id,
            grouping: &grouping,
            event: &event,
            body: &body,
            trimmed: &trimmed,
            received_ms: self.now_ms(),
        };
        let stored = self
            .store
            .lock()
            .unwrap()
            .store_event(&new, self.config.project_quota_bytes);
        let (row, notice) = match stored {
            Ok(stored) => stored,
            Err(error) => {
                log(format_args!(
                    "cannot store an event of project {project_id}: {error}"
                ));
                return;
            }
        };
        let kind = match notice {
            Notice::NewIssue => ISSUE_NEW,
            Notice::Regression => ISSUE_REGRESSION,
            Notice::Quiet => return,
        };
        let ts = new.received_ms.div_euclid(1000);
        let mut body = json!({
            "project_id": row.project_id,
            "issue_id": row.id,
            "title": row.issue.title,
            "culprit": row.issue.culprit,
            "level": row.issue.level,
            "count": row.issue.count,
        });
        if notice == Notice::NewIssue {
            let pass = self
                .notices
                .lock()
                .unwrap()
                .admit(row.project_id, new.received_ms);
            match pass {
                Pass::Send { held: 0 } => {}
                Pass::Send { held } => body["suppressed"] = json!(held),
                Pass::Throttle { until_ms } => {
                    let body = json!({
                        "project_id": row.project_id,
                        "notices": NOTICES_PER_WINDOW,
                        "until_ms": until_ms,
                    });
                    self.sink.append(ts, ISSUE_THROTTLED, &body);
                    return;
                }
                Pass::Hold => return,
            }
        }
        self.sink.append(ts, kind, &body);
    }

    /// Resolves, ignores or reopens an issue (`hub.issues.set_state`).
    pub(crate) fn set_issue_state(
        &self,
        issue_id: i64,
        action: IssueAction,
    ) -> Result<IssueRow, ErrorReply> {
        self.store
            .lock()
            .unwrap()
            .set_issue_state(issue_id, action.action())
            .map_err(store_failed)?
            .ok_or_else(|| not_found("issue"))
    }
}

#[cfg(test)]
mod tests;
