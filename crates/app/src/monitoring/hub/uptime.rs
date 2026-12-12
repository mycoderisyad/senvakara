//! The Uptime tab's calls (MON-IMPL-45): checks and their edits, status,
//! results, incidents, uptime percentages, maintenance windows, and the
//! link of a check to a web endpoint component.
//!
//! Every edit of the check set reads the hub's set (`hub.checks.get`),
//! changes it and puts it back with the next version; two desktops that
//! edit at once both succeed and the later set wins.

mod history;
mod state;
mod windows;

pub use history::{ResultsView, MAX_HOURS, MAX_RESULTS};
pub use state::{CheckStatusView, EndpointState};

pub(crate) use state::worse;

use std::collections::HashMap;
use std::sync::Arc;

use senvakara_core::{CoreError, ErrorCode};
use senvakara_monitor_core::model::{ComponentKind, Source};
use senvakara_monitor_core::protocol::{
    CheckSpec, ChecksList, ChecksPut, HubRequest, IncidentRow, MaintenanceEntry, MaintenanceList,
    Target, MAX_CHECKS,
};
use senvakara_monitor_core::uptime::{CheckResult, Outcome};
use senvakara_storage::{ComponentRecord, ComponentSave};
use serde::Serialize;

use super::checks::{
    self, give_token, heartbeat, is_pause, new_id, paused, spec_of, CheckDraft, HeartbeatToken,
};
use super::text::{tidy, FIELD, SHORT};
use super::{auth, call, chosen, invalid, open, Hub, Need};
use crate::monitoring::connections::now_ms;
use crate::state::{db_err, CmdResult};
use crate::App;
use windows::edit_windows;

/// One check with what the desktop knows of it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckView {
    /// Its `paused` is the same as [`CheckView::paused`].
    #[serde(flatten)]
    pub spec: CheckSpec,
    /// The hub's flag, or the old pause window from an older hub or
    /// desktop. Serialised once, as the flattened spec's `paused`.
    #[serde(skip)]
    pub paused: bool,
    /// The web endpoint it stands for.
    pub component_id: Option<String>,
}

/// The hub's check set.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChecksView {
    pub version: u64,
    pub checks: Vec<CheckView>,
}

/// A check after it was saved; `heartbeat` carries a new heartbeat's
/// token, shown once.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckSaved {
    pub check: CheckView,
    pub heartbeat: Option<HeartbeatToken>,
}

fn tidy_result(result: &mut CheckResult) {
    if let Outcome::Down { reason } | Outcome::NotRun { reason } = &mut result.outcome {
        tidy(reason, SHORT);
    }
}

fn tidy_incident(incident: &mut IncidentRow) {
    tidy(&mut incident.cause, SHORT);
}

fn tidy_spec(spec: &mut CheckSpec) {
    tidy(&mut spec.name, SHORT);
    match &mut spec.target {
        Target::Http(http) => {
            tidy(&mut http.url, FIELD);
            http.accepted.truncate(16);
        }
        Target::Tcp { host, .. }
        | Target::Certificate { host, .. }
        | Target::Ping { host }
        | Target::Dns { name: host, .. } => tidy(host, SHORT),
        Target::Heartbeat { token, .. } => *token = None,
    }
}

fn links(app: &App) -> CmdResult<HashMap<String, String>> {
    Ok(app
        .state
        .db
        .lock()
        .unwrap()
        .hub_check_links()
        .map_err(|e| db_err("monitoring hub", e))?
        .into_iter()
        .map(|l| (l.check_id, l.component_id))
        .collect())
}

async fn maintenance(hub: &Hub) -> CmdResult<Vec<MaintenanceEntry>> {
    let list: MaintenanceList = call(hub, HubRequest::MaintenanceGet, Need::Uptime).await?;
    Ok(list.windows)
}

fn views(
    list: ChecksList,
    windows: &[MaintenanceEntry],
    links: &HashMap<String, String>,
) -> ChecksView {
    let now = now_ms();
    ChecksView {
        version: list.version,
        checks: list
            .checks
            .into_iter()
            .take(MAX_CHECKS)
            .map(|mut spec| {
                tidy_spec(&mut spec);
                spec.paused = spec.paused || paused(windows, &spec.id, now);
                CheckView {
                    paused: spec.paused,
                    component_id: links.get(&spec.id).cloned(),
                    spec,
                }
            })
            .collect(),
    }
}

