//! Maintenance windows and pauses. The hub has no pause: a paused check
//! is a maintenance window of its own, labelled [`PAUSE_LABEL`].
//!
//! [`PAUSE_LABEL`]: crate::monitoring::hub::checks::PAUSE_LABEL

use std::sync::Arc;

use senvakara_monitor_core::protocol::{
    ChecksList, HubRequest, MaintenanceEntry, MaintenanceList, MaintenancePut,
};

use super::maintenance;
use crate::monitoring::connections::now_ms;
use crate::monitoring::hub::checks::{self, is_pause, window_problem};
use crate::monitoring::hub::text::{tidy, SHORT};
use crate::monitoring::hub::{auth, call, invalid, open, Hub, Need};
use crate::state::CmdResult;
use crate::App;

/// Most maintenance windows the hub keeps.
const MAX_WINDOWS: usize = 200;

/// Puts the hub's maintenance list after `edit` changed it.
pub(super) async fn edit_windows(
    app: &App,
    hub: &Hub,
    edit: impl FnOnce(&mut Vec<MaintenanceEntry>),
) -> CmdResult<Vec<MaintenanceEntry>> {
    let mut windows = maintenance(hub).await?;
    edit(&mut windows);
    if windows.len() > MAX_WINDOWS {
        return Err(invalid(format!(
            "A hub keeps at most {MAX_WINDOWS} maintenance windows"
        )));
    }
    let put = MaintenancePut {
        auth: auth(app, hub)?,
        windows,
    };
    let list: MaintenanceList = call(hub, HubRequest::MaintenancePut(put), Need::Uptime).await?;
    Ok(list.windows)
}

impl App {
    /// Pauses or resumes check `check_id`. The hub has no pause: a paused
    /// check still runs, but opens no incident, its time counts as
    /// maintenance and its alerts are not observed.
    pub async fn monitoring_hub_pause_check(
        self: &Arc<Self>,
        check_id: String,
        pause: bool,
    ) -> CmdResult<()> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Uptime).await?;
            let list: ChecksList = call(&hub, HubRequest::ChecksGet, Need::Uptime).await?;
            if !list.checks.iter().any(|c| c.id == check_id) {
                return Err(invalid("The hub has no such check"));
            }
            let now = now_ms();
            edit_windows(&app, &hub, |windows| {
                windows.retain(|w| !(is_pause(w) && w.check_id.as_deref() == Some(&check_id)));
                if pause {
                    windows.push(checks::pause(&check_id, now));
                }
            })
            .await?;
            Ok(())
        })
        .await
    }

    /// The maintenance windows the user wrote (pauses are not among them).
    pub async fn monitoring_hub_maintenance(self: &Arc<Self>) -> CmdResult<Vec<MaintenanceEntry>> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Uptime).await?;
            let mut windows = maintenance(&hub).await?;
            windows.retain(|w| !is_pause(w));
            for window in &mut windows {
                tidy(&mut window.label, SHORT);
            }
            Ok(windows)
        })
        .await
    }

    /// Replaces the user's maintenance windows with `windows`; pauses stay.
    pub async fn monitoring_hub_set_maintenance(
        self: &Arc<Self>,
        windows: Vec<MaintenanceEntry>,
    ) -> CmdResult<Vec<MaintenanceEntry>> {
        if let Some(problem) = windows.iter().find_map(window_problem) {
            return Err(invalid(problem));
        }
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Uptime).await?;
            let mut kept = edit_windows(&app, &hub, |all| {
                all.retain(is_pause);
                all.extend(windows);
            })
            .await?;
            kept.retain(|w| !is_pause(w));
            Ok(kept)
        })
        .await
    }
}
