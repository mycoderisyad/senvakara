//! The alert settings (schema v14): one row for the tray, the wording of
//! notifications and the background interval, and the background switch
//! of each app.

use crate::{Db, Result, StorageError};
use rusqlite::params;

/// The shortest background interval, in seconds.
pub const MIN_BACKGROUND_SECS: u32 = 30;
/// The background interval until the user picks one, in seconds.
pub const DEFAULT_BACKGROUND_SECS: u32 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlertSettingsRow {
    /// Closing the window keeps the app in the tray.
    pub keep_in_tray: bool,
    /// Notifications name only the app and a count.
    pub generic_text: bool,
    pub background_secs: u32,
}

impl Db {
    pub fn alert_settings(&self) -> Result<AlertSettingsRow> {
        Ok(self.conn.query_row(
            "SELECT keep_in_tray, generic_text, background_secs FROM monitor_settings WHERE id=1",
            [],
            |r| {
                Ok(AlertSettingsRow {
                    keep_in_tray: r.get::<_, i64>(0)? != 0,
                    generic_text: r.get::<_, i64>(1)? != 0,
                    background_secs: r.get(2)?,
                })
            },
        )?)
    }

    /// Stores the settings; the interval is raised to its floor.
    pub fn set_alert_settings(&self, settings: &AlertSettingsRow) -> Result<AlertSettingsRow> {
        self.conn.execute(
            "UPDATE monitor_settings SET keep_in_tray=?1, generic_text=?2, background_secs=?3 \
             WHERE id=1",
            params![
                settings.keep_in_tray,
                settings.generic_text,
                settings.background_secs.max(MIN_BACKGROUND_SECS)
            ],
        )?;
        self.alert_settings()
    }

    /// The apps whose background switch is on.
    pub fn background_apps(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id FROM monitor_app_settings WHERE background=1 ORDER BY app_id",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn set_app_background(&self, app_id: &str, on: bool) -> Result<()> {
        let known: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM monitor_apps WHERE id=?1",
            [app_id],
            |r| r.get(0),
        )?;
        if known == 0 {
            return Err(StorageError::NotFound(format!("app {app_id}")));
        }
        self.conn.execute(
            "INSERT INTO monitor_app_settings(app_id, background) VALUES(?1, ?2) \
             ON CONFLICT(app_id) DO UPDATE SET background=excluded.background",
            params![app_id, on],
        )?;
        Ok(())
    }
}
