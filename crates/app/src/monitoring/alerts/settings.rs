//! The alert settings (schema v14 `monitor_settings`, decided here: the
//! service crate has no settings store, so a one-row table beside the
//! rules keeps them with the database the user backs up): keep in tray,
//! generic notification text, the background interval, and the
//! background switch of each app.

use senvakara_storage::{AlertSettingsRow, MIN_BACKGROUND_SECS};
use serde::{Deserialize, Serialize};

use crate::state::{db_err, CmdResult};
use crate::App;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertSettings {
    /// Closing the window keeps the app running in the tray.
    pub keep_in_tray: bool,
    /// Notifications say only "1 alert in Shop".
    pub generic_text: bool,
    /// Seconds between background polls; at least 30, 60 by default.
    pub background_secs: u32,
    /// Apps watched in the background (read only by
    /// [`App::monitoring_alert_settings`]; set each with
    /// [`App::monitoring_set_app_background`]).
    pub background_apps: Vec<String>,
}

impl App {
    pub fn monitoring_alert_settings(&self) -> CmdResult<AlertSettings> {
        let db = self.state.db.lock().unwrap();
        let row = db.alert_settings().map_err(|e| db_err("monitoring", e))?;
        Ok(AlertSettings {
            keep_in_tray: row.keep_in_tray,
            generic_text: row.generic_text,
            background_secs: row.background_secs,
            background_apps: db.background_apps().map_err(|e| db_err("monitoring", e))?,
        })
    }

    /// Stores the settings (the interval raised to 30 s) and returns them
    /// as kept; `background_apps` is ignored here.
    pub fn monitoring_set_alert_settings(
        &self,
        settings: AlertSettings,
    ) -> CmdResult<AlertSettings> {
        {
            let db = self.state.db.lock().unwrap();
            db.set_alert_settings(&AlertSettingsRow {
                keep_in_tray: settings.keep_in_tray,
                generic_text: settings.generic_text,
                background_secs: settings.background_secs.max(MIN_BACKGROUND_SECS),
            })
            .map_err(|e| db_err("monitoring", e))?;
        }
        crate::monitoring::background::reload(self);
        self.monitoring_alert_settings()
    }

    /// Turns the background watch of one app on or off.
    pub fn monitoring_set_app_background(&self, app_id: String, on: bool) -> CmdResult<()> {
        self.state
            .db
            .lock()
            .unwrap()
            .set_app_background(&app_id, on)
            .map_err(|e| db_err("monitoring", e))?;
        crate::monitoring::background::reload(self);
        Ok(())
    }
}
