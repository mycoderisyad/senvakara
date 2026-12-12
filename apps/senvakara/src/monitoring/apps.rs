//! The app list and what is open beside it: reading the apps, choosing a page, sorting the
//! table, and adding, renaming and deleting an app.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use senvakara_app::monitoring::{AppSummary, ComponentRecord, HostSummary};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::confirm::{Pending, Question};
use crate::inventory::friendly;
use crate::{App, MonApp, MonAppRow, Monitoring};

use super::names::{name_problem, tidy};
use super::overview::reading;
use super::status::{roll_up, Status};
use super::table::{column_views, next_sort, row_view, sort_rows, AppRow, Column};
use super::tabs::{available, Tab};
use super::wording::{count, plain, NAME_CAP};
use super::{sync_rows, Naming, Page};

/// The row of the app list the first app is on: All apps, Hosts, Connections and Hub come
/// before.
const FIRST_APP_ROW: i32 = 4;

/// What one reload reads.
struct Loaded {
    apps: Vec<AppSummary>,
    components: Vec<ComponentRecord>,
    hosts: Vec<HostSummary>,
    interval_secs: u64,
}

fn load(backend: &Arc<senvakara_app::App>) -> Result<Loaded, CoreError> {
    let apps = backend.monitoring_overview()?;
    let mut components = Vec::new();
    for app in &apps {
        // An app deleted since the line above has no components to add.
        if let Ok(list) = backend.monitoring_components(app.app.id.clone()) {
            components.extend(list);
        }
    }
    Ok(Loaded {
        apps,
        components,
        hosts: backend.monitoring_hosts()?,
        interval_secs: backend.monitoring_budget()?.interval.as_secs(),
    })
}

/// "3 apps on 2 hosts  ·  read every 5 s"; empty while there is no app.
pub(super) fn summary(apps: usize, hosts: usize, interval_secs: u64) -> String {
    if apps == 0 {
        return String::new();
    }
    let mut text = count(apps, "app", "apps");
    if hosts > 0 {
        text.push_str(&format!(" on {}", count(hosts, "host", "hosts")));
    }
    if interval_secs > 0 {
        text.push_str(&format!("  ·  read every {interval_secs} s"));
    }
    text
}

/// What deleting an app removes, said before it happens.
pub(super) fn delete_body(components: usize) -> String {
    let what = match components {
        0 => "the app, which has no components".to_string(),
        n => format!("the app and its {}", count(n, "component", "components")),
    };
    format!("This removes {what} from Monitoring. Nothing on any host is changed.")
}

impl App {
    /// Read the apps, their components and the hosts again, off the UI thread.
    pub(super) fn monitoring_reload(self: &Rc<Self>) {
        let request = self.mon.request.get() + 1;
        self.mon.request.set(request);
        let backend = self.backend.clone();
        self.run(async move { load(&backend) }, move |app, loaded| {
            app.monitoring_loaded(request, loaded)
        });
    }

    fn monitoring_loaded(self: &Rc<Self>, request: u64, loaded: Result<Loaded, CoreError>) {
        // A newer reload is on its way, or the section closed meanwhile.
        if request != self.mon.request.get() || !self.mon.shown.get() {
            return;
        }
        let loaded = match loaded {
            Ok(loaded) => loaded,
            Err(error) => {
                self.mon.load_failed.set(true);
                self.monitoring_set_error(&friendly(&error));
                return;
            }
        };
        if self.mon.load_failed.replace(false) {
            self.monitoring_set_error("");
        }
        let host_ids = |hosts: &[HostSummary]| -> Vec<String> {
            hosts.iter().map(|host| host.host_id.clone()).collect()
        };
        let hosts_changed = host_ids(&self.mon.hosts.borrow()) != host_ids(&loaded.hosts);
        self.mon.live.borrow_mut().keep_only(&loaded.components);
        *self.mon.apps.borrow_mut() = loaded.apps;
        *self.mon.components.borrow_mut() = loaded.components;
        *self.mon.hosts.borrow_mut() = loaded.hosts;
        self.mon.interval_secs.set(loaded.interval_secs);
        // The open app may be gone (deleted here or by another window of the data).
        let gone = match &*self.mon.page.borrow() {
            Page::App(id) => !self.mon.apps.borrow().iter().any(|app| app.app.id == *id),
            _ => false,
        };
        if gone {
            *self.mon.page.borrow_mut() = Page::AllApps;
            self.mon.cursor.set(0);
        }
        if hosts_changed {
            self.monitoring_watch_hosts();
        }
        self.monitoring_agents_ensure();
        self.monitoring_publish();
        self.monitoring_hub_facts_read(false);
        // A clicked notification waited for this read to know its app.
        self.monitoring_land(true);
    }

