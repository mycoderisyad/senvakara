//! Maintenance windows (`hub.maintenance.put` and `.get`): while one is
//! open, failed checks open no incident and count as maintenance time.

use senvakara_monitor_core::protocol::{ErrorCode, ErrorReply, MaintenanceEntry, MaintenanceList};

use super::store_failed;
use crate::hub::Hub;

/// Most windows the hub keeps.
pub(crate) const MAX_WINDOWS: usize = 200;
const MAX_LABEL: usize = 200;

fn problem(entry: &MaintenanceEntry, checks: &[String]) -> Option<String> {
    if let Some(why) = entry.window.problem() {
        return Some(why.to_owned());
    }
    if entry.label.chars().count() > MAX_LABEL || entry.label.chars().any(char::is_control) {
        return Some(format!(
            "a label is plain text of at most {MAX_LABEL} characters"
        ));
    }
    match &entry.check_id {
        Some(id) if !checks.contains(id) => Some(format!("there is no check {id:?}")),
        _ => None,
    }
}

impl Hub {
    /// Replaces every maintenance window.
    pub(crate) fn put_maintenance(
        &self,
        windows: &[MaintenanceEntry],
    ) -> Result<MaintenanceList, ErrorReply> {
        if windows.len() > MAX_WINDOWS {
            return Err(ErrorReply::new(
                ErrorCode::BadParams,
                format!("at most {MAX_WINDOWS} maintenance windows"),
            ));
        }
        let mut store = self.store.lock().unwrap();
        let checks: Vec<String> = store
            .stored_checks()
            .map_err(store_failed)?
            .into_iter()
            .map(|check| check.spec.id)
            .collect();
        if let Some(why) = windows.iter().find_map(|entry| problem(entry, &checks)) {
            return Err(ErrorReply::new(ErrorCode::BadParams, why));
        }
        store.put_maintenance(windows).map_err(store_failed)?;
        Ok(MaintenanceList {
            windows: windows.to_vec(),
        })
    }

    pub(crate) fn maintenance_list(&self) -> Result<MaintenanceList, ErrorReply> {
        let windows = self
            .store
            .lock()
            .unwrap()
            .maintenance()
            .map_err(store_failed)?;
        Ok(MaintenanceList { windows })
    }
}
