//! The setup of an error project: its keys with their DSN, the snippet for an application,
//! what it stores against its quota, its source maps per release and their upload token.
//!
//! A DSN holds only the public key and is shown as text. The upload token is a secret: it is
//! shown once (`hub::secret`) and kept nowhere here.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{ProjectView, QuotaView, ReleaseMaps, SourceMapsList};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::confirm::{Pending, Question};
use crate::{App, ErrKey, ErrRelease, MonErrors};

use super::super::chart::{local_offset_ms, moment_text, OffsetFn};
use super::super::hub::{write_reason, HubAsk};
use super::super::wording::{bytes, count, plain, said, NAME_CAP};
use super::snippets::{snippet, DSN_PLACEHOLDER, FRAMEWORKS};

const NO_ADDRESS: &str =
    "The DSN is written with the hub's public address. Save the address on the Hub page.";
const TOKEN_WHAT: &str =
    "Give these to the Sentry bundler plugin of your build: the upload URL as its url and \
     the token as its authToken. It then uploads the source maps of each release to the hub.";
const TOKEN_WHAT_NO_URL: &str =
    "Set this token as the authToken of the Sentry bundler plugin of your build, and the \
     hub's public address as its url. Save the address on the Hub page first.";

#[derive(Default)]
pub(super) struct Setup {
    maps: RefCell<Option<SourceMapsList>>,
    quota: RefCell<Option<QuotaView>>,
    /// What the read of the maps and the quota said when it failed.
    problem: RefCell<String>,
    /// Bumped by every read of the setup and when the project changes.
    request: Cell<u64>,
    /// The picked framework: a place in [`FRAMEWORKS`].
    framework: Cell<usize>,
    copied: RefCell<String>,
    /// What the last change of a key or of the project said when it failed.
    pub(super) note: RefCell<String>,
}

/// What a project may store and what it holds, one sentence each. What the hub does not
/// report is said, never shown as 0.
pub(super) fn quota_lines(quota: &QuotaView) -> Vec<String> {
    vec![
        match quota.project_quota_mb {
            Some(mb) => format!(
                "This project may keep {mb} MiB of events and issues together. The oldest go first."
            ),
            None => "The quota of a project is not known here: the hub was not set up from \
                     this computer."
                .to_string(),
        },
        match quota.project_bytes {
            Some(used) => format!(
                "Its events take {}. Its issues count toward the quota too.",
                bytes(used)
            ),
            None => "How much its events take is not reported by the hub yet.".to_string(),
        },
        format!(
            "Its source maps take {}. All source maps of the hub take {} of {}.",
            bytes(quota.maps_bytes),
            bytes(quota.maps_total_bytes),
            bytes(quota.maps_cap_bytes)
        ),
    ]
}

/// The source maps of one release.
pub(super) fn release_row(index: usize, release: &ReleaseMaps, offset: OffsetFn) -> ErrRelease {
    let name = plain(&release.release, NAME_CAP);
    ErrRelease {
        index: index as i32,
        name: if name.is_empty() {
            "No release".into()
        } else {
            name.into()
        },
        detail: format!(
            "{}, {}, {}  ·  last {}",
            count(release.bundles as usize, "upload", "uploads"),
            count(release.maps as usize, "map", "maps"),
            bytes(release.bytes),
            moment_text(release.last_upload_ms, offset)
        )
        .into(),
    }
}

/// What is said under the releases.
pub(super) fn maps_note(list: &SourceMapsList) -> String {
    let token = if list.has_token {
        "This project has an upload token."
    } else {
        "This project has no upload token yet: make one to upload source maps."
    };
    if list.releases.is_empty() {
        format!("No source map is stored for this project. {token}")
    } else if list.truncated {
        format!("The hub lists only part of the releases. {token}")
    } else {
        token.to_string()
    }
}

impl App {
    /// Whether projects can be changed now.
    pub(super) fn monitoring_errors_writable(&self) -> bool {
        self.monitoring_hub_gap(true).is_none()
            && write_reason(self.monitoring_hub_status().as_ref()).is_empty()
    }

