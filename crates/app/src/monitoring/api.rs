//! The Monitoring section's entry points on [`App`] (MON-IMPL-11..14).
//! Every one returns a [`CmdResult`]; nothing here asks the user anything.

use std::collections::HashMap;
use std::sync::Arc;

use senvakara_core::{CoreError, ErrorCode};
use senvakara_monitor_core::model::{ComponentKind, Source};
use senvakara_monitor_core::scan::{parse_scan, Locator};
use senvakara_storage::{AppRecord, ComponentRecord, ComponentSave};

use super::collect;
use super::scheduler::Budget;
use super::views::{
    AppRef, AppSummary, ComponentPick, HostSummary, LiveEvent, ProposalView, ScanView, UseState,
    WatchId, WatchScope,
};
use crate::sink::Sink;
use crate::state::{db_err, CmdResult};
use crate::App;

fn invalid(message: String) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

const NOT_ON_SCREEN: &str = "Live values are read only while Monitoring is open";

impl App {
    /// Every app with its component count, by name.
    pub fn monitoring_apps(&self) -> CmdResult<Vec<AppRecord>> {
        let db = self.state.db.lock().unwrap();
        db.list_apps().map_err(|e| db_err("monitoring", e))
    }

    pub fn monitoring_add_app(&self, name: String) -> CmdResult<AppRecord> {
        let db = self.state.db.lock().unwrap();
        db.create_app(&name).map_err(|e| db_err("monitoring", e))
    }

    pub fn monitoring_rename_app(&self, app_id: String, name: String) -> CmdResult<AppRecord> {
        let db = self.state.db.lock().unwrap();
        db.rename_app(&app_id, &name)
            .map_err(|e| db_err("monitoring", e))
    }

    /// Deletes the app and its components, nothing else.
    pub fn monitoring_delete_app(&self, app_id: String) -> CmdResult<()> {
        let db = self.state.db.lock().unwrap();
        db.delete_app(&app_id).map_err(|e| db_err("monitoring", e))
    }

    pub fn monitoring_components(&self, app_id: String) -> CmdResult<Vec<ComponentRecord>> {
        let db = self.state.db.lock().unwrap();
        db.get_app(&app_id).map_err(|e| db_err("monitoring", e))?;
        db.list_components(&app_id)
            .map_err(|e| db_err("monitoring", e))
    }

    pub fn monitoring_remove_component(&self, component_id: String) -> CmdResult<()> {
        let db = self.state.db.lock().unwrap();
        db.delete_component(&component_id)
            .map_err(|e| db_err("monitoring", e))
    }

    /// Scans `host_id` in one read-only exec and proposes what runs there.
    /// Nothing is stored: see [`App::monitoring_confirm`].
    pub async fn monitoring_scan_host(self: &Arc<Self>, host_id: String) -> CmdResult<ScanView> {
        let app = self.clone();
        self.run(async move {
            let text = collect::scan(&app, &host_id).await?;
            scan_view(&app, host_id, &text)
        })
        .await
    }

    /// Adds the proposals the user ticked to `app_id`, in one transaction.
    /// A pick is checked again here: its kind must be one a scan finds
    /// and its locator must parse. One already in the app is returned as
    /// stored, not added twice.
    pub fn monitoring_confirm(
        &self,
        app_id: String,
        host_id: String,
        picks: Vec<ComponentPick>,
    ) -> CmdResult<Vec<ComponentRecord>> {
        let mut saves = Vec::new();
        for pick in &picks {
            let kind = ComponentKind::parse(&pick.kind)
                .filter(|kind| kind.runs_on_host())
                .ok_or_else(|| invalid(format!("{} is not a kind a scan finds", pick.kind)))?;
            let locator = Locator::parse(kind, &pick.locator)
                .ok_or_else(|| invalid(format!("{} does not name a {kind}", pick.locator)))?;
            saves.push(ComponentSave {
                app_id: app_id.clone(),
                name: pick.name.trim().to_string(),
                kind: kind.as_str().to_string(),
                host_id: Some(host_id.clone()),
                locator: locator.to_text(),
                sources: vec![Source::Agentless.as_str().to_string()],
            });
        }
        if saves.is_empty() {
            return Ok(Vec::new());
        }
        let mut db = self.state.db.lock().unwrap();
        let added = db
            .add_components(&saves)
            .map_err(|e| db_err("monitoring", e))?;
        // Each new component gets its default rules (MON-IMPL-29).
        super::alerts::seed_quietly(&mut db, &added);
        Ok(added)
    }

