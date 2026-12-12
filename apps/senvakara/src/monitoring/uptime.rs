//! The uptime checks of the hub (MON-IMPL-45; `docs/MONITORING.md` section 5.2): every check
//! on the Hub page, and on the Uptime tab of an app the checks that stand for its web
//! endpoints. A check has its state, its last result, its open incident and the days its
//! certificate has left; opened, it shows its history (`history`). Checks are added, edited,
//! paused and removed here, and the hub's maintenance windows are kept (`edit`).
//!
//! The hub is asked when the page or the tab opens, on "Read again" and after a change; never
//! on a timer. One read runs at a time, its parts one after the other, and an answer to an
//! older read is dropped. Everything the hub sends is untrusted text: plain, cut, and no
//! link is opened.

mod edit;
mod form;
mod history;
mod words;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{
    CheckStatusView, CheckView, ChecksView, ComponentRecord, MaintenanceEntry,
};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::confirm::{Pending, Question};
use crate::{App, HubCheck, HubIncident, HubWindow, MainWindow, MonHub};

use super::chart::local_offset_ms;
use super::hub::{HubAsk, Scope};
use super::tabs::{Tab, ENDPOINT_KIND};
use super::wording::{plain, said, NAME_CAP};
use super::{sync_rows, Page};

use self::words::{check_row, unwatched_note, window_row, KINDS, RANGES};

pub(in crate::monitoring) use self::words::days_text;

const READING: &str = "Asking the hub...";
const NO_CHECK: &str = "No check yet. Add one to watch an address, a port, a certificate or a \
                        job that runs on a schedule.";
const NO_CHECK_OF_APP: &str = "No check stands for an endpoint of this app yet.";

/// What one read of the checks brings.
type Read = (ChecksView, Vec<CheckStatusView>, Vec<MaintenanceEntry>);

#[derive(Default)]
pub(super) struct Uptime {
    /// What the panel on screen shows; `None` while neither the Hub page nor an Uptime tab
    /// is in front.
    scope: RefCell<Option<Scope>>,
    /// The checks were read for the hub as it is now.
    loaded: Cell<bool>,
    reading: Cell<bool>,
    /// Bumped by every read and when the panel leaves: an older answer is dropped.
    request: Cell<u64>,
    checks: RefCell<Vec<CheckView>>,
    statuses: RefCell<Vec<CheckStatusView>>,
    windows: RefCell<Vec<MaintenanceEntry>>,
    /// What the last read or change said, and whether it failed.
    status: RefCell<(String, bool)>,
    history: history::History,
    forms: edit::Forms,
    check_model: Rc<VecModel<HubCheck>>,
    incident_model: Rc<VecModel<HubIncident>>,
    window_model: Rc<VecModel<HubWindow>>,
}

/// A web endpoint as a check can stand for it: its component id and "website of Shop".
pub(super) fn endpoint_label(component: &ComponentRecord, app: Option<&str>) -> String {
    let name = plain(&component.name, NAME_CAP);
    match app {
        Some(app) => format!("{name} of {}", plain(app, NAME_CAP)),
        None => name,
    }
}

