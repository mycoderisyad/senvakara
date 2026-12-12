//! The log files the user names for a component of the app (MON-IMPL-17, MON-IMPL-40): a bare
//! process, or a service that also writes a file. They are stored in the database through the
//! backend, so they are still named after a restart; nothing here keeps a copy. The Access tab
//! reads the same list for the app's sites.

use std::rc::Rc;

use senvakara_app::monitoring::NamedFile;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::inventory::friendly;
use crate::{App, MonLogFile, Monitoring};

use super::super::wording::{plain, NAME_CAP};

/// The kind a file named on the Logs tab is stored as.
const LOG_KIND: &str = "log";

/// The longest path of a named log file.
const PATH_CAP: usize = 1_024;

/// What the list of named files says about how long they last.
pub(super) const FILES_NOTE: &str = "Named files are saved and stay until you remove them.";

/// What is wrong with a path typed for a component, as a sentence; `None` when it can be
/// added. The backend checks the path again before any read.
fn path_problem(path: &str, component_id: &str, existing: &[NamedFile]) -> Option<String> {
    let path = path.trim();
    if path.is_empty() {
        return Some("Type the path of a log file on the host.".into());
    }
    if !path.starts_with('/') {
        return Some("Give the whole path from the root, such as /var/log/app/app.log.".into());
    }
    if path.chars().any(char::is_control) {
        return Some("The path has a character that cannot be typed. Type it again.".into());
    }
    if path.chars().count() > PATH_CAP {
        return Some(format!("A path has at most {PATH_CAP} characters."));
    }
    if existing
        .iter()
        .any(|file| file.component_id == component_id && file.path == path)
    {
        return Some("This file is already named for the component.".into());
    }
    None
}

impl App {
    /// Every named file the database holds, for a read that takes them along. A store that
    /// cannot be read names none; the backend reads its own copy with each call anyway.
    pub(in crate::monitoring) fn monitoring_named_files(&self) -> Vec<NamedFile> {
        self.backend
            .monitoring_named_files(None)
            .unwrap_or_default()
            .into_iter()
            .map(|record| NamedFile {
                component_id: record.component_id,
                path: record.path,
            })
            .fold(Vec::new(), |mut files, file| {
                // A file stored as a log and as an access log is one row of the list.
                if !files.contains(&file) {
                    files.push(file);
                }
                files
            })
    }

    /// The named files of this app's components, in the order they were named.
    fn monitoring_logs_files(&self) -> Vec<(NamedFile, String)> {
        let scopes = self.mon.logs.scopes.borrow();
        self.monitoring_named_files()
            .into_iter()
            .filter_map(|file| {
                scopes
                    .iter()
                    .find(|(id, _)| *id == file.component_id)
                    .map(|(_, name)| (file.clone(), name.clone()))
            })
            .collect()
    }

    pub(super) fn monitoring_logs_publish_files(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let rows: Vec<MonLogFile> = self
            .monitoring_logs_files()
            .into_iter()
            .map(|(file, component)| MonLogFile {
                component: component.into(),
                path: plain(&file.path, NAME_CAP).into(),
            })
            .collect();
        ui.global::<Monitoring>()
            .set_log_files(ModelRc::new(VecModel::from(rows)));
    }

    /// "Add file": name a log file for the component at `index` of the list (0 is the first
    /// component). It is stored, and read by the next search or tail.
    pub(in crate::monitoring) fn monitoring_logs_file_add(self: &Rc<Self>, index: i32, path: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let component = usize::try_from(index).ok().and_then(|index| {
            let scopes = self.mon.logs.scopes.borrow();
            scopes.get(index).map(|(id, _)| id.clone())
        });
        let Some(component_id) = component else {
            view.set_log_file_problem(
                "This app has no component on a host to name a file for.".into(),
            );
            return;
        };
        if let Some(problem) = path_problem(path, &component_id, &self.monitoring_named_files()) {
            view.set_log_file_problem(problem.into());
            return;
        }
        let stored = self.backend.monitoring_add_named_file(
            component_id,
            LOG_KIND.to_string(),
            path.trim().to_string(),
        );
        if let Err(error) = stored {
            view.set_log_file_problem(friendly(&error).into());
            return;
        }
        view.set_log_file_problem("".into());
        view.set_log_file_path("".into());
        self.monitoring_logs_publish_files();
        self.monitoring_logs_probe();
    }

    /// "Remove" on the named file at `index` of the list: it is forgotten under every kind it
    /// was stored as.
    pub(in crate::monitoring) fn monitoring_logs_file_remove(self: &Rc<Self>, index: i32) {
        let files = self.monitoring_logs_files();
        let Some((gone, _)) = usize::try_from(index)
            .ok()
            .and_then(|index| files.get(index))
        else {
            return;
        };
        let records = self
            .backend
            .monitoring_named_files(Some(gone.component_id.clone()))
            .unwrap_or_default();
        let mut problem = String::new();
        for record in records
            .into_iter()
            .filter(|record| record.path == gone.path)
        {
            let removed = self.backend.monitoring_remove_named_file(
                record.component_id,
                record.kind,
                record.path,
            );
            if let Err(error) = removed {
                problem = friendly(&error);
            }
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>()
                .set_log_file_problem(problem.into());
        }
        self.monitoring_logs_publish_files();
        self.monitoring_logs_probe();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_path_is_whole_typed_once_and_of_a_sane_length() {
        let existing = [NamedFile {
            component_id: "c1".into(),
            path: "/var/log/app.log".into(),
        }];
        assert!(path_problem("", "c1", &existing).is_some());
        assert!(path_problem("logs/app.log", "c1", &existing).is_some());
        assert!(path_problem("/var/log/a\u{7}.log", "c1", &existing).is_some());
        assert!(path_problem(&format!("/{}", "x".repeat(2_000)), "c1", &existing).is_some());
        assert!(path_problem(" /var/log/app.log ", "c1", &existing).is_some());
        assert_eq!(path_problem("/var/log/app.log", "c2", &existing), None);
        assert_eq!(path_problem("/var/log/other.log", "c1", &existing), None);
    }
}
