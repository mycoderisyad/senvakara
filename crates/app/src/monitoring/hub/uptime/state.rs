//! The current state of the checks and of the web endpoints they stand
//! for, for the Uptime tab, All apps and the Overview.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use senvakara_monitor_core::protocol::{HubRequest, IncidentRow, StatusList, MAX_CHECKS};
use senvakara_monitor_core::uptime::{CheckResult, Status};
use serde::Serialize;
use tokio::time::Instant;

use super::{links, maintenance, tidy_incident, tidy_result};
use crate::monitoring::connections::now_ms;
use crate::monitoring::hub::checks::paused;
use crate::monitoring::hub::text::{self, SHORT};
use crate::monitoring::hub::{call, open, state, Need};
use crate::state::CmdResult;
use crate::App;

/// How long a `hub.status` answer serves the All apps view.
const STATUS_FRESH: Duration = Duration::from_secs(30);

/// One check's current state.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckStatusView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub status: Status,
    pub last: Option<CheckResult>,
    pub open_incident: Option<IncidentRow>,
    pub days_left: Option<i64>,
    pub paused: bool,
    pub component_id: Option<String>,
}

/// A web endpoint's state from its linked checks, for All apps and the
/// Overview.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EndpointState {
    pub component_id: String,
    pub app_id: String,
    /// Down when one linked check is down, up when one is up, else unknown.
    pub status: Status,
    pub check_ids: Vec<String>,
    pub open_incident: Option<IncidentRow>,
    /// The fewest days left of a linked certificate check.
    pub days_left: Option<i64>,
    /// Why there is no state, when the hub could not be asked.
    pub unavailable: Option<String>,
}

impl App {
    /// Every check's current state.
    pub async fn monitoring_hub_check_status(self: &Arc<Self>) -> CmdResult<Vec<CheckStatusView>> {
        let app = self.clone();
        self.run(async move { check_status(&app).await }).await
    }

    /// The state of every web endpoint that has a linked check, from the
    /// hub's status (asked at most every 30 s). Without a hub, or when it
    /// cannot be asked, each endpoint says why in `unavailable`.
    pub async fn monitoring_hub_endpoint_states(self: &Arc<Self>) -> CmdResult<Vec<EndpointState>> {
        let app = self.clone();
        self.run(async move {
            let cached = state(&app)
                .status
                .lock()
                .unwrap()
                .as_ref()
                .filter(|(at, _)| at.elapsed() < STATUS_FRESH)
                .map(|(_, list)| list.clone());
            let status = match cached {
                Some(list) => Ok(list),
                None => check_status(&app).await,
            };
            endpoint_states(&app, status)
        })
        .await
    }
}

/// `hub.status` with pauses and links; kept for the All apps view. A
/// check is paused by the hub's flag or, from an older hub, by the old
/// pause window ([`paused`]).
pub(crate) async fn check_status(app: &Arc<App>) -> CmdResult<Vec<CheckStatusView>> {
    let hub = open(app, Need::Uptime).await?;
    let list: StatusList = call(&hub, HubRequest::Status, Need::Uptime).await?;
    let windows = maintenance(&hub).await?;
    let links = links(app)?;
    let now = now_ms();
    let views: Vec<CheckStatusView> = list
        .checks
        .into_iter()
        .take(MAX_CHECKS)
        .map(|mut c| {
            if let Some(last) = &mut c.last {
                tidy_result(last);
            }
            if let Some(incident) = &mut c.open_incident {
                tidy_incident(incident);
            }
            CheckStatusView {
                paused: c.paused || paused(&windows, &c.id, now),
                component_id: links.get(&c.id).cloned(),
                name: text::line(&c.name, SHORT),
                kind: text::line(&c.kind, 32),
                id: c.id,
                status: c.status,
                last: c.last,
                open_incident: c.open_incident,
                days_left: c.days_left,
            }
        })
        .collect();
    *state(app).status.lock().unwrap() = Some((Instant::now(), views.clone()));
    Ok(views)
}

/// The worse of two statuses: down, then up, then unknown.
pub(crate) fn worse(a: Status, b: Status) -> Status {
    let rank = |s: Status| match s {
        Status::Down => 2,
        Status::Up => 1,
        Status::Unknown => 0,
    };
    if rank(b) > rank(a) {
        b
    } else {
        a
    }
}

fn endpoint_states(
    app: &App,
    status: CmdResult<Vec<CheckStatusView>>,
) -> CmdResult<Vec<EndpointState>> {
    let links = links(app)?;
    let mut by_component: HashMap<String, Vec<String>> = HashMap::new();
    for (check, component) in links {
        by_component.entry(component).or_default().push(check);
    }
    let db = app.state.db.lock().unwrap();
    let mut out = Vec::new();
    for (component_id, mut check_ids) in by_component {
        let Ok(component) = db.get_component(&component_id) else {
            continue;
        };
        check_ids.sort();
        let mut state = EndpointState {
            component_id,
            app_id: component.app_id,
            status: Status::Unknown,
            check_ids,
            open_incident: None,
            days_left: None,
            unavailable: None,
        };
        match &status {
            Err(error) => state.unavailable = Some(error.message.clone()),
            Ok(list) => {
                for check in list
                    .iter()
                    .filter(|c| state.check_ids.contains(&c.id) && !c.paused)
                {
                    state.status = worse(state.status, check.status);
                    if state.open_incident.is_none() {
                        state.open_incident = check.open_incident.clone();
                    }
                    if let Some(days) = check.days_left {
                        state.days_left = Some(state.days_left.map_or(days, |d| d.min(days)));
                    }
                }
            }
        }
        out.push(state);
    }
    out.sort_by(|a, b| a.component_id.cmp(&b.component_id));
    Ok(out)
}