impl App {
    /// Connect the uptime panel to its handlers.
    pub(super) fn monitoring_uptime_init(self: &Rc<Self>, ui: &MainWindow) {
        let view = ui.global::<MonHub>();
        let uptime = &self.mon.uptime;
        view.set_checks(ModelRc::from(uptime.check_model.clone()));
        view.set_incidents(ModelRc::from(uptime.incident_model.clone()));
        view.set_windows(ModelRc::from(uptime.window_model.clone()));
        let words = |list: &[&str]| -> ModelRc<SharedString> {
            let list: Vec<SharedString> = list.iter().map(|word| (*word).into()).collect();
            ModelRc::new(VecModel::from(list))
        };
        view.set_chk_kinds(words(&KINDS));
        view.set_ranges(words(&RANGES.map(|(word, _)| word)));
        macro_rules! wire {
            ($on:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = self.clone();
                view.$on(move |$($arg),*| $body);
            }};
        }
        wire!(on_up_read, |app| app.monitoring_uptime_again());
        wire!(on_up_toggle, |app, id| app.monitoring_uptime_toggle(&id));
        wire!(on_up_add, |app| app.monitoring_uptime_add());
        wire!(on_up_edit, |app, id| app.monitoring_uptime_edit(&id));
        wire!(on_up_pause, |app, id, on| app
            .monitoring_uptime_pause(&id, on));
        wire!(on_up_remove, |app, id| app.monitoring_uptime_remove(&id));
        wire!(on_up_renew, |app, id| app.monitoring_uptime_renew(&id));
        wire!(on_endpoint_add, |app| app.monitoring_endpoint_add());
        wire!(on_range_picked, |app, index| app
            .monitoring_uptime_range(index));
        wire!(on_incidents_next, |app| app
            .monitoring_uptime_incidents_next());
        wire!(on_window_add, |app,
                              label,
                              scope,
                              weekly,
                              start,
                              end,
                              weekday,
                              time,
                              minutes| {
            app.monitoring_window_add(
                scope,
                form::WindowFields {
                    label: &label,
                    weekly,
                    start: &start,
                    end: &end,
                    weekday,
                    time: &time,
                    minutes: &minutes,
                },
            )
        });
        wire!(on_window_remove, |app, index| app
            .monitoring_window_remove(index));
        wire!(on_chk_save, |app| app.monitoring_check_save());
        wire!(on_end_save, |app| app.monitoring_endpoint_save());
    }

    /// What the uptime panel on screen shows, if one is in front.
    fn monitoring_uptime_scope(&self) -> Option<Scope> {
        if !self.mon.shown.get() {
            return None;
        }
        match &*self.mon.page.borrow() {
            Page::Hub => Some(Scope::Hub),
            Page::App(id) if self.mon.tab.get() == Tab::Uptime => Some(Scope::App(id.clone())),
            _ => None,
        }
    }

    /// Show the checks of what is in front now, and read them when they were not. Called
    /// whenever the page, the tab, the components or the hub's state change.
    pub(super) fn monitoring_uptime_sync(self: &Rc<Self>) {
        let uptime = &self.mon.uptime;
        let Some(scope) = self.monitoring_uptime_scope() else {
            self.monitoring_uptime_leave();
            return;
        };
        if uptime.scope.borrow().as_ref() != Some(&scope) {
            // Another app's tab or the Hub page: the open history belongs to the old panel.
            self.monitoring_uptime_close();
            *uptime.scope.borrow_mut() = Some(scope);
        }
        match self.monitoring_hub_gap(false) {
            Some(gap) => {
                uptime.loaded.set(false);
                uptime.checks.borrow_mut().clear();
                uptime.statuses.borrow_mut().clear();
                uptime.windows.borrow_mut().clear();
                self.monitoring_uptime_close();
                if gap.is_empty() {
                    self.monitoring_hub_ensure();
                    *uptime.status.borrow_mut() = (READING.to_string(), false);
                } else {
                    *uptime.status.borrow_mut() = (gap, false);
                }
            }
            None if !uptime.loaded.get() && !uptime.reading.get() => self.monitoring_uptime_read(),
            None => {}
        }
        self.monitoring_uptime_publish();
    }

    /// The panel left the screen: nothing of its reads is kept, and answers still on their
    /// way are dropped.
    pub(super) fn monitoring_uptime_leave(&self) {
        let uptime = &self.mon.uptime;
        if uptime.scope.borrow_mut().take().is_none() {
            return;
        }
        uptime.request.set(uptime.request.get() + 1);
        uptime.reading.set(false);
        uptime.loaded.set(false);
        uptime.checks.borrow_mut().clear();
        uptime.statuses.borrow_mut().clear();
        uptime.windows.borrow_mut().clear();
        *uptime.status.borrow_mut() = Default::default();
        self.monitoring_uptime_close();
        uptime.check_model.set_vec(Vec::new());
        uptime.window_model.set_vec(Vec::new());
    }

    /// "Read again": the checks, and the history of the open one.
    fn monitoring_uptime_again(self: &Rc<Self>) {
        if self.monitoring_hub_gap(false).is_some() {
            self.monitoring_hub_load(true);
            return;
        }
        self.monitoring_uptime_read();
        self.monitoring_uptime_history_read();
    }

    /// Read the checks, their states and the maintenance windows, one after the other.
    fn monitoring_uptime_read(self: &Rc<Self>) {
        let uptime = &self.mon.uptime;
        if uptime.scope.borrow().is_none() || uptime.reading.get() {
            return;
        }
        let request = uptime.request.get() + 1;
        uptime.request.set(request);
        uptime.reading.set(true);
        if !uptime.loaded.get() {
            *uptime.status.borrow_mut() = (READING.to_string(), false);
        }
        self.monitoring_uptime_publish();
        let backend = self.backend.clone();
        self.run(
            async move {
                let checks = backend.monitoring_hub_checks().await?;
                let statuses = backend.monitoring_hub_check_status().await?;
                let windows = backend.monitoring_hub_maintenance().await?;
                Ok((checks, statuses, windows))
            },
            move |app, result| app.monitoring_uptime_loaded(request, result),
        );
    }

    fn monitoring_uptime_loaded(self: &Rc<Self>, request: u64, result: Result<Read, CoreError>) {
        let uptime = &self.mon.uptime;
        if request != uptime.request.get() {
            return;
        }
        uptime.reading.set(false);
        match result {
            Ok((checks, statuses, windows)) => {
                uptime.loaded.set(true);
                *uptime.checks.borrow_mut() = checks.checks;
                *uptime.statuses.borrow_mut() = statuses;
                *uptime.windows.borrow_mut() = windows;
                *uptime.status.borrow_mut() = Default::default();
            }
            Err(error) => {
                // A failed first read is not asked again by every redraw: "Read again" does.
                uptime.loaded.set(true);
                *uptime.status.borrow_mut() = (said(&error), true);
            }
        }
        // The open check may be gone.
        let open = uptime.history.open();
        if open.is_some_and(|open| !uptime.checks.borrow().iter().any(|c| c.spec.id == open)) {
            self.monitoring_uptime_close();
        }
        self.monitoring_uptime_publish();
    }

    /// What a change to a check said: shown as the panel's state until the next read.
    fn monitoring_uptime_said(self: &Rc<Self>, result: Result<(), CoreError>) {
        let uptime = &self.mon.uptime;
        let failed = result.as_ref().err().map(said);
        self.monitoring_uptime_read();
        if let Some(failed) = failed {
            *uptime.status.borrow_mut() = (failed, true);
            self.monitoring_uptime_publish();
        }
    }

    /// The web endpoints a check of this panel can stand for, with "website of Shop".
    fn monitoring_uptime_endpoints(&self) -> Vec<(String, String)> {
        let scope = self.mon.uptime.scope.borrow().clone();
        let apps = self.mon.apps.borrow();
        self.mon
            .components
            .borrow()
            .iter()
            .filter(|component| component.kind == ENDPOINT_KIND)
            .filter(|component| match &scope {
                Some(Scope::App(id)) => component.app_id == *id,
                _ => true,
            })
            .map(|component| {
                let app = apps
                    .iter()
                    .find(|app| app.app.id == component.app_id)
                    .map(|app| app.app.name.as_str());
                (component.id.clone(), endpoint_label(component, app))
            })
            .collect()
    }

    /// The checks of the panel: all of them on the Hub page, on an app's tab the ones that
    /// stand for its endpoints.
    fn monitoring_uptime_shown(&self) -> Vec<CheckView> {
        let uptime = &self.mon.uptime;
        let on_app = matches!(&*uptime.scope.borrow(), Some(Scope::App(_)));
        let endpoints = self.monitoring_uptime_endpoints();
        uptime
            .checks
            .borrow()
            .iter()
            .filter(|check| {
                !on_app
                    || check
                        .component_id
                        .as_ref()
                        .is_some_and(|id| endpoints.iter().any(|(endpoint, _)| endpoint == id))
            })
            .cloned()
            .collect()
    }

    /// Draw the panel from what is known now.
    fn monitoring_uptime_publish(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonHub>();
        let uptime = &self.mon.uptime;
        let on_app = matches!(&*uptime.scope.borrow(), Some(Scope::App(_)));
        let endpoints = self.monitoring_uptime_endpoints();
        let label = |check: &CheckView| {
            let id = check.component_id.as_ref()?;
            endpoints
                .iter()
                .find(|(endpoint, _)| endpoint == id)
                .map(|(_, label)| label.as_str())
        };
        let shown = self.monitoring_uptime_shown();
        let statuses = uptime.statuses.borrow();
        let rows: Vec<HubCheck> = shown
            .iter()
            .map(|check| {
                check_row(
                    check,
                    statuses.iter().find(|status| status.id == check.spec.id),
                    label(check),
                    &local_offset_ms,
                )
            })
            .collect();
        sync_rows(&uptime.check_model, rows);
        let (mut status, failed) = uptime.status.borrow().clone();
        if status.is_empty() && uptime.loaded.get() && shown.is_empty() {
            status = if on_app { NO_CHECK_OF_APP } else { NO_CHECK }.to_string();
        }
        view.set_up_app(on_app);
        view.set_up_status(status.into());
        view.set_up_failed(failed);
        view.set_up_reading(uptime.reading.get());
        let watched = endpoints
            .iter()
            .filter(|(id, _)| shown.iter().any(|c| c.component_id.as_ref() == Some(id)))
            .count();
        view.set_up_note(
            if on_app && uptime.loaded.get() && !failed {
                unwatched_note(endpoints.len(), watched)
            } else {
                String::new()
            }
            .into(),
        );
        view.set_open(uptime.history.open().unwrap_or_default().into());

        let checks = uptime.checks.borrow();
        let windows: Vec<HubWindow> = uptime
            .windows
            .borrow()
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let check = entry.check_id.as_ref().and_then(|id| {
                    checks
                        .iter()
                        .find(|check| check.spec.id == *id)
                        .map(|check| check.spec.name.as_str())
                });
                window_row(index, entry, check, &local_offset_ms)
            })
            .collect();
        sync_rows(&uptime.window_model, windows);
        let scopes: Vec<SharedString> = std::iter::once("Every check".into())
            .chain(
                checks
                    .iter()
                    .map(|check| plain(&check.spec.name, NAME_CAP).into()),
            )
            .collect();
        view.set_window_scopes(ModelRc::new(VecModel::from(scopes)));
    }

    /// The check with this id, as it was last read.
    fn monitoring_uptime_check(&self, id: &str) -> Option<CheckView> {
        self.mon
            .uptime
            .checks
            .borrow()
            .iter()
            .find(|check| check.spec.id == id)
            .cloned()
    }

    /// Whether checks can be changed now: the hub answers and this app has its write secret.
    fn monitoring_uptime_writable(&self) -> bool {
        self.monitoring_hub_gap(false).is_none()
            && super::hub::write_reason(self.monitoring_hub_status().as_ref()).is_empty()
    }

    /// "Pause" or "Resume" on a check. A paused check still runs, but opens no incident.
    fn monitoring_uptime_pause(self: &Rc<Self>, id: &str, on: bool) {
        if !self.monitoring_uptime_writable() || self.monitoring_uptime_check(id).is_none() {
            return;
        }
        let backend = self.backend.clone();
        let id = id.to_string();
        self.run(
            async move { backend.monitoring_hub_pause_check(id, on).await },
            move |app, result| app.monitoring_uptime_said(result),
        );
    }

    /// Ask before a check and its history are removed.
    fn monitoring_uptime_remove(&self, id: &str) {
        let Some(check) = self.monitoring_uptime_check(id) else {
            return;
        };
        if !self.monitoring_uptime_writable() {
            return;
        }
        self.ask(
            Question {
                title: format!("Remove the check {}?", plain(&check.spec.name, NAME_CAP)),
                body: "The hub stops running it and deletes its results and incidents. This \
                       cannot be undone."
                    .to_string(),
                confirm: "Remove check".to_string(),
                danger: true,
            },
            Pending::MonitoringHub(HubAsk::RemoveCheck(check.spec.id)),
        );
    }

    pub(super) fn monitoring_uptime_remove_confirmed(self: &Rc<Self>, id: String) {
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_hub_remove_check(id).await },
            move |app, result| app.monitoring_uptime_said(result),
        );
    }

    /// "New token" on a heartbeat check: ask first, since the old URL stops working.
    fn monitoring_uptime_renew(&self, id: &str) {
        let Some(check) = self.monitoring_uptime_check(id) else {
            return;
        };
        if !self.monitoring_uptime_writable() {
            return;
        }
        self.ask(
            Question {
                title: format!(
                    "Make a new token for {}?",
                    plain(&check.spec.name, NAME_CAP)
                ),
                body: "The ping URL in use stops working at once. The new one is shown once: \
                       put it into the job that calls it."
                    .to_string(),
                confirm: "Make new token".to_string(),
                danger: true,
            },
            Pending::MonitoringHub(HubAsk::RenewHeartbeat(check.spec.id)),
        );
    }

    pub(super) fn monitoring_uptime_renew_confirmed(self: &Rc<Self>, id: String) {
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_hub_renew_heartbeat(id).await },
            move |app, result| match result {
                Ok(token) => app.monitoring_heartbeat_show(token),
                Err(error) => app.monitoring_uptime_said(Err(error)),
            },
        );
    }
}