/// Reads the hub's set, lets `edit` change it and puts it back with the
/// next version. Returns the stored set.
async fn edit_checks<R>(
    app: &App,
    hub: &Hub,
    edit: impl FnOnce(&mut Vec<CheckSpec>) -> CmdResult<R>,
) -> CmdResult<(ChecksList, R)> {
    let current: ChecksList = call(hub, HubRequest::ChecksGet, Need::Uptime).await?;
    let mut checks = current.checks;
    let outcome = edit(&mut checks)?;
    if checks.len() > MAX_CHECKS {
        return Err(invalid(format!("A hub runs at most {MAX_CHECKS} checks")));
    }
    let put = ChecksPut {
        auth: auth(app, hub)?,
        version: current.version.saturating_add(1),
        checks,
    };
    let stored: ChecksList = call(hub, HubRequest::ChecksPut(put), Need::Uptime).await?;
    Ok((stored, outcome))
}

fn check_component(app: &App, component_id: Option<&str>) -> CmdResult<()> {
    let Some(id) = component_id else {
        return Ok(());
    };
    let component = app
        .state
        .db
        .lock()
        .unwrap()
        .get_component(id)
        .map_err(|e| db_err("monitoring", e))?;
    if ComponentKind::parse(&component.kind) != Some(ComponentKind::WebEndpoint) {
        return Err(invalid("A check can stand only for a web endpoint"));
    }
    Ok(())
}

fn link(app: &App, check_id: &str, component_id: Option<&str>) -> CmdResult<()> {
    app.state
        .db
        .lock()
        .unwrap()
        .link_hub_check(check_id, component_id)
        .map_err(|e| db_err("monitoring hub", e))
}

fn public_url(app: &App) -> Option<String> {
    chosen(app).ok().flatten().and_then(|r| r.public_url)
}

/// Saves `draft` as check `id` (new when `existing` is false); a new
/// heartbeat, or one with `renew`, gets a fresh token.
async fn save_check(
    app: &Arc<App>,
    id: String,
    draft: CheckDraft,
    existing: bool,
    renew: bool,
) -> CmdResult<CheckSaved> {
    let mut spec = spec_of(&id, &draft);
    if let Some(problem) = checks::problem(&spec) {
        return Err(invalid(problem));
    }
    check_component(app, draft.component_id.as_deref())?;
    let hub = open(app, Need::Uptime).await?;
    let (stored, token) = edit_checks(app, &hub, |checks| {
        let at = checks.iter().position(|c| c.id == id);
        let was_heartbeat =
            at.is_some_and(|i| matches!(checks[i].target, Target::Heartbeat { .. }));
        let token = if renew || !was_heartbeat {
            give_token(&mut spec)
        } else {
            None
        };
        match (at, existing) {
            (Some(i), true) => {
                // An edit keeps the pause; only a pause or resume moves it.
                spec.paused = checks[i].paused;
                checks[i] = spec;
            }
            (None, false) => checks.push(spec),
            (None, true) => return Err(invalid("The hub has no such check")),
            (Some(_), false) => return Err(invalid("A check with that id exists")),
        }
        Ok(token)
    })
    .await?;
    link(app, &id, draft.component_id.as_deref())?;
    let windows = maintenance(&hub).await.unwrap_or_default();
    let view = views(stored, &windows, &links(app)?)
        .checks
        .into_iter()
        .find(|c| c.spec.id == id)
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::InternalError,
                "The hub did not keep the check it was given",
            )
        })?;
    let url = public_url(app);
    Ok(CheckSaved {
        check: view,
        heartbeat: token.map(|t| heartbeat(&id, t, url.as_deref())),
    })
}