    pub(super) fn monitoring_set_error(&self, text: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>().set_error(text.into());
        }
    }

    /// The state of an app: the worst of its components.
    fn monitoring_status(&self, app_id: &str) -> Status {
        let live = self.mon.live.borrow();
        roll_up(
            self.mon
                .components
                .borrow()
                .iter()
                .filter(|component| component.app_id == app_id)
                .map(|component| {
                    let note = component
                        .host_id
                        .as_deref()
                        .and_then(|host| live.notes.get(host));
                    reading(component, live.latest.get(&component.id), note)
                }),
        )
    }

    /// Draw everything the section shows from what it knows now.
    pub(super) fn monitoring_publish(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let page = self.mon.page.borrow().clone();
        {
            let apps = self.mon.apps.borrow();
            let statuses: Vec<Status> = apps
                .iter()
                .map(|app| self.monitoring_status(&app.app.id))
                .collect();
            let list: Vec<MonApp> = apps
                .iter()
                .zip(&statuses)
                .map(|(app, status)| MonApp {
                    id: app.app.id.as_str().into(),
                    name: plain(&app.app.name, NAME_CAP).into(),
                    tone: status.tone().into(),
                    status: status.word().into(),
                    alerts: self.monitoring_alert_counts(&app.app.id).open as i32,
                })
                .collect();
            sync_rows(&self.mon.app_model, list);

            let (column, direction) = self.mon.sort.get();
            let mut rows: Vec<AppRow> = apps
                .iter()
                .zip(&statuses)
                .map(|(app, status)| {
                    let (uptime, errors) = self.monitoring_hub_cells(&app.app.id);
                    AppRow::of(app, *status, self.monitoring_alert_counts(&app.app.id).open)
                        .with_hub(uptime, errors)
                })
                .collect();
            sort_rows(&mut rows, column, direction);
            let rows: Vec<MonAppRow> = rows.iter().map(row_view).collect();
            sync_rows(&self.mon.row_model, rows);
            sync_rows(&self.mon.column_model, column_views((column, direction)));

            let hosts = {
                let components = self.mon.components.borrow();
                let hosts: HashSet<&str> = components
                    .iter()
                    .filter_map(|component| component.host_id.as_deref())
                    .collect();
                hosts.len()
            };
            view.set_summary(summary(apps.len(), hosts, self.mon.interval_secs.get()).into());

            if let Page::App(id) = &page {
                if let Some((app, status)) = apps
                    .iter()
                    .zip(&statuses)
                    .find(|(app, _)| app.app.id == *id)
                {
                    view.set_app_name(plain(&app.app.name, NAME_CAP).into());
                    view.set_app_tone(status.tone().into());
                    view.set_app_status(status.word().into());
                }
            }
        }
        view.set_cursor(self.mon.cursor.get());
        match &page {
            Page::AllApps => {
                view.set_current("".into());
                view.set_page("all".into());
            }
            Page::Hosts => {
                self.monitoring_publish_hosts();
                view.set_current("".into());
                view.set_page("hosts".into());
            }
            Page::Connections => {
                view.set_current("".into());
                view.set_page("connections".into());
            }
            Page::Hub => {
                self.monitoring_hub_publish();
                view.set_current("".into());
                view.set_page("hub".into());
            }
            Page::App(id) => {
                let tabs = {
                    let components = self.mon.components.borrow();
                    let own: Vec<&ComponentRecord> = components
                        .iter()
                        .filter(|component| component.app_id == *id)
                        .collect();
                    available(&own)
                };
                if !tabs.contains(&self.mon.tab.get()) {
                    self.mon.tab.set(Tab::Overview);
                }
                let strip: Vec<(SharedString, SharedString)> = tabs
                    .iter()
                    .map(|tab| (tab.id().into(), tab.label().into()))
                    .collect();
                view.set_tabs(ModelRc::new(VecModel::from(strip)));
                view.set_tab(self.mon.tab.get().id().into());
                let lines = self.monitoring_lines(id);
                self.monitoring_publish_overview(id, &lines);
                view.set_current(id.as_str().into());
                view.set_page("app".into());
            }
        }
        self.monitoring_charts_sync();
        self.monitoring_logs_sync();
        self.monitoring_access_sync();
        self.monitoring_security_sync();
        self.monitoring_deploys_sync();
        self.monitoring_alerts_sync();
        self.monitoring_uptime_sync();
        self.monitoring_errors_sync();
    }

    fn monitoring_show(self: &Rc<Self>, page: Page, cursor: i32) {
        let hosts_before = *self.mon.page.borrow() == Page::Hosts;
        if *self.mon.page.borrow() != page {
            self.mon.tab.set(Tab::Overview);
        }
        let hosts_now = page == Page::Hosts;
        *self.mon.page.borrow_mut() = page;
        self.mon.cursor.set(cursor);
        self.monitoring_set_error("");
        if hosts_before != hosts_now {
            self.monitoring_watch_hosts();
        }
        self.monitoring_publish();
        self.monitoring_hub_facts_read(false);
    }

    pub(super) fn monitoring_open_all(self: &Rc<Self>) {
        self.monitoring_show(Page::AllApps, 0);
    }

    pub(super) fn monitoring_open_hosts(self: &Rc<Self>) {
        self.monitoring_show(Page::Hosts, 1);
        self.monitoring_agents_load();
    }

    pub(super) fn monitoring_open_connections(self: &Rc<Self>) {
        self.monitoring_show(Page::Connections, 2);
        self.monitoring_connections_reload();
    }

    pub(super) fn monitoring_open_hub(self: &Rc<Self>) {
        self.monitoring_show(Page::Hub, 3);
        self.monitoring_hub_load(false);
    }

    pub(super) fn monitoring_open_app(self: &Rc<Self>, id: &str) {
        let place = self
            .mon
            .apps
            .borrow()
            .iter()
            .position(|app| app.app.id == id);
        if let Some(place) = place {
            self.monitoring_show(Page::App(id.to_string()), place as i32 + FIRST_APP_ROW);
        }
    }

    /// Up or Down in the list: move the keyboard's row, without opening it.
    pub(super) fn monitoring_list_step(&self, delta: i32) {
        let last = self.mon.apps.borrow().len() as i32 + FIRST_APP_ROW - 1;
        let cursor = (self.mon.cursor.get() + delta.signum()).clamp(0, last);
        self.mon.cursor.set(cursor);
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>().set_cursor(cursor);
        }
    }

    /// Enter in the list: open the row the keyboard is on.
    pub(super) fn monitoring_list_activate(self: &Rc<Self>) {
        match self.mon.cursor.get() {
            0 => self.monitoring_open_all(),
            1 => self.monitoring_open_hosts(),
            2 => self.monitoring_open_connections(),
            3 => self.monitoring_open_hub(),
            row => {
                let id = self
                    .mon
                    .apps
                    .borrow()
                    .get((row - FIRST_APP_ROW) as usize)
                    .map(|app| app.app.id.clone());
                if let Some(id) = id {
                    self.monitoring_open_app(&id);
                }
            }
        }
    }

    pub(super) fn monitoring_sort_by(self: &Rc<Self>, column: &str) {
        if let Some(column) = Column::from_id(column) {
            self.mon.sort.set(next_sort(self.mon.sort.get(), column));
            self.monitoring_publish();
        }
    }

    pub(super) fn monitoring_pick_tab(self: &Rc<Self>, id: &str) {
        if let Some(tab) = Tab::from_id(id) {
            self.mon.tab.set(tab);
            self.monitoring_publish();
        }
    }

    fn monitoring_name_dialog(&self, naming: Naming, title: &str, action: &str, text: &str) {
        *self.mon.naming.borrow_mut() = naming;
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_name_title(title.into());
            view.set_name_action(action.into());
            view.set_name_text(text.into());
            view.set_name_problem("".into());
            view.set_dialog("name".into());
        }
    }

    pub(super) fn monitoring_add_app(&self) {
        self.monitoring_name_dialog(Naming::Add, "Add app", "Add app", "");
    }

    pub(super) fn monitoring_rename_app(&self) {
        let Page::App(id) = self.mon.page.borrow().clone() else {
            return;
        };
        let name = self
            .mon
            .apps
            .borrow()
            .iter()
            .find(|app| app.app.id == id)
            .map(|app| app.app.name.clone());
        if let Some(name) = name {
            self.monitoring_name_dialog(Naming::Rename(id), "Rename app", "Rename", &name);
        }
    }

    /// The name dialog was applied: check the name, then add or rename.
    pub(super) fn monitoring_name_apply(self: &Rc<Self>, text: &str) {
        let naming = self.mon.naming.borrow().clone();
        let name = tidy(text);
        let others: Vec<String> = self
            .mon
            .apps
            .borrow()
            .iter()
            .filter(|app| !matches!(&naming, Naming::Rename(id) if *id == app.app.id))
            .map(|app| app.app.name.clone())
            .collect();
        let saved = match name_problem(&name, &others) {
            Some(problem) => Err(problem),
            None => match &naming {
                Naming::Add => self.backend.monitoring_add_app(name),
                Naming::Rename(id) => self.backend.monitoring_rename_app(id.clone(), name),
            }
            .map_err(|error| friendly(&error)),
        };
        match saved {
            Ok(app) => {
                self.monitoring_dialog_close();
                if naming == Naming::Add {
                    // Show the new app at once: its next step is "Add components".
                    *self.mon.page.borrow_mut() = Page::App(app.id);
                    self.mon.tab.set(Tab::Overview);
                    self.mon
                        .cursor
                        .set(self.mon.apps.borrow().len() as i32 + FIRST_APP_ROW);
                    self.monitoring_watch_hosts();
                }
                self.monitoring_set_error("");
                self.monitoring_reload();
            }
            Err(problem) => {
                if let Some(ui) = self.ui.upgrade() {
                    ui.global::<Monitoring>().set_name_problem(problem.into());
                }
            }
        }
    }

    /// Ask before the open app is deleted, saying what goes with it.
    pub(super) fn monitoring_delete_app(self: &Rc<Self>) {
        let Page::App(id) = self.mon.page.borrow().clone() else {
            return;
        };
        let Some(name) = self
            .mon
            .apps
            .borrow()
            .iter()
            .find(|app| app.app.id == id)
            .map(|app| plain(&app.app.name, NAME_CAP))
        else {
            return;
        };
        let components = self
            .mon
            .components
            .borrow()
            .iter()
            .filter(|component| component.app_id == id)
            .count();
        self.ask(
            Question {
                title: format!("Delete {name}?"),
                body: delete_body(components),
                confirm: "Delete app".to_string(),
                danger: true,
            },
            Pending::DeleteMonitoringApp(id),
        );
    }

    pub(crate) fn monitoring_delete_app_confirmed(self: &Rc<Self>, id: String) {
        match self.backend.monitoring_delete_app(id.clone()) {
            Ok(()) => {
                self.monitoring_set_error("");
                if self.monitoring_shows_app(&id) {
                    *self.mon.page.borrow_mut() = Page::AllApps;
                    self.mon.cursor.set(0);
                }
            }
            Err(error) => self.monitoring_set_error(&friendly(&error)),
        }
        self.monitoring_reload();
    }

    /// Close the dialog over the page, whichever it is.
    pub(super) fn monitoring_dialog_close(&self) {
        self.monitoring_scan_closed();
        self.monitoring_provider_closed();
        self.monitoring_conn_closed();
        self.monitoring_deploys_log_closed();
        self.monitoring_agent_dialog_closed();
        self.monitoring_hub_dialog_closed();
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>().set_dialog("".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_counts_apps_and_hosts_and_states_the_interval() {
        assert_eq!(summary(3, 2, 5), "3 apps on 2 hosts  ·  read every 5 s");
        assert_eq!(summary(1, 1, 2), "1 app on 1 host  ·  read every 2 s");
        assert_eq!(summary(2, 0, 0), "2 apps");
        assert_eq!(
            summary(0, 3, 5),
            "",
            "no app: the empty state speaks instead"
        );
    }

    #[test]
    fn deleting_an_app_says_what_is_removed_and_that_no_host_is_touched() {
        assert_eq!(
            delete_body(3),
            "This removes the app and its 3 components from Monitoring. Nothing on any host \
             is changed."
        );
        assert!(delete_body(1).contains("its 1 component from"));
        assert!(delete_body(0).contains("which has no components"));
    }
}
