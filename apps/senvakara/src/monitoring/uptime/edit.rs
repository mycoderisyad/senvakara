//! Changing what the hub watches: the dialog that adds or edits a check, the dialog that adds
//! a web endpoint to an app, the heartbeat's token shown once, and the maintenance windows.
//!
//! A save is one backend call; an answer to a dialog that was closed meanwhile is dropped,
//! and what a save changed is read again from the hub.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{CheckSaved, HeartbeatToken, MaintenanceEntry};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::inventory::friendly;
use crate::{App, MonHub, Monitoring};

use super::super::chart::local_offset_ms;
use super::super::hub::Scope;
use super::super::wording::{plain, said, NAME_CAP};
use super::form::{draft_of, fields_of, window_of, Fields, WindowFields};

/// What the check dialog is for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Form {
    Add,
    /// Edit the check with this id.
    Edit(String),
}

#[derive(Default)]
pub(super) struct Forms {
    form: RefCell<Option<Form>>,
    /// Bumped by every save and close of a dialog: an older answer is dropped.
    request: Cell<u64>,
    /// The component ids behind the dialog's "Stands for", after "No endpoint".
    endpoints: RefCell<Vec<String>>,
    /// The app ids behind the endpoint dialog's choice.
    apps: RefCell<Vec<String>>,
}

/// What the heartbeat dialog says under its title.
fn heartbeat_what(has_url: bool) -> &'static str {
    if has_url {
        "Let the job call the ping URL after each run, for example with curl. The token is \
         the last part of the URL."
    } else {
        "The hub has no public address yet, so there is no URL to show. Save the address on \
         the Hub page, then call <address>/hb/<token> after each run."
    }
}

impl App {
    /// "Add check": open the dialog with the hub's defaults. On an app's tab the new check
    /// stands for the app's first endpoint and starts with its address.
    pub(super) fn monitoring_uptime_add(&self) {
        if !self.monitoring_uptime_writable() {
            return;
        }
        let on_app = matches!(&*self.mon.uptime.scope.borrow(), Some(Scope::App(_)));
        let first = self
            .monitoring_uptime_endpoints()
            .first()
            .map(|(id, _)| id.clone())
            .filter(|_| on_app);
        let mut fields = Fields::default();
        if let Some(id) = &first {
            let components = self.mon.components.borrow();
            if let Some(component) = components.iter().find(|component| component.id == *id) {
                fields.name = plain(&component.name, NAME_CAP);
                fields.url = component.locator.clone();
            }
        }
        self.monitoring_check_dialog(Form::Add, "Add a check", &fields, first.as_deref());
    }

    /// "Edit" on a check.
    pub(super) fn monitoring_uptime_edit(&self, id: &str) {
        let Some(check) = self.monitoring_uptime_check(id) else {
            return;
        };
        if !self.monitoring_uptime_writable() {
            return;
        }
        let title = format!("Edit the check {}", plain(&check.spec.name, NAME_CAP));
        self.monitoring_check_dialog(
            Form::Edit(check.spec.id.clone()),
            &title,
            &fields_of(&check),
            check.component_id.as_deref(),
        );
    }

    fn monitoring_check_dialog(
        &self,
        form: Form,
        title: &str,
        fields: &Fields,
        linked: Option<&str>,
    ) {
        let forms = &self.mon.uptime.forms;
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonHub>();
        // An edited check may stand for an endpoint of another app than the tab's.
        let mut endpoints = self.monitoring_uptime_endpoints();
        if let Some(linked) = linked.filter(|id| !endpoints.iter().any(|(e, _)| e == id)) {
            endpoints.push((linked.to_string(), "an endpoint of another app".to_string()));
        }
        let labels: Vec<SharedString> = std::iter::once("No endpoint".into())
            .chain(endpoints.iter().map(|(_, label)| label.into()))
            .collect();
        let picked = linked
            .and_then(|linked| endpoints.iter().position(|(id, _)| id == linked))
            .map_or(0, |index| index as i32 + 1);
        *forms.endpoints.borrow_mut() = endpoints.into_iter().map(|(id, _)| id).collect();
        *forms.form.borrow_mut() = Some(form);
        forms.request.set(forms.request.get() + 1);
        view.set_chk_title(title.into());
        view.set_chk_kind(fields.kind);
        view.set_chk_name(fields.name.as_str().into());
        view.set_chk_interval(fields.interval.as_str().into());
        view.set_chk_timeout(fields.timeout.as_str().into());
        view.set_chk_failures(fields.failures.as_str().into());
        view.set_chk_window(fields.window.as_str().into());
        view.set_chk_private(fields.private);
        view.set_chk_url(fields.url.as_str().into());
        view.set_chk_method(fields.method);
        view.set_chk_accepted(fields.accepted.as_str().into());
        view.set_chk_body_kind(fields.body_kind);
        view.set_chk_body(fields.body.as_str().into());
        view.set_chk_equals(fields.equals.as_str().into());
        view.set_chk_follow(fields.follow);
        view.set_chk_host(fields.host.as_str().into());
        view.set_chk_port(fields.port.as_str().into());
        view.set_chk_expect(fields.expect.as_str().into());
        view.set_chk_warn_days(fields.warn_days.as_str().into());
        view.set_chk_period(fields.period.as_str().into());
        view.set_chk_grace(fields.grace.as_str().into());
        view.set_chk_endpoints(ModelRc::new(VecModel::from(labels)));
        view.set_chk_endpoint(picked);
        view.set_chk_problem("".into());
        view.set_chk_saving(false);
        ui.global::<Monitoring>().set_dialog("hub-check".into());
    }

