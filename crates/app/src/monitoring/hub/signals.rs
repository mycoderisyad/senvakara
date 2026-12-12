//! The hub's part in the alert engine: its `hub.*` events and its current
//! `hub.signals`, turned into observations of the components that stand
//! for its checks (`web_endpoint`) and projects (`error_project`).
//!
//! | Rule signal                | From                                     |
//! |----------------------------|------------------------------------------|
//! | `uptime.status`            | `hub.incident.opened` (`down`), `hub.incident.closed` (`up`, when the endpoint has one check); `hub.signals`, the worst of the linked checks that are not paused (the hub leaves out checks paused by its flag; checks under an old pause window are left out here) |
//! | `tls.days_left`            | `hub.signals`, the fewest of the linked checks |
//! | `errors.events_5m`         | `hub.signals` of the project             |
//! | `errors.newest_issue`      | `hub.issue.new`; `hub.signals`           |
//! | `errors.newest_regression` | `hub.issue.regression` (`<id>:<count>`); `hub.signals` |
//!
//! Events are read by the agent's catch-up with the host's cursor, so an
//! incident or issue of the time the desktop was closed is judged once,
//! at the time it happened. Issue observations carry the issue id as the
//! alert's detail, which [`JumpTarget::Issue`] hands to the Errors tab.
//!
//! [`JumpTarget::Issue`]: crate::monitoring::alerts::JumpTarget::Issue

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use senvakara_monitor_core::protocol::{Event, HubRequest, MaintenanceList, SignalList};
use senvakara_monitor_core::rules::Value;
use senvakara_monitor_core::uptime::Status;
use serde::Deserialize;
use tokio::time::Instant;

use super::checks::paused;
use super::errors::project_components;
use super::status::HubStatus;
use super::uptime::worse;
use super::{call, chosen, open, state, Need};
use crate::monitoring::alerts::{fold_rounds, Round};
use crate::monitoring::connections::now_ms;
use crate::state::{db_err, CmdResult};
use crate::App;

/// Least time between two automatic syncs of the hub.
const SYNC_EVERY: Duration = Duration::from_secs(60);

const INCIDENT_OPENED: &str = "hub.incident.opened";
const INCIDENT_CLOSED: &str = "hub.incident.closed";
const ISSUE_NEW: &str = "hub.issue.new";
const ISSUE_REGRESSION: &str = "hub.issue.regression";

#[derive(Deserialize)]
struct IncidentBody {
    check_id: String,
}

#[derive(Deserialize)]
struct IssueBody {
    project_id: i64,
    issue_id: i64,
    #[serde(default)]
    count: u64,
}

/// Which component stands for each check and each project.
struct Subjects {
    /// Check id to its web endpoint.
    checks: HashMap<String, String>,
    /// Web endpoint to how many checks it has.
    per_endpoint: HashMap<String, usize>,
    /// Hub project id to its error project component.
    projects: HashMap<i64, String>,
}

fn subjects(app: &App) -> CmdResult<Subjects> {
    let db = app.state.db.lock().unwrap();
    let mut checks = HashMap::new();
    let mut per_endpoint: HashMap<String, usize> = HashMap::new();
    for link in db
        .hub_check_links()
        .map_err(|e| db_err("monitoring hub", e))?
    {
        *per_endpoint.entry(link.component_id.clone()).or_default() += 1;
        checks.insert(link.check_id, link.component_id);
    }
    let projects = project_components(&db)?
        .into_iter()
        .map(|(id, component)| (id, component.id))
        .collect();
    Ok(Subjects {
        checks,
        per_endpoint,
        projects,
    })
}

