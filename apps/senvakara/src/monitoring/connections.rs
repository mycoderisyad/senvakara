//! The Connections page (MON-IMPL-23, MONITORING.md section 9): the tokens pasted for Vercel,
//! Cloudflare and Supabase, how their last check went, and the dialog that adds a connection
//! or replaces its token.
//!
//! A token is typed into a masked field. "Check token" takes it out of the view model and
//! holds it here until it is saved or the dialog closes; it is then overwritten. It is never
//! shown again, never logged and never part of a sentence. Only a token the provider accepted
//! can be saved, with the scope it was checked for. GitHub has no connection: repositories use
//! the signed-in GitHub account.
//!
//! Every provider call runs through `App::run`; an answer to a dialog that was closed or to
//! an older read is dropped.

mod words;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{CheckOutcome, ConnectionView, ProviderKind};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::confirm::{Pending, Question};
use crate::inventory::friendly;
use crate::{App, MonConnection, Monitoring};

use super::sync_rows;
use super::wording::{plain, NAME_CAP};

use self::words::{
    check_view, name_problem, remove_body, row, scope_of, scope_problem, token_problem,
};

/// A pasted token between its check and the save. It has no `Debug`, and its bytes are
/// overwritten when it is dropped (best effort: the copy the text field made is Slint's).
struct Held(Vec<u8>);

impl Held {
    fn new(token: &str) -> Held {
        Held(token.trim().as_bytes().to_vec())
    }

    /// The token for one backend call, which wipes its own copy.
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fill(0);
    }
}

/// What the dialog is for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Form {
    #[default]
    Add,
    /// Replace the token of the connection with this id.
    Reconnect(String),
}

#[derive(Default)]
pub(super) struct Connections {
    /// The connections as the backend last listed them.
    list: RefCell<Vec<ConnectionView>>,
    /// Bumped by every read of the list: an answer to an older one is dropped.
    request: Cell<u64>,
    /// The connection whose stored token is being checked again.
    checking: RefCell<Option<String>>,
    form: RefCell<Form>,
    /// The provider picked in the dialog: a place in [`ProviderKind::ALL`].
    provider: Cell<usize>,
    /// Bumped by every check, save and close of the dialog.
    form_request: Cell<u64>,
    /// The token the provider accepted, and the scope it was checked for.
    held: RefCell<Option<(Held, Option<String>)>>,
    row_model: Rc<VecModel<MonConnection>>,
}

impl App {
    pub(super) fn monitoring_connections_models(&self, view: &Monitoring) {
        view.set_connections(ModelRc::from(self.mon.connections.row_model.clone()));
        let providers: Vec<SharedString> = ProviderKind::ALL
            .iter()
            .map(|kind| kind.label().into())
            .collect();
        view.set_conn_providers(ModelRc::new(VecModel::from(providers)));
    }