    /// The dialog's button: read the fields and save the check on the hub.
    pub(super) fn monitoring_check_save(self: &Rc<Self>) {
        let forms = &self.mon.uptime.forms;
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonHub>();
        let Some(form) = forms.form.borrow().clone() else {
            return;
        };
        if view.get_chk_saving() {
            return;
        }
        let fields = Fields {
            kind: view.get_chk_kind(),
            name: view.get_chk_name().into(),
            interval: view.get_chk_interval().into(),
            timeout: view.get_chk_timeout().into(),
            failures: view.get_chk_failures().into(),
            window: view.get_chk_window().into(),
            private: view.get_chk_private(),
            url: view.get_chk_url().into(),
            method: view.get_chk_method(),
            accepted: view.get_chk_accepted().into(),
            body_kind: view.get_chk_body_kind(),
            body: view.get_chk_body().into(),
            equals: view.get_chk_equals().into(),
            follow: view.get_chk_follow(),
            host: view.get_chk_host().into(),
            port: view.get_chk_port().into(),
            expect: view.get_chk_expect().into(),
            warn_days: view.get_chk_warn_days().into(),
            period: view.get_chk_period().into(),
            grace: view.get_chk_grace().into(),
        };
        let component = usize::try_from(view.get_chk_endpoint() - 1)
            .ok()
            .and_then(|index| forms.endpoints.borrow().get(index).cloned());
        let draft = match draft_of(&fields, component) {
            Ok(draft) => draft,
            Err(problem) => {
                view.set_chk_problem(problem.into());
                return;
            }
        };
        let request = forms.request.get() + 1;
        forms.request.set(request);
        view.set_chk_problem("".into());
        view.set_chk_saving(true);
        let backend = self.backend.clone();
        self.run(
            async move {
                match form {
                    Form::Add => backend.monitoring_hub_add_check(draft).await,
                    Form::Edit(id) => backend.monitoring_hub_edit_check(id, draft).await,
                }
            },
            move |app, result| app.monitoring_check_saved(request, result),
        );
    }

    fn monitoring_check_saved(
        self: &Rc<Self>,
        request: u64,
        result: Result<CheckSaved, CoreError>,
    ) {
        // Whatever the dialog does now, the checks may have changed.
        self.monitoring_uptime_read();
        if request != self.mon.uptime.forms.request.get() {
            return;
        }
        match result {
            Ok(saved) => {
                self.monitoring_dialog_close();
                // The read above is on its way; the token's dialog names the check now.
                let mut checks = self.mon.uptime.checks.borrow_mut();
                checks.retain(|check| check.spec.id != saved.check.spec.id);
                checks.push(saved.check);
                drop(checks);
                if let Some(token) = saved.heartbeat {
                    self.monitoring_heartbeat_show(token);
                }
            }
            Err(error) => {
                if let Some(ui) = self.ui.upgrade() {
                    let view = ui.global::<MonHub>();
                    view.set_chk_saving(false);
                    view.set_chk_problem(friendly(&error).into());
                }
            }
        }
    }

    /// Show a heartbeat's token and ping URL once. Nothing of it is kept after the dialog.
    pub(super) fn monitoring_heartbeat_show(&self, token: HeartbeatToken) {
        let name = self
            .monitoring_uptime_check(&token.check_id)
            .map(|check| plain(&check.spec.name, NAME_CAP))
            .unwrap_or_else(|| "the heartbeat check".to_string());
        let mut lines = Vec::new();
        let has_url = token.ping_url.is_some();
        if let Some(url) = token.ping_url {
            lines.push(("Ping URL", url));
        }
        lines.push(("Token", token.token));
        self.monitoring_secret_show(
            &format!("The heartbeat of {name}"),
            heartbeat_what(has_url),
            lines,
        );
    }