/// The observation one hub event makes, if it names a linked subject.
fn observe_event(event: &Event, subjects: &Subjects, round: &mut Round) {
    match event.kind.as_str() {
        INCIDENT_OPENED | INCIDENT_CLOSED => {
            let Ok(body) = serde_json::from_value::<IncidentBody>(event.body.clone()) else {
                return;
            };
            let Some(component) = subjects.checks.get(&body.check_id) else {
                return;
            };
            if event.kind == INCIDENT_OPENED {
                round.observe(component, "uptime.status", Value::Text("down".into()));
            } else if subjects.per_endpoint.get(component) == Some(&1) {
                round.observe(component, "uptime.status", Value::Text("up".into()));
            }
        }
        ISSUE_NEW | ISSUE_REGRESSION => {
            let Ok(body) = serde_json::from_value::<IssueBody>(event.body.clone()) else {
                return;
            };
            let Some(component) = subjects.projects.get(&body.project_id) else {
                return;
            };
            let (signal, value) = if event.kind == ISSUE_NEW {
                ("errors.newest_issue", body.issue_id.to_string())
            } else {
                (
                    "errors.newest_regression",
                    format!("{}:{}", body.issue_id, body.count),
                )
            };
            round.observe(component, signal, Value::Text(value));
            round.details.insert(
                (component.clone(), signal.to_string()),
                body.issue_id.to_string(),
            );
        }
        _ => {}
    }
}

/// Folds the `hub.*` events of `host_id`'s event log into the alert
/// engine, each at the time it happened, when that host is the hub.
/// Returns how many alerts changed. Blocking.
pub(crate) fn fold_events(
    app: &App,
    host_id: &str,
    events: &[Event],
    catch_up: bool,
) -> CmdResult<usize> {
    if chosen(app)?.is_none_or(|hub| hub.host_id != host_id) {
        return Ok(0);
    }
    let subjects = subjects(app)?;
    let rounds = events
        .iter()
        .map(|event| {
            let mut round = Round::new(event.ts.saturating_mul(1000));
            observe_event(event, &subjects, &mut round);
            round
        })
        .collect();
    fold_rounds(app, rounds, catch_up)
}

/// The round of the hub's current signals; paused checks are left out.
fn signals_round(
    signals: SignalList,
    windows: &MaintenanceList,
    subjects: &Subjects,
    now: i64,
) -> Round {
    let mut round = Round::new(now);
    let mut status: HashMap<&str, Status> = HashMap::new();
    let mut days: HashMap<&str, f64> = HashMap::new();
    for signal in &signals.signals {
        let project = signal
            .subject
            .parse::<i64>()
            .ok()
            .and_then(|id| subjects.projects.get(&id));
        match (signal.signal.as_str(), &signal.value) {
            ("uptime.status", Value::Text(word)) => {
                let Some(component) = subjects.checks.get(&signal.subject) else {
                    continue;
                };
                if paused(&windows.windows, &signal.subject, now) {
                    continue;
                }
                let seen = match word.as_str() {
                    "down" => Status::Down,
                    "up" => Status::Up,
                    _ => Status::Unknown,
                };
                let entry = status.entry(component.as_str()).or_insert(Status::Unknown);
                *entry = worse(*entry, seen);
            }
            ("tls.days_left", Value::Number(left)) => {
                let Some(component) = subjects.checks.get(&signal.subject) else {
                    continue;
                };
                if paused(&windows.windows, &signal.subject, now) {
                    continue;
                }
                let entry = days.entry(component.as_str()).or_insert(*left);
                *entry = entry.min(*left);
            }
            ("errors.events_5m", Value::Number(count)) => {
                if let Some(component) = project {
                    round.observe(component, "errors.events_5m", Value::Number(*count));
                }
            }
            ("errors.newest_issue" | "errors.newest_regression", Value::Text(text)) => {
                let Some(component) = project else {
                    continue;
                };
                let issue: String = text
                    .split(':')
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(20)
                    .collect();
                if text.len() > 64 || issue.parse::<i64>().is_err() {
                    continue;
                }
                round.observe(component, &signal.signal, Value::Text(text.clone()));
                round
                    .details
                    .insert((component.clone(), signal.signal.clone()), issue);
            }
            _ => {}
        }
    }
    for (component, seen) in status {
        let word = match seen {
            Status::Down => "down",
            Status::Up => "up",
            Status::Unknown => continue,
        };
        round.observe(component, "uptime.status", Value::Text(word.into()));
    }
    for (component, left) in days {
        round.observe(component, "tls.days_left", Value::Number(left));
    }
    round
}