    /// Tells the scheduler whether the section is on screen. Leaving it
    /// stops every read at once; nothing is read until it is back.
    pub fn monitoring_set_visible(self: &Arc<Self>, visible: bool) -> CmdResult<()> {
        self.monitor.service.scheduler(self).set_visible(visible);
        Ok(())
    }

    /// Live values of `scope` go to `sink` while the section is visible:
    /// one [`LiveEvent`] per read of each host the scope covers.
    pub fn monitoring_watch(
        self: &Arc<Self>,
        scope: WatchScope,
        sink: Sink<LiveEvent>,
    ) -> CmdResult<WatchId> {
        {
            let db = self.state.db.lock().unwrap();
            match &scope {
                WatchScope::App { app_id } => {
                    db.get_app(app_id).map_err(|e| db_err("monitoring", e))?;
                }
                WatchScope::Host { host_id } => {
                    db.get_host(host_id).map_err(|e| db_err("monitoring", e))?;
                }
                WatchScope::AllApps => {}
            }
        }
        Ok(self.monitor.service.scheduler(self).watch(scope, sink))
    }

    pub fn monitoring_unwatch(self: &Arc<Self>, id: WatchId) -> CmdResult<()> {
        self.monitor.service.scheduler(self).unwatch(id);
        Ok(())
    }

    pub fn monitoring_budget(self: &Arc<Self>) -> CmdResult<Budget> {
        Ok(self.monitor.service.budget(self))
    }

    /// Sets the read budget; returns it as kept (raised to its floors).
    pub fn monitoring_set_budget(self: &Arc<Self>, budget: Budget) -> CmdResult<Budget> {
        Ok(self.monitor.service.scheduler(self).set_budget(budget))
    }

    /// The All apps view: each app with the sum of its components' newest
    /// values, `None` with a reason where there is none.
    pub fn monitoring_overview(self: &Arc<Self>) -> CmdResult<Vec<AppSummary>> {
        let (apps, components) = {
            let db = self.state.db.lock().unwrap();
            let apps = db.list_apps().map_err(|e| db_err("monitoring", e))?;
            let components = db
                .list_host_components()
                .map_err(|e| db_err("monitoring", e))?;
            (apps, components)
        };
        let scheduler = self.monitor.service.scheduler(self);
        let visible = scheduler.is_visible();
        let uses = scheduler.latest(|latest| latest.uses.clone());
        Ok(apps
            .into_iter()
            .map(|app| {
                let own: Vec<&ComponentRecord> = components
                    .iter()
                    .filter(|c| c.app_id == app.id && collect::locator(c).is_some())
                    .collect();
                summary(app, &own, &uses, visible)
            })
            .collect())
    }