    /// "Add endpoint": open the dialog that adds a web endpoint to an app.
    pub(super) fn monitoring_endpoint_add(&self) {
        let forms = &self.mon.uptime.forms;
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonHub>();
        let scope = self.mon.uptime.scope.borrow().clone();
        let apps = self.mon.apps.borrow();
        let names: Vec<SharedString> = apps
            .iter()
            .map(|app| plain(&app.app.name, NAME_CAP).into())
            .collect();
        let picked = match &scope {
            Some(Scope::App(id)) => apps.iter().position(|app| app.app.id == *id),
            _ => None,
        };
        *forms.apps.borrow_mut() = apps.iter().map(|app| app.app.id.clone()).collect();
        forms.request.set(forms.request.get() + 1);
        view.set_end_apps(ModelRc::new(VecModel::from(names)));
        view.set_end_app(picked.map_or(0, |index| index as i32));
        view.set_end_name("".into());
        view.set_end_url("".into());
        view.set_end_problem(
            if apps.is_empty() {
                "There is no app yet. Add an app first, then give it an endpoint."
            } else {
                ""
            }
            .into(),
        );
        ui.global::<Monitoring>().set_dialog("hub-endpoint".into());
    }

    /// The endpoint dialog's button. The endpoint is a component of the app; nothing is sent
    /// to the hub until a check stands for it.
    pub(super) fn monitoring_endpoint_save(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonHub>();
        let app_id = usize::try_from(view.get_end_app())
            .ok()
            .and_then(|index| self.mon.uptime.forms.apps.borrow().get(index).cloned());
        let Some(app_id) = app_id else {
            view.set_end_problem("Pick the app the endpoint belongs to.".into());
            return;
        };
        let (name, url) = (view.get_end_name(), view.get_end_url());
        if name.trim().is_empty() || url.trim().is_empty() {
            view.set_end_problem("Enter a name and the address of the endpoint.".into());
            return;
        }
        match self.backend.monitoring_hub_add_endpoint(
            app_id,
            name.trim().to_string(),
            url.trim().to_string(),
        ) {
            Ok(_) => {
                self.monitoring_dialog_close();
                // The new component is part of its app from the next read on.
                self.monitoring_reload();
            }
            Err(error) => view.set_end_problem(friendly(&error).into()),
        }
    }

    /// "Add window": one more maintenance window of the hub. `scope` is 0 for every check,
    /// else the place of a check in the list.
    pub(super) fn monitoring_window_add(self: &Rc<Self>, scope: i32, fields: WindowFields) {
        let uptime = &self.mon.uptime;
        if !self.monitoring_uptime_writable() {
            return;
        }
        let check_id = usize::try_from(scope - 1)
            .ok()
            .and_then(|index| uptime.checks.borrow().get(index).map(|c| c.spec.id.clone()));
        if scope > 0 && check_id.is_none() {
            self.monitoring_window_problem("Pick the check the window applies to.");
            return;
        }
        match window_of(&fields, check_id, &local_offset_ms) {
            Ok(entry) => {
                let mut windows = uptime.windows.borrow().clone();
                windows.push(entry);
                self.monitoring_windows_put(windows);
            }
            Err(problem) => self.monitoring_window_problem(&problem),
        }
    }

    /// "Remove" beside a maintenance window.
    pub(super) fn monitoring_window_remove(self: &Rc<Self>, index: i32) {
        let uptime = &self.mon.uptime;
        if !self.monitoring_uptime_writable() {
            return;
        }
        let mut windows = uptime.windows.borrow().clone();
        let Some(index) = usize::try_from(index).ok().filter(|i| *i < windows.len()) else {
            return;
        };
        windows.remove(index);
        self.monitoring_windows_put(windows);
    }

    fn monitoring_window_problem(&self, text: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<MonHub>().set_window_problem(text.into());
        }
    }

    /// Replace the hub's maintenance windows; the hub's answer is the list from then on.
    fn monitoring_windows_put(self: &Rc<Self>, windows: Vec<MaintenanceEntry>) {
        let uptime = &self.mon.uptime;
        let request = uptime.request.get();
        self.monitoring_window_problem("");
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_hub_set_maintenance(windows).await },
            move |app, result| {
                let uptime = &app.mon.uptime;
                // The panel left or was read again meanwhile: that read has the windows.
                if request != uptime.request.get() {
                    return;
                }
                match result {
                    Ok(windows) => {
                        *uptime.windows.borrow_mut() = windows;
                        app.monitoring_uptime_publish();
                    }
                    Err(error) => app.monitoring_window_problem(&said(&error)),
                }
            },
        );
    }

    /// A dialog closed: a save still on its way no longer answers to it.
    pub(in crate::monitoring) fn monitoring_uptime_dialog_closed(&self) {
        let forms = &self.mon.uptime.forms;
        forms.request.set(forms.request.get() + 1);
        forms.form.borrow_mut().take();
        forms.endpoints.borrow_mut().clear();
        forms.apps.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heartbeat_without_a_public_address_says_how_to_build_its_url() {
        assert!(heartbeat_what(true).contains("ping URL"));
        assert!(heartbeat_what(false).contains("/hb/<token>"));
    }
}