    /// Read the connections again, off the UI thread.
    pub(super) fn monitoring_connections_reload(self: &Rc<Self>) {
        let connections = &self.mon.connections;
        let request = connections.request.get() + 1;
        connections.request.set(request);
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_connections() },
            move |app, result| {
                if request != app.mon.connections.request.get() {
                    return;
                }
                match result {
                    Ok(list) => {
                        *app.mon.connections.list.borrow_mut() = list;
                        app.monitoring_connections_status("");
                    }
                    Err(error) => app.monitoring_connections_status(&friendly(&error)),
                }
                app.monitoring_connections_publish();
            },
        );
    }

    fn monitoring_connections_status(&self, text: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>().set_conn_status(text.into());
        }
    }

    fn monitoring_connections_publish(&self) {
        let connections = &self.mon.connections;
        let checking = connections.checking.borrow();
        let rows: Vec<MonConnection> = connections
            .list
            .borrow()
            .iter()
            .map(|connection| row(connection, checking.as_deref() == Some(&connection.id)))
            .collect();
        sync_rows(&connections.row_model, rows);
    }

    /// The connections as they were last read, for the provider path of "Add components".
    pub(super) fn monitoring_connections_known(&self) -> Vec<ConnectionView> {
        self.mon.connections.list.borrow().clone()
    }

    fn monitoring_connection(&self, id: &str) -> Option<ConnectionView> {
        self.mon
            .connections
            .list
            .borrow()
            .iter()
            .find(|connection| connection.id == id)
            .cloned()
    }

    /// Check the stored token of a connection again; one check at a time.
    pub(super) fn monitoring_conn_recheck(self: &Rc<Self>, id: &str) {
        let connections = &self.mon.connections;
        if connections.checking.borrow().is_some() || self.monitoring_connection(id).is_none() {
            return;
        }
        *connections.checking.borrow_mut() = Some(id.to_string());
        self.monitoring_connections_publish();
        let backend = self.backend.clone();
        let id = id.to_string();
        self.run(
            async move { backend.monitoring_connection_recheck(id).await },
            move |app, result| {
                app.mon.connections.checking.borrow_mut().take();
                match result {
                    Ok(_) => app.monitoring_connections_status(""),
                    Err(error) => app.monitoring_connections_status(&friendly(&error)),
                }
                app.monitoring_connections_publish();
                app.monitoring_connections_reload();
            },
        );
    }

    /// Ask before a connection and its token are removed.
    pub(super) fn monitoring_conn_remove(self: &Rc<Self>, id: &str) {
        let Some(connection) = self.monitoring_connection(id) else {
            return;
        };
        self.ask(
            Question {
                title: format!(
                    "Remove the connection {}?",
                    plain(&connection.name, NAME_CAP)
                ),
                body: remove_body(connection.provider.label()),
                confirm: "Remove connection".to_string(),
                danger: true,
            },
            Pending::RemoveMonitoringConnection(connection.id),
        );
    }

    pub(crate) fn monitoring_conn_remove_confirmed(self: &Rc<Self>, id: String) {
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_connection_remove(id).await },
            move |app, result| {
                match result {
                    Ok(()) => app.monitoring_connections_status(""),
                    Err(error) => app.monitoring_connections_status(&friendly(&error)),
                }
                app.monitoring_connections_reload();
            },
        );
    }

    /// Open the dialog for a new connection.
    pub(super) fn monitoring_conn_add(&self) {
        self.monitoring_conn_dialog(Form::Add, 0, "Add connection", "", "");
    }

    /// Open the dialog that replaces the token of a connection.
    pub(super) fn monitoring_conn_reconnect(&self, id: &str) {
        let Some(connection) = self.monitoring_connection(id) else {
            return;
        };
        let provider = ProviderKind::ALL
            .iter()
            .position(|kind| *kind == connection.provider)
            .unwrap_or(0);
        let name = plain(&connection.name, NAME_CAP);
        self.monitoring_conn_dialog(
            Form::Reconnect(connection.id),
            provider,
            &format!("Connect {name} again"),
            &name,
            connection.scope.as_deref().unwrap_or(""),
        );
    }

    fn monitoring_conn_dialog(
        &self,
        form: Form,
        provider: usize,
        title: &str,
        name: &str,
        scope: &str,
    ) {
        let connections = &self.mon.connections;
        let reconnecting = form != Form::Add;
        *connections.form.borrow_mut() = form;
        connections.provider.set(provider);
        self.monitoring_conn_forget();
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        view.set_conn_title(title.into());
        view.set_conn_reconnecting(reconnecting);
        view.set_conn_name(name.into());
        view.set_conn_scope(scope.into());
        view.set_conn_problem("".into());
        self.monitoring_conn_permissions(&view);
        view.set_dialog("connection".into());
    }

    /// What to tick for the picked provider, as the backend lists it.
    fn monitoring_conn_permissions(&self, view: &Monitoring) {
        let kind = ProviderKind::ALL[self.mon.connections.provider.get()];
        let permissions = self.backend.monitoring_connection_permissions(kind);
        let ticks: Vec<SharedString> = permissions.tick.iter().map(|line| (*line).into()).collect();
        view.set_conn_provider(self.mon.connections.provider.get() as i32);
        view.set_conn_where(permissions.where_to_create.into());
        view.set_conn_ticks(ModelRc::new(VecModel::from(ticks)));
        view.set_conn_scope_label(permissions.scope_label.into());
        view.set_conn_scope_hint(permissions.scope_hint.into());
        view.set_conn_note(permissions.note.into());
    }

    /// Drop the held token and what the check said; an answer still on its way is dropped.
    fn monitoring_conn_forget(&self) {
        let connections = &self.mon.connections;
        connections
            .form_request
            .set(connections.form_request.get() + 1);
        connections.held.borrow_mut().take();
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_conn_token("".into());
            view.set_conn_check("".into());
            view.set_conn_check_tone("".into());
            view.set_conn_phase("edit".into());
        }
    }

    pub(super) fn monitoring_conn_provider_picked(&self, index: i32) {
        let Some(index) = usize::try_from(index)
            .ok()
            .filter(|index| *index < ProviderKind::ALL.len())
        else {
            return;
        };
        if *self.mon.connections.form.borrow() != Form::Add
            || index == self.mon.connections.provider.replace(index)
        {
            return;
        }
        // A token checked with one provider says nothing about another.
        self.monitoring_conn_forget();
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_conn_problem("".into());
            self.monitoring_conn_permissions(&view);
        }
    }

    /// The scope or the token field changed: an earlier check no longer counts. The field
    /// keeps what was typed.
    pub(super) fn monitoring_conn_edited(&self) {
        let connections = &self.mon.connections;
        if connections.held.borrow_mut().take().is_none() {
            return;
        }
        connections
            .form_request
            .set(connections.form_request.get() + 1);
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_conn_check("".into());
            view.set_conn_check_tone("".into());
            view.set_conn_phase("edit".into());
        }
    }

    /// Ask the provider about the pasted token. The token leaves the view model here.
    pub(super) fn monitoring_conn_check(self: &Rc<Self>, scope: &str, token: &str) {
        let connections = &self.mon.connections;
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        if matches!(view.get_conn_phase().as_str(), "checking" | "saving") {
            return;
        }
        if let Some(problem) = token_problem(token).or_else(|| scope_problem(scope)) {
            view.set_conn_problem(problem.into());
            return;
        }
        let held = Held::new(token);
        let scope = scope_of(scope);
        self.monitoring_conn_forget();
        let request = connections.form_request.get();
        view.set_conn_problem("".into());
        view.set_conn_phase("checking".into());
        let kind = ProviderKind::ALL[connections.provider.get()];
        let backend = self.backend.clone();
        let (text, asked) = (held.text(), scope.clone());
        self.run(
            async move { backend.monitoring_connection_check(kind, asked, text).await },
            move |app, result| app.monitoring_conn_checked(request, held, scope, result),
        );
    }

    fn monitoring_conn_checked(
        &self,
        request: u64,
        held: Held,
        scope: Option<String>,
        result: Result<CheckOutcome, CoreError>,
    ) {
        let connections = &self.mon.connections;
        // The dialog was closed or the form changed meanwhile: the token is dropped here.
        if request != connections.form_request.get() {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let (accepted, tone, text) = match &result {
            Ok(outcome) => check_view(outcome),
            Err(error) => (false, "refused", friendly(error)),
        };
        view.set_conn_check(text.into());
        view.set_conn_check_tone(tone.into());
        if accepted {
            *connections.held.borrow_mut() = Some((held, scope));
            view.set_conn_phase("checked".into());
        } else {
            view.set_conn_phase("edit".into());
        }
    }

    /// Save the token the provider accepted: a new connection, or the new token of one.
    pub(super) fn monitoring_conn_save(self: &Rc<Self>, name: &str) {
        let connections = &self.mon.connections;
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let form = connections.form.borrow().clone();
        if form == Form::Add {
            let others: Vec<String> = connections
                .list
                .borrow()
                .iter()
                .map(|connection| connection.name.clone())
                .collect();
            if let Some(problem) = name_problem(name, &others) {
                view.set_conn_problem(problem.into());
                return;
            }
        }
        // The token moves into the call: a failed save asks for a new check.
        let Some((held, scope)) = connections.held.borrow_mut().take() else {
            return;
        };
        let request = connections.form_request.get() + 1;
        connections.form_request.set(request);
        view.set_conn_problem("".into());
        view.set_conn_phase("saving".into());
        let kind = ProviderKind::ALL[connections.provider.get()];
        let name = name.trim().to_string();
        let backend = self.backend.clone();
        let token = held.text();
        drop(held);
        self.run(
            async move {
                match form {
                    Form::Add => {
                        backend
                            .monitoring_connection_add(kind, name, scope, token)
                            .await
                    }
                    Form::Reconnect(id) => backend.monitoring_connection_reconnect(id, token).await,
                }
            },
            move |app, result| app.monitoring_conn_saved(request, result),
        );
    }

    fn monitoring_conn_saved(
        self: &Rc<Self>,
        request: u64,
        result: Result<ConnectionView, CoreError>,
    ) {
        // Whatever the dialog does now, the list may have changed.
        self.monitoring_connections_reload();
        if request != self.mon.connections.form_request.get() {
            return;
        }
        match result {
            Ok(_) => self.monitoring_dialog_close(),
            Err(error) => {
                self.monitoring_conn_forget();
                if let Some(ui) = self.ui.upgrade() {
                    ui.global::<Monitoring>()
                        .set_conn_problem(friendly(&error).into());
                }
            }
        }
    }

    /// The dialog closed: the held token is dropped and the field emptied.
    pub(super) fn monitoring_conn_closed(&self) {
        self.monitoring_conn_forget();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_token_is_trimmed_and_handed_out_whole() {
        let held = Held::new("  tok_abc123\n");
        assert_eq!(held.text(), "tok_abc123");
    }

    #[test]
    fn the_dialog_starts_as_a_new_connection() {
        assert_eq!(Form::default(), Form::Add);
        let connections = Connections::default();
        assert!(connections.held.borrow().is_none());
        assert_eq!(connections.provider.get(), 0);
    }
}