    /// The host view: every SSH host with its components, the apps they
    /// belong to and its newest metrics.
    pub fn monitoring_hosts(self: &Arc<Self>) -> CmdResult<Vec<HostSummary>> {
        let (hosts, apps, components) = {
            let db = self.state.db.lock().unwrap();
            let err = |e| db_err("monitoring", e);
            (
                db.list_hosts().map_err(err)?,
                db.list_apps().map_err(err)?,
                db.list_host_components().map_err(err)?,
            )
        };
        let names: HashMap<&str, &str> = apps
            .iter()
            .map(|a| (a.id.as_str(), a.name.as_str()))
            .collect();
        let scheduler = self.monitor.service.scheduler(self);
        let visible = scheduler.is_visible();
        let (metrics, notes) =
            scheduler.latest(|latest| (latest.metrics.clone(), latest.notes.clone()));
        Ok(hosts
            .into_iter()
            .filter(|host| !host.is_local && host.ssh.is_some())
            .map(|host| {
                let on_host: Vec<&ComponentRecord> = components
                    .iter()
                    .filter(|c| c.host_id.as_deref() == Some(host.id.as_str()))
                    .collect();
                let mut refs: Vec<AppRef> = Vec::new();
                for c in &on_host {
                    if !refs.iter().any(|r| r.id == c.app_id) {
                        refs.push(AppRef {
                            id: c.app_id.clone(),
                            name: names.get(c.app_id.as_str()).unwrap_or(&"").to_string(),
                        });
                    }
                }
                let metrics = metrics.get(&host.id).cloned();
                let reason = match (&metrics, notes.get(&host.id)) {
                    (_, Some(note)) => Some(note.clone()),
                    (None, None) if !visible => Some(NOT_ON_SCREEN.to_string()),
                    (None, None) => Some("No reading yet".to_string()),
                    (Some(_), None) => None,
                };
                HostSummary {
                    host_id: host.id,
                    name: host.display_name,
                    components: on_host.len() as u32,
                    apps: refs,
                    metrics,
                    reason,
                }
            })
            .collect())
    }
}

pub(super) fn summary(
    app: AppRecord,
    components: &[&ComponentRecord],
    uses: &HashMap<String, super::views::ComponentUse>,
    visible: bool,
) -> AppSummary {
    let values: Vec<_> = components
        .iter()
        .filter_map(|c| uses.get(&c.id))
        .filter(|u| u.state == UseState::Measured)
        .collect();
    let sum_f = |f: fn(&super::views::ComponentUse) -> Option<f64>| {
        values.iter().filter_map(|u| f(u)).reduce(|a, b| a + b)
    };
    let cpu = sum_f(|u| u.cpu_percent);
    let memory = values
        .iter()
        .filter_map(|u| u.memory_bytes)
        .reduce(|a, b| a + b);
    let measured = values.len() as u32;
    let reason = if components.is_empty() {
        Some("No component on a host to measure".to_string())
    } else if !visible {
        Some(NOT_ON_SCREEN.to_string())
    } else if measured == 0 {
        components
            .iter()
            .filter_map(|c| uses.get(&c.id))
            .find_map(|u| u.reason.clone())
            .or_else(|| Some("No reading yet".to_string()))
    } else if (measured as usize) < components.len() {
        Some(format!(
            "{measured} of {} components measured",
            components.len()
        ))
    } else if cpu.is_none() {
        Some("CPU needs a second reading".to_string())
    } else {
        None
    };
    AppSummary {
        app,
        cpu_percent: if visible { cpu } else { None },
        memory_bytes: if visible { memory } else { None },
        measured: if visible { measured } else { 0 },
        approximate: visible && values.iter().any(|u| u.approximate),
        reason,
    }
}

/// The scan's proposals with the apps that already have each.
pub(super) fn scan_view(app: &App, host_id: String, text: &str) -> CmdResult<ScanView> {
    let report = parse_scan(text);
    let (apps, components) = {
        let db = app.state.db.lock().unwrap();
        let err = |e| db_err("monitoring", e);
        (
            db.list_apps().map_err(err)?,
            db.list_host_components().map_err(err)?,
        )
    };
    let proposals = report
        .proposals
        .into_iter()
        .map(|proposal| {
            let already_in = components
                .iter()
                .filter(|c| {
                    c.host_id.as_deref() == Some(host_id.as_str())
                        && c.kind == proposal.kind.as_str()
                        && c.locator == proposal.locator
                })
                .filter_map(|c| apps.iter().find(|a| a.id == c.app_id))
                .map(|a| AppRef {
                    id: a.id.clone(),
                    name: a.name.clone(),
                })
                .collect();
            ProposalView {
                proposal,
                already_in,
            }
        })
        .collect();
    Ok(ScanView {
        host_id,
        cgroup: report.cgroup,
        resource_use_supported: report.cgroup.is_supported(),
        root: report.root,
        complete: report.complete,
        proposals,
        unseen: report.unseen,
    })
}
