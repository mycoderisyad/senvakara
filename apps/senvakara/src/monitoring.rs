//! The Monitoring section (plan phase 13, `docs/MONITORING.md` section 3): every app with its
//! state, the All apps table, the hosts they run on, the provider connections, and one app
//! with its tabs from Overview to Alerts (MON-IMPL-15 to MON-IMPL-30), and the hub with its
//! uptime checks and error projects (MON-IMPL-45, MON-IMPL-49, MON-IMPL-50).
//!
//! Values are read only while the section is on screen: entering it tells the backend's
//! scheduler so and starts a watch, leaving it (another section, a session tab in front, the
//! app quitting) stops both, so no exec stays running on a host. The scheduler is the only
//! timer that reads hosts; the section's own timer only moves the charts with the clock. What
//! the watch delivers is kept in memory for the last 60 minutes (`ring`) and dropped when the
//! section closes; nothing is written to disk.
//!
//! Threads: a watch's sink runs on a backend thread and only queues the event; the UI thread
//! drains the queue. Every backend call that can wait runs through `App::run`.

// The section draws time-series charts and stats; the state bar, two units and a few helpers
// of `chart` wait for the tabs that use them (Alerts, Requests) and are used by its tests.
// Remove the allows when the last of those tabs lands.
#[allow(dead_code, unused_imports)]
pub(crate) mod chart;

mod access;
mod agent;
mod alerts;
mod apps;
mod connections;
mod deploys;
mod errors;
mod history;
mod hosts;
mod hub;
mod live;
mod logs;
mod metrics;
mod names;
mod overview;
mod provider_add;
mod ring;
mod scan;
mod security;
mod sort;
mod status;
mod table;
mod tabs;
mod uptime;
mod wiring;
mod wording;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use senvakara_app::monitoring::{AppSummary, ComponentRecord, HostSummary, WatchId};
use slint::{Model, VecModel};

use crate::{MonApp, MonAppRow, MonColumn, MonComponent, MonHost, StatView};

pub(crate) use self::hub::HubAsk;
use self::live::{Inbox, Live};
use self::sort::Direction;
use self::table::Column;
use self::tabs::Tab;

/// What the page beside the app list shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    AllApps,
    Hosts,
    /// The provider connections.
    Connections,
    /// The hub: its setup, every uptime check and every error project.
    Hub,
    /// The app with this id.
    App(String),
}

/// What the name dialog is for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Naming {
    #[default]
    Add,
    /// Rename the app with this id.
    Rename(String),
}

/// Now, in Unix milliseconds.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}

/// Replace a model's rows, keeping the row instances when their number is unchanged: a row
/// under the pointer or with the focus is then not built anew by every read.
fn sync_rows<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    if model.row_count() != rows.len() {
        model.set_vec(rows);
        return;
    }
    for (index, row) in rows.into_iter().enumerate() {
        if model.row_data(index).as_ref() != Some(&row) {
            model.set_row_data(index, row);
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    /// The section is the page in front (also while the window is minimised).
    shown: Cell<bool>,
    /// What the backend's scheduler was last told: shown and not minimised.
    visible: Cell<bool>,
    page: RefCell<Page>,
    tab: Cell<Tab>,
    /// The row of the app list the keyboard is on: 0 All apps, 1 Hosts, 2 Connections, 3 Hub,
    /// then the apps.
    cursor: Cell<i32>,
    sort: Cell<(Column, Direction)>,
    /// Every app with its sums, as the backend last gave them.
    apps: RefCell<Vec<AppSummary>>,
    /// The components of every app.
    components: RefCell<Vec<ComponentRecord>>,
    hosts: RefCell<Vec<HostSummary>>,
    /// Seconds between two reads of a host, from the scheduler's budget; 0 until known.
    interval_secs: Cell<u64>,
    /// Bumped by every reload: an answer to an older one is dropped.
    request: Cell<u64>,
    /// The last reload failed and its sentence is the error on screen.
    load_failed: Cell<bool>,
    /// What the watches delivered while the section was open.
    live: RefCell<Live>,
    inbox: Arc<Inbox>,
    /// The watch of every app's components, while the section is shown.
    watch: Cell<Option<WatchId>>,
    /// One watch per SSH host, while the Hosts page is shown.
    host_watches: RefCell<Vec<WatchId>>,
    naming: RefCell<Naming>,
    scan: scan::Flow,
    charts: metrics::Charts,
    logs: logs::Logs,
    access: access::Access,
    security: security::Security,
    connections: connections::Connections,
    provider: provider_add::Flow,
    deploys: deploys::Deploys,
    alerts: alerts::Alerts,
    agents: agent::Agents,
    hub: hub::Hub,
    uptime: uptime::Uptime,
    errors: errors::Errors,
    /// Moves the charts with the clock; runs only while the Metrics tab is on screen.
    clock: slint::Timer,
    app_model: Rc<VecModel<MonApp>>,
    column_model: Rc<VecModel<MonColumn>>,
    row_model: Rc<VecModel<MonAppRow>>,
    host_model: Rc<VecModel<MonHost>>,
    component_model: Rc<VecModel<MonComponent>>,
    total_model: Rc<VecModel<StatView>>,
}