    /// Nothing of a project's setup is kept: another project is shown, or none.
    pub(super) fn monitoring_errors_setup_forget(&self) {
        let setup = &self.mon.errors.setup;
        setup.request.set(setup.request.get() + 1);
        setup.maps.borrow_mut().take();
        setup.quota.borrow_mut().take();
        setup.problem.borrow_mut().clear();
        setup.copied.borrow_mut().clear();
        setup.note.borrow_mut().clear();
    }

    /// Read the source maps and the quota of the picked project, one after the other.
    pub(super) fn monitoring_errors_setup_read(self: &Rc<Self>) {
        let errors = &self.mon.errors;
        let setup = &errors.setup;
        let Some(project_id) = errors.project.get() else {
            return;
        };
        let request = setup.request.get() + 1;
        setup.request.set(request);
        *setup.problem.borrow_mut() = "Asking the hub...".to_string();
        let backend = self.backend.clone();
        self.run(
            async move {
                let maps = backend.monitoring_hub_sourcemaps(project_id, None).await?;
                let quota = backend.monitoring_hub_quota(project_id).await?;
                Ok((maps, quota))
            },
            move |app, result: Result<(SourceMapsList, QuotaView), CoreError>| {
                let setup = &app.mon.errors.setup;
                if request != setup.request.get() {
                    return;
                }
                match result {
                    Ok((maps, quota)) => {
                        *setup.maps.borrow_mut() = Some(maps);
                        *setup.quota.borrow_mut() = Some(quota);
                        setup.problem.borrow_mut().clear();
                    }
                    Err(error) => *setup.problem.borrow_mut() = said(&error),
                }
                app.monitoring_errors_setup_publish();
            },
        );
    }

    /// Draw the setup of the picked project.
    pub(super) fn monitoring_errors_setup_publish(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonErrors>();
        let setup = &self.mon.errors.setup;
        let project = self.monitoring_errors_project();
        let keys: Vec<ErrKey> = project
            .iter()
            .flat_map(|project| {
                project
                    .public_keys
                    .iter()
                    .enumerate()
                    .map(|(index, key)| ErrKey {
                        key: plain(key, NAME_CAP).into(),
                        dsn: project
                            .dsns
                            .get(index)
                            .map(|dsn| plain(dsn, 2 * NAME_CAP))
                            .unwrap_or_default()
                            .into(),
                    })
            })
            .collect();
        let dsn = keys
            .iter()
            .map(|key| key.dsn.to_string())
            .find(|dsn| !dsn.is_empty());
        view.set_project_title(
            project
                .as_ref()
                .map(|project| plain(&project.name, NAME_CAP))
                .unwrap_or_default()
                .into(),
        );
        let mut notes = Vec::new();
        if project
            .as_ref()
            .is_some_and(|project| project.app_id.is_none())
        {
            notes.push(
                "This project belongs to no app yet: attach it to show its issues on \
                        the app's Errors tab."
                    .to_string(),
            );
        }
        if project.is_some() && dsn.is_none() {
            notes.push(NO_ADDRESS.to_string());
        }
        notes.push(setup.note.borrow().clone());
        notes.retain(|note| !note.is_empty());
        view.set_project_note(notes.join(" ").into());
        view.set_keys(ModelRc::new(VecModel::from(keys)));
        view.set_copied(setup.copied.borrow().as_str().into());
        view.set_framework(setup.framework.get() as i32);
        view.set_snippet(
            snippet(
                setup.framework.get(),
                dsn.as_deref().unwrap_or(DSN_PLACEHOLDER),
            )
            .into(),
        );
        let quota: Vec<SharedString> = setup
            .quota
            .borrow()
            .as_ref()
            .map(quota_lines)
            .unwrap_or_default()
            .into_iter()
            .map(SharedString::from)
            .collect();
        view.set_quota(ModelRc::new(VecModel::from(quota)));
        let maps = setup.maps.borrow();
        let releases: Vec<ErrRelease> = maps
            .iter()
            .flat_map(|maps| maps.releases.iter())
            .enumerate()
            .map(|(index, release)| release_row(index, release, &local_offset_ms))
            .collect();
        view.set_releases(ModelRc::new(VecModel::from(releases)));
        let problem = setup.problem.borrow();
        view.set_maps_note(
            if problem.is_empty() {
                maps.as_ref().map(maps_note).unwrap_or_default()
            } else {
                problem.clone()
            }
            .into(),
        );
    }

