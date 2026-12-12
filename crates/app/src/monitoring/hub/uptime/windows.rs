//! Maintenance windows and pauses. A pause is the hub's flag on the check;
//! on a hub older than the flag it is a maintenance window of the check's
//! own, labelled [`PAUSE_LABEL`], which is also read as a pause.
//!
//! [`PAUSE_LABEL`]: crate::monitoring::hub::checks::PAUSE_LABEL

use std::sync::Arc;

use senvakara_monitor_core::protocol::{
    HubRequest, MaintenanceEntry, MaintenanceList, MaintenancePut,
};

use super::{edit_checks, maintenance};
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
    /// Pauses or resumes check `check_id` with the hub's flag: a paused
    /// check does not run, is not judged and gives no signal. A hub older
    /// than the flag sends the set back without it; there the pause is the
    /// old maintenance window, under which the check still runs but opens
    /// no incident. An old pause window of the check goes either way.
    pub async fn monitoring_hub_pause_check(
        self: &Arc<Self>,
        check_id: String,
        pause: bool,
    ) -> CmdResult<()> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Uptime).await?;
            let (stored, ()) = edit_checks(&app, &hub, |checks| {
                let spec = checks
                    .iter_mut()
                    .find(|c| c.id == check_id)
                    .ok_or_else(|| invalid("The hub has no such check"))?;
                spec.paused = pause;
                Ok(())
            })
            .await?;
            let flag_kept = stored
                .checks
                .iter()
                .any(|c| c.id == check_id && c.paused == pause);
            let window = pause && !flag_kept;
            let own =
                |w: &MaintenanceEntry| is_pause(w) && w.check_id.as_deref() == Some(&check_id);
            if !window && !maintenance(&hub).await?.iter().any(own) {
                return Ok(());
            }
            let now = now_ms();
            edit_windows(&app, &hub, |windows| {
                windows.retain(|w| !own(w));
                if window {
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