impl App {
    /// The hub's checks, with pause (the hub's flag or an old pause window)
    /// and link.
    pub async fn monitoring_hub_checks(self: &Arc<Self>) -> CmdResult<ChecksView> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Uptime).await?;
            let list: ChecksList = call(&hub, HubRequest::ChecksGet, Need::Uptime).await?;
            let windows = maintenance(&hub).await?;
            Ok(views(list, &windows, &links(&app)?))
        })
        .await
    }

    /// Adds a check. A heartbeat gets its token, shown once in the answer.
    pub async fn monitoring_hub_add_check(
        self: &Arc<Self>,
        draft: CheckDraft,
    ) -> CmdResult<CheckSaved> {
        let app = self.clone();
        self.run(async move { save_check(&app, new_id(), draft, false, false).await })
            .await
    }

    /// Replaces check `check_id` with `draft`; its history stays while its
    /// kind does. A heartbeat keeps its token; one that became a heartbeat
    /// gets one.
    pub async fn monitoring_hub_edit_check(
        self: &Arc<Self>,
        check_id: String,
        draft: CheckDraft,
    ) -> CmdResult<CheckSaved> {
        let app = self.clone();
        self.run(async move { save_check(&app, check_id, draft, true, false).await })
            .await
    }

    /// Gives heartbeat `check_id` a new token, shown once; the old one
    /// stops working.
    pub async fn monitoring_hub_renew_heartbeat(
        self: &Arc<Self>,
        check_id: String,
    ) -> CmdResult<HeartbeatToken> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Uptime).await?;
            let (_, token) = edit_checks(&app, &hub, |checks| {
                let spec = checks
                    .iter_mut()
                    .find(|c| c.id == check_id)
                    .ok_or_else(|| invalid("The hub has no such check"))?;
                give_token(spec).ok_or_else(|| invalid("Only a heartbeat has a token"))
            })
            .await?;
            Ok(heartbeat(&check_id, token, public_url(&app).as_deref()))
        })
        .await
    }

    /// Removes check `check_id` with its history, its pause and its link.
    pub async fn monitoring_hub_remove_check(self: &Arc<Self>, check_id: String) -> CmdResult<()> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Uptime).await?;
            edit_checks(&app, &hub, |checks| {
                let before = checks.len();
                checks.retain(|c| c.id != check_id);
                if checks.len() == before {
                    return Err(invalid("The hub has no such check"));
                }
                Ok(())
            })
            .await?;
            let id = check_id.clone();
            edit_windows(&app, &hub, move |windows| {
                windows.retain(|w| !(is_pause(w) && w.check_id.as_deref() == Some(id.as_str())));
            })
            .await?;
            link(&app, &check_id, None)
        })
        .await
    }

    /// Links check `check_id` to the web endpoint `component_id`, or
    /// unlinks it with `None`. Its state then feeds that endpoint's rules
    /// and the All apps view.
    pub fn monitoring_hub_link_check(
        &self,
        check_id: String,
        component_id: Option<String>,
    ) -> CmdResult<()> {
        check_component(self, component_id.as_deref())?;
        link(self, &check_id, component_id.as_deref())
    }

    /// Adds a web endpoint component watched by the hub to `app_id`, with
    /// its default rules (endpoint down, certificate expiring). Link checks
    /// to it with [`App::monitoring_hub_link_check`] or a draft's
    /// `component_id`.
    pub fn monitoring_hub_add_endpoint(
        &self,
        app_id: String,
        name: String,
        url: String,
    ) -> CmdResult<ComponentRecord> {
        let url = url.trim().to_string();
        if let Some(problem) = checks::problem(&spec_of(
            "x",
            &CheckDraft {
                name: "x".into(),
                interval_secs: 60,
                timeout_secs: 10,
                window: Default::default(),
                allow_private: false,
                target: serde_json::from_value(serde_json::json!({"type": "http", "url": url}))
                    .map_err(|_| invalid("The address is not one line of text"))?,
                component_id: None,
            },
        )) {
            return Err(invalid(problem));
        }
        let save = ComponentSave {
            app_id,
            name: name.trim().to_string(),
            kind: ComponentKind::WebEndpoint.as_str().to_string(),
            host_id: None,
            locator: url,
            sources: vec![Source::Hub.as_str().to_string()],
        };
        let mut db = self.state.db.lock().unwrap();
        let added = db
            .add_components(std::slice::from_ref(&save))
            .map_err(|e| db_err("monitoring", e))?;
        crate::monitoring::alerts::seed_quietly(&mut db, &added);
        added
            .into_iter()
            .next()
            .ok_or_else(|| CoreError::internal("the endpoint was not added"))
    }
}
