//! Creating an error project, attaching one to an app, and deleting one.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::confirm::{Pending, Question};
use crate::inventory::friendly;
use crate::{App, MonErrors, Monitoring};

use super::super::hub::{HubAsk, Scope};
use super::super::wording::{plain, said, NAME_CAP};

/// What the project dialog is for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Form {
    Create,
    /// Attach the project with this id to an app.
    Attach(i64),
}

/// What the open project dialog works on.
#[derive(Default)]
pub(super) struct ProjectForm {
    kind: RefCell<Option<Form>>,
    /// Bumped by every save and when the dialog opens or closes.
    request: Cell<u64>,
    /// The app ids behind the dialog's choice; `None` is "No app".
    apps: RefCell<Vec<Option<String>>>,
}

impl App {
    /// "Create project" or "Attach to an app": open the dialog.
    pub(super) fn monitoring_errors_project_dialog(&self, attach: bool) {
        let errors = &self.mon.errors;
        let state = &errors.form;
        if !self.monitoring_errors_writable() {
            return;
        }
        let project = self.monitoring_errors_project();
        let form = match (attach, &project) {
            (true, Some(project)) => Form::Attach(project.id),
            (true, None) => return,
            (false, _) => Form::Create,
        };
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonErrors>();
        let apps = self.mon.apps.borrow();
        let mut ids: Vec<Option<String>> = Vec::new();
        let mut names: Vec<SharedString> = Vec::new();
        if !attach {
            ids.push(None);
            names.push("No app".into());
        }
        for app in apps.iter() {
            ids.push(Some(app.app.id.clone()));
            names.push(plain(&app.app.name, NAME_CAP).into());
        }
        // On an app's tab a new project belongs to that app unless the user says otherwise.
        let own = match &*errors.scope.borrow() {
            Some(Scope::App(id)) => ids.iter().position(|app| app.as_deref() == Some(id)),
            _ => None,
        };
        let title = match &project {
            Some(project) if attach => {
                format!("Attach {} to an app", plain(&project.name, NAME_CAP))
            }
            _ => "Create an error project".to_string(),
        };
        *state.apps.borrow_mut() = ids;
        *state.kind.borrow_mut() = Some(form);
        state.request.set(state.request.get() + 1);
        view.set_proj_title(title.into());
        view.set_proj_attach(attach);
        view.set_proj_name("".into());
        view.set_proj_apps(ModelRc::new(VecModel::from(names)));
        view.set_proj_app(own.map_or(0, |index| index as i32));
        view.set_proj_problem(
            if attach && apps.is_empty() {
                "There is no app yet. Add an app first."
            } else {
                ""
            }
            .into(),
        );
        view.set_proj_saving(false);
        ui.global::<Monitoring>().set_dialog("hub-project".into());
    }

    /// The project dialog's button.
    pub(super) fn monitoring_errors_project_save(self: &Rc<Self>) {
        let state = &self.mon.errors.form;
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonErrors>();
        let Some(form) = state.kind.borrow().clone() else {
            return;
        };
        if view.get_proj_saving() {
            return;
        }
        let app_id = usize::try_from(view.get_proj_app())
            .ok()
            .and_then(|index| state.apps.borrow().get(index).cloned())
            .flatten();
        let name = view.get_proj_name().trim().to_string();
        match (&form, &app_id) {
            (Form::Create, _) if name.is_empty() => {
                view.set_proj_problem("Enter a name for the project.".into());
                return;
            }
            (Form::Attach(_), None) => {
                view.set_proj_problem("Pick the app the project belongs to.".into());
                return;
            }
            _ => {}
        }
        let request = state.request.get() + 1;
        state.request.set(request);
        view.set_proj_problem("".into());
        view.set_proj_saving(true);
        let backend = self.backend.clone();
        self.run(
            async move {
                match form {
                    Form::Create => backend
                        .monitoring_hub_create_project(name, app_id)
                        .await
                        .map(|created| created.project.id),
                    Form::Attach(project_id) => backend
                        .monitoring_hub_attach_project(project_id, app_id.unwrap_or_default())
                        .await
                        .map(|_| project_id),
                }
            },
            move |app, result| app.monitoring_errors_project_saved(request, result),
        );
    }

    fn monitoring_errors_project_saved(
        self: &Rc<Self>,
        request: u64,
        result: Result<i64, CoreError>,
    ) {
        let errors = &self.mon.errors;
        if result.is_ok() {
            // The app has a component more, and the hub a project more or one with an app.
            self.monitoring_reload();
        }
        if request != errors.form.request.get() {
            self.monitoring_errors_read();
            return;
        }
        match result {
            Ok(project_id) => {
                self.monitoring_dialog_close();
                if matches!(&*errors.scope.borrow(), Some(Scope::Hub)) {
                    *errors.wanted.borrow_mut() = Some((project_id, None));
                }
                self.monitoring_errors_read();
            }
            Err(error) => {
                if let Some(ui) = self.ui.upgrade() {
                    let view = ui.global::<MonErrors>();
                    view.set_proj_saving(false);
                    view.set_proj_problem(friendly(&error).into());
                }
            }
        }
    }

    pub(super) fn monitoring_errors_project_closed(&self) {
        let state = &self.mon.errors.form;
        state.request.set(state.request.get() + 1);
        state.kind.borrow_mut().take();
        state.apps.borrow_mut().clear();
    }

    /// "Delete project": ask first, and say what goes with it.
    pub(super) fn monitoring_errors_delete(&self) {
        let Some(project) = self.monitoring_errors_project() else {
            return;
        };
        if !self.monitoring_errors_writable() {
            return;
        }
        self.ask(
            Question {
                title: format!("Delete the project {}?", plain(&project.name, NAME_CAP)),
                body: "The hub deletes the project with its keys, issues, events and source \
                       maps, and refuses applications that still send to its DSN. Its \
                       component leaves its app. This cannot be undone."
                    .to_string(),
                confirm: "Delete project".to_string(),
                danger: true,
            },
            Pending::MonitoringHub(HubAsk::DeleteProject(project.id)),
        );
    }

    pub(in crate::monitoring) fn monitoring_errors_delete_confirmed(
        self: &Rc<Self>,
        project_id: i64,
    ) {
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_hub_delete_project(project_id).await },
            move |app, result| {
                let errors = &app.mon.errors;
                match result {
                    Ok(()) => app.monitoring_reload(),
                    Err(error) => *errors.setup.note.borrow_mut() = said(&error),
                }
                app.monitoring_errors_read();
            },
        );
    }
}