/// Reads the hub's signals and folds them into the alert engine. When the
/// hub cannot be asked, the linked endpoints' signals are silent, so their
/// rules count toward "No data".
async fn poll(app: &Arc<App>) -> CmdResult<usize> {
    let subjects = subjects(app)?;
    let read = async {
        let hub = open(app, Need::Either).await?;
        let signals: SignalList = call(&hub, HubRequest::Signals, Need::Either).await?;
        let windows = if Need::Uptime.met_by(&hub.roles) {
            call(&hub, HubRequest::MaintenanceGet, Need::Uptime).await?
        } else {
            MaintenanceList {
                windows: Vec::new(),
            }
        };
        Ok::<_, senvakara_core::CoreError>((signals, windows))
    };
    let round = match read.await {
        Ok((signals, windows)) => signals_round(signals, &windows, &subjects, now_ms()),
        Err(error) => {
            let mut round = Round::new(now_ms());
            for component in subjects.per_endpoint.keys() {
                round.silence(component, "uptime.status");
            }
            fold(app, round).await?;
            return Err(error);
        }
    };
    fold(app, round).await
}

async fn fold(app: &Arc<App>, round: Round) -> CmdResult<usize> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || fold_rounds(&app, vec![round], false))
        .await
        .map_err(|e| senvakara_core::CoreError::internal(e.to_string()))?
}

/// Catches the hub's events up (with its agent's cursor) and folds its
/// current signals into the alert engine.
async fn sync(app: &Arc<App>, force: bool) -> CmdResult<()> {
    let Some(hub) = chosen(app)? else {
        return Ok(());
    };
    *state(app).last_sync.lock().unwrap() = Some(Instant::now());
    // A failed event catch-up is in the agent's status; the signals still
    // say what is now.
    let _ = crate::monitoring::agent::sync_host(app, &hub.host_id, force).await;
    poll(app).await.map(|_| ())
}

/// Starts a sync of the hub in the background unless one ran or was tried
/// within a minute. Does nothing without a hub.
pub(crate) fn sync_soon(app: &Arc<App>) {
    if !matches!(chosen(app), Ok(Some(_))) {
        return;
    }
    {
        let mut last = state(app).last_sync.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < SYNC_EVERY) {
            return;
        }
        *last = Some(Instant::now());
    }
    let app = app.clone();
    app.rt.clone().spawn(async move {
        // The reason is in the hub's status; nothing to say here.
        let _ = sync(&app, false).await;
    });
}

