//! Log and access-log files the user named for a component, kept in the
//! database (MON-IMPL-40, schema v16). The log sources, search, tail and
//! the access view read them with the files a call passes, which still
//! work as before.

use senvakara_core::{CoreError, ErrorCode};
use senvakara_storage::NamedFileRecord;

use super::sources::check_path;
use super::views::NamedFile;
use crate::state::{db_err, CmdResult};
use crate::App;

/// Kind of a file read as a log.
pub(crate) const LOG: &str = "log";
/// Kind of a file read as an access log (and as a log).
pub(crate) const ACCESS: &str = "access";

/// `passed` with the stored files of `kinds` after it, each (component,
/// path) once. A store that cannot be read adds nothing.
pub(crate) fn with_stored(app: &App, kinds: &[&str], passed: &[NamedFile]) -> Vec<NamedFile> {
    let stored = app
        .state
        .db
        .lock()
        .unwrap()
        .list_named_files(None)
        .unwrap_or_default();
    let mut out: Vec<NamedFile> = passed.to_vec();
    for record in stored {
        if !kinds.contains(&record.kind.as_str()) {
            continue;
        }
        let file = NamedFile {
            component_id: record.component_id,
            path: record.path,
        };
        if !out.contains(&file) {
            out.push(file);
        }
    }
    out
}

impl App {
    /// The files named for `component_id`, or for every component.
    pub fn monitoring_named_files(
        &self,
        component_id: Option<String>,
    ) -> CmdResult<Vec<NamedFileRecord>> {
        let db = self.state.db.lock().unwrap();
        db.list_named_files(component_id.as_deref())
            .map_err(|e| db_err("monitoring", e))
    }

    /// Names a file of `component_id` to read as `kind` (`log` or
    /// `access`), after the same checks the readers make. Naming it again
    /// changes nothing.
    pub fn monitoring_add_named_file(
        &self,
        component_id: String,
        kind: String,
        path: String,
    ) -> CmdResult<NamedFileRecord> {
        check_path(&path).map_err(|message| CoreError::new(ErrorCode::InvalidInput, message))?;
        let db = self.state.db.lock().unwrap();
        let component = db
            .get_component(&component_id)
            .map_err(|e| db_err("monitoring", e))?;
        if component.host_id.is_none() {
            return Err(CoreError::new(
                ErrorCode::InvalidInput,
                "only a component on a host has log files",
            ));
        }
        db.add_named_file(&component_id, &kind, &path)
            .map_err(|e| db_err("monitoring", e))
    }

    /// Forgets a named file.
    pub fn monitoring_remove_named_file(
        &self,
        component_id: String,
        kind: String,
        path: String,
    ) -> CmdResult<()> {
        let db = self.state.db.lock().unwrap();
        db.remove_named_file(&component_id, &kind, &path)
            .map_err(|e| db_err("monitoring", e))
    }
}

#[cfg(test)]
mod tests {
    use senvakara_core::ErrorCode;
    use senvakara_storage::SshAuth;

    use super::super::sources::{wanted, Want};
    use super::super::tests::{add_component, add_host, temp_dir};
    use super::*;
    use crate::monitoring::LogScope;
    use crate::wfrun::tests::app_in;

    #[tokio::test]
    async fn stored_files_are_read_with_the_passed_ones_each_once() {
        let app = app_in(&temp_dir());
        let host = add_host(&app, SshAuth::Agent);
        let (_, component) = add_component(&app, &host, "service.systemd", "nginx.service");
        let add = |kind: &str, path: &str| {
            app.monitoring_add_named_file(component.clone(), kind.into(), path.into())
        };
        add(LOG, "/srv/shop/app.log").unwrap();
        add(ACCESS, "/srv/shop/access.log").unwrap();
        // The readers' own checks come first.
        let relative = add(LOG, "logs/app.log").unwrap_err();
        assert_eq!(relative.code, ErrorCode::InvalidInput);
        assert!(add(LOG, "/var/log/a\nb").is_err());
        assert_eq!(app.monitoring_named_files(None).unwrap().len(), 2);

        let passed = [NamedFile {
            component_id: component.clone(),
            path: "/srv/shop/app.log".into(),
        }];
        let scope = LogScope::Component {
            component_id: component.clone(),
        };
        let items = wanted(&app, &scope, &passed).unwrap();
        let files: Vec<String> = items[&host]
            .iter()
            .filter_map(|item| match &item.want {
                Want::File(path) => Some(path.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(files, ["/srv/shop/app.log", "/srv/shop/access.log"]);
        let access = with_stored(&app, &[ACCESS], &[]);
        assert_eq!(access.len(), 1);
        assert_eq!(access[0].path, "/srv/shop/access.log");

        app.monitoring_remove_named_file(component.clone(), LOG.into(), "/srv/shop/app.log".into())
            .unwrap();
        assert_eq!(
            app.monitoring_named_files(Some(component)).unwrap().len(),
            1
        );
    }
}