    /// Put `text` on the clipboard and say so (`what`: "the DSN").
    fn monitoring_errors_copy(&self, text: &str, what: &str) {
        let copied = arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(text.to_string()))
            .is_ok();
        *self.mon.errors.setup.copied.borrow_mut() = if copied {
            format!("Copied {what}.")
        } else {
            "The clipboard could not be reached. Select the text and copy it by hand.".to_string()
        };
        self.monitoring_errors_setup_publish();
    }

    /// "Copy DSN" beside a key.
    pub(super) fn monitoring_errors_dsn_copy(&self, index: i32) {
        let dsn = self.monitoring_errors_project().and_then(|project| {
            usize::try_from(index)
                .ok()
                .and_then(|index| project.dsns.get(index).cloned())
        });
        match dsn.filter(|dsn| !dsn.is_empty()) {
            Some(dsn) => self.monitoring_errors_copy(&dsn, "the DSN"),
            None => {
                *self.mon.errors.setup.copied.borrow_mut() = NO_ADDRESS.to_string();
                self.monitoring_errors_setup_publish();
            }
        }
    }

    pub(super) fn monitoring_errors_framework_picked(&self, index: i32) {
        let Some(index) = usize::try_from(index)
            .ok()
            .filter(|i| *i < FRAMEWORKS.len())
        else {
            return;
        };
        self.mon.errors.setup.framework.set(index);
        self.monitoring_errors_setup_publish();
    }

    /// "Copy snippet": the snippet as it is shown.
    pub(super) fn monitoring_errors_snippet_copy(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let text = ui.global::<MonErrors>().get_snippet();
        self.monitoring_errors_copy(&text, "the snippet");
    }

    /// The hub answered a change of a project's keys with the project as it is now.
    fn monitoring_errors_key_changed(&self, result: Result<ProjectView, CoreError>) {
        let errors = &self.mon.errors;
        match result {
            Ok(project) => {
                errors.setup.note.borrow_mut().clear();
                let mut projects = errors.projects.borrow_mut();
                if let Some(known) = projects.iter_mut().find(|known| known.id == project.id) {
                    // What the desktop knows of the project (its app) is not in this answer.
                    known.public_keys = project.public_keys;
                    known.dsns = project.dsns;
                }
            }
            Err(error) => *errors.setup.note.borrow_mut() = said(&error),
        }
        self.monitoring_errors_setup_publish();
    }

    /// "Add key": one more public key, with a DSN of its own.
    pub(super) fn monitoring_errors_key_add(self: &Rc<Self>) {
        let Some(project_id) = self.mon.errors.project.get() else {
            return;
        };
        if !self.monitoring_errors_writable() {
            return;
        }
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_hub_add_key(project_id).await },
            move |app, result| app.monitoring_errors_key_changed(result),
        );
    }

    /// "Revoke" beside a key: ask first, since applications that use it are refused.
    pub(super) fn monitoring_errors_key_revoke(&self, key: &str) {
        let Some(project) = self.monitoring_errors_project() else {
            return;
        };
        if !self.monitoring_errors_writable() || !project.public_keys.iter().any(|k| k == key) {
            return;
        }
        self.ask(
            Question {
                title: format!("Revoke a key of {}?", plain(&project.name, NAME_CAP)),
                body: "The hub refuses every application that still sends with the DSN of \
                       this key. This cannot be undone: a new key has a new DSN."
                    .to_string(),
                confirm: "Revoke key".to_string(),
                danger: true,
            },
            Pending::MonitoringHub(HubAsk::RevokeKey(project.id, key.to_string())),
        );
    }

    pub(in crate::monitoring) fn monitoring_errors_revoke_confirmed(
        self: &Rc<Self>,
        project_id: i64,
        key: String,
    ) {
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_hub_revoke_key(project_id, key).await },
            move |app, result| app.monitoring_errors_key_changed(result),
        );
    }

    /// "Delete maps" beside a release: ask first.
    pub(super) fn monitoring_errors_maps_delete(&self, index: i32) {
        let setup = &self.mon.errors.setup;
        let maps = setup.maps.borrow();
        let Some((project_id, release)) = maps.as_ref().and_then(|maps| {
            let release = maps.releases.get(usize::try_from(index).ok()?)?;
            Some((maps.project_id, release.release.clone()))
        }) else {
            return;
        };
        if !self.monitoring_errors_writable() {
            return;
        }
        let name = match plain(&release, NAME_CAP) {
            name if name.is_empty() => "uploads without a release".to_string(),
            name => format!("release {name}"),
        };
        self.ask(
            Question {
                title: format!("Delete the source maps of {name}?"),
                body: "Stack traces of this release are shown minified from then on. Upload \
                       the maps again to read them."
                    .to_string(),
                confirm: "Delete maps".to_string(),
                danger: true,
            },
            Pending::MonitoringHub(HubAsk::DeleteMaps(project_id, release)),
        );
    }

    pub(in crate::monitoring) fn monitoring_errors_maps_confirmed(
        self: &Rc<Self>,
        project_id: i64,
        release: String,
    ) {
        let setup = &self.mon.errors.setup;
        let request = setup.request.get() + 1;
        setup.request.set(request);
        let backend = self.backend.clone();
        self.run(
            async move {
                backend
                    .monitoring_hub_delete_sourcemaps(project_id, release)
                    .await
            },
            move |app, result| {
                let setup = &app.mon.errors.setup;
                if request != setup.request.get() {
                    return;
                }
                match result {
                    Ok(maps) => {
                        *setup.maps.borrow_mut() = Some(maps);
                        setup.problem.borrow_mut().clear();
                    }
                    Err(error) => *setup.problem.borrow_mut() = said(&error),
                }
                // What the maps take changed with them.
                app.monitoring_errors_setup_read();
            },
        );
    }

    /// "New upload token". A project that has one is asked first: the old one stops working.
    pub(super) fn monitoring_errors_token_new(self: &Rc<Self>) {
        let Some(project) = self.monitoring_errors_project() else {
            return;
        };
        if !self.monitoring_errors_writable() {
            return;
        }
        let has_token = self
            .mon
            .errors
            .setup
            .maps
            .borrow()
            .as_ref()
            .is_some_and(|maps| maps.has_token);
        if !has_token {
            self.monitoring_errors_token_confirmed(project.id);
            return;
        }
        self.ask(
            Question {
                title: format!(
                    "Make a new upload token for {}?",
                    plain(&project.name, NAME_CAP)
                ),
                body: "The token in use stops working at once. The new one is shown once: put \
                       it into the build that uploads the source maps."
                    .to_string(),
                confirm: "Make new token".to_string(),
                danger: true,
            },
            Pending::MonitoringHub(HubAsk::NewUploadToken(project.id)),
        );
    }

    pub(in crate::monitoring) fn monitoring_errors_token_confirmed(
        self: &Rc<Self>,
        project_id: i64,
    ) {
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_hub_upload_token(project_id).await },
            move |app, result| match result {
                Ok(token) => {
                    let mut lines = Vec::new();
                    let has_url = token.url.is_some();
                    if let Some(url) = token.url {
                        lines.push(("Upload URL", url));
                    }
                    lines.push(("Upload token", token.upload_token));
                    app.monitoring_secret_show(
                        "The upload token of the source maps",
                        if has_url {
                            TOKEN_WHAT
                        } else {
                            TOKEN_WHAT_NO_URL
                        },
                        lines,
                    );
                    // The project has a token now.
                    app.monitoring_errors_setup_read();
                }
                Err(error) => {
                    *app.mon.errors.setup.problem.borrow_mut() = said(&error);
                    app.monitoring_errors_setup_publish();
                }
            },
        );
    }
}

#[cfg(test)]
mod tests;