impl App {
    /// Catches up the hub's incidents and issues and reads its current
    /// signals into the alerts now; returns the hub's status.
    pub async fn monitoring_hub_sync(self: &Arc<Self>) -> CmdResult<HubStatus> {
        let app = self.clone();
        self.run(async move {
            let synced = sync(&app, true).await;
            let status = app.monitoring_hub_status(false).await?;
            synced.map(|_| status)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use senvakara_monitor_core::protocol::HubSignal;
    use serde_json::json;

    fn subjects() -> Subjects {
        Subjects {
            checks: HashMap::from([
                ("a".into(), "web".into()),
                ("b".into(), "web".into()),
                ("c".into(), "solo".into()),
            ]),
            per_endpoint: HashMap::from([("web".into(), 2), ("solo".into(), 1)]),
            projects: HashMap::from([(7, "errs".into())]),
        }
    }

    fn event(kind: &str, body: serde_json::Value) -> Event {
        Event {
            seq: 1,
            ts: 1_700_000_000,
            kind: kind.into(),
            body,
        }
    }

    fn text(round: &Round, subject: &str, signal: &str) -> Option<String> {
        match round
            .observed
            .get(&(subject.to_string(), signal.to_string()))
        {
            Some(Value::Text(t)) => Some(t.clone()),
            _ => None,
        }
    }

    #[test]
    fn an_incident_is_down_and_its_end_is_up_only_for_an_endpoint_with_one_check() {
        let mut round = Round::new(0);
        observe_event(
            &event(INCIDENT_OPENED, json!({"check_id": "a"})),
            &subjects(),
            &mut round,
        );
        observe_event(
            &event(INCIDENT_CLOSED, json!({"check_id": "c"})),
            &subjects(),
            &mut round,
        );
        assert_eq!(
            text(&round, "web", "uptime.status").as_deref(),
            Some("down")
        );
        assert_eq!(text(&round, "solo", "uptime.status").as_deref(), Some("up"));

        let mut round = Round::new(0);
        observe_event(
            &event(INCIDENT_CLOSED, json!({"check_id": "a"})),
            &subjects(),
            &mut round,
        );
        observe_event(
            &event(INCIDENT_OPENED, json!({"check_id": "zz"})),
            &subjects(),
            &mut round,
        );
        observe_event(
            &event(INCIDENT_OPENED, json!("not an object")),
            &subjects(),
            &mut round,
        );
        assert!(round.is_empty());
    }

    #[test]
    fn a_new_issue_and_a_regression_carry_the_issue_id_as_their_detail() {
        let mut round = Round::new(0);
        let body = json!({"project_id": 7, "issue_id": 42, "title": "x", "count": 3});
        observe_event(
            &event(ISSUE_REGRESSION, body.clone()),
            &subjects(),
            &mut round,
        );
        observe_event(&event(ISSUE_NEW, body), &subjects(), &mut round);
        assert_eq!(
            text(&round, "errs", "errors.newest_issue").as_deref(),
            Some("42")
        );
        assert_eq!(
            text(&round, "errs", "errors.newest_regression").as_deref(),
            Some("42:3")
        );
        let key = ("errs".to_string(), "errors.newest_regression".to_string());
        assert_eq!(round.details.get(&key).map(String::as_str), Some("42"));
    }

    #[test]
    fn signals_take_the_worst_check_and_skip_paused_and_unlinked_ones() {
        let signal = |subject: &str, signal: &str, value: Value| HubSignal {
            subject: subject.into(),
            signal: signal.into(),
            value,
        };
        let signals = SignalList {
            signals: vec![
                signal("a", "uptime.status", Value::Text("up".into())),
                signal("b", "uptime.status", Value::Text("down".into())),
                signal("c", "uptime.status", Value::Text("down".into())),
                signal("z", "uptime.status", Value::Text("down".into())),
                signal("a", "tls.days_left", Value::Number(30.0)),
                signal("b", "tls.days_left", Value::Number(9.0)),
                signal("7", "errors.events_5m", Value::Number(80.0)),
                signal("7", "errors.newest_regression", Value::Text("5:2".into())),
                signal("8", "errors.events_5m", Value::Number(1.0)),
            ],
        };
        let windows = MaintenanceList {
            windows: vec![super::super::checks::pause("c", 0)],
        };
        let round = signals_round(signals, &windows, &subjects(), 1_000);
        assert_eq!(
            text(&round, "web", "uptime.status").as_deref(),
            Some("down")
        );
        assert_eq!(text(&round, "solo", "uptime.status"), None);
        let days = round
            .observed
            .get(&("web".to_string(), "tls.days_left".to_string()));
        assert_eq!(days, Some(&Value::Number(9.0)));
        let key = ("errs".to_string(), "errors.newest_regression".to_string());
        assert_eq!(round.details.get(&key).map(String::as_str), Some("5"));
        assert_eq!(round.observed.len(), 4);
    }
}
