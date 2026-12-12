//! The Hub page (MON-IMPL-45, MON-IMPL-49, MON-IMPL-50; `docs/MONITORING.md` sections 5.2 and
//! 7): which host is the hub, the state of its roles, "Set up the hub" with its options, the
//! public address, remove and forget. Under the hub's card the page shows every uptime check
//! (`uptime`) and every error project (`errors`).
//!
//! The hub's state is asked when the page or a tab that needs the hub opens, on "Check again"
//! and after a run; never on a timer. Setting the hub up and removing its roles are workflow
//! runs on its host: they use the run, the sudo prompt and the progress of the host agent
//! (`agent::setup`), kept under the hub's own key. A question that needs a confirmation goes
//! through `confirm` as a [`HubAsk`].
//!
//! A heartbeat token and an upload token are shown once (`secret`): the dialog's lines are
//! emptied and the copies held here are overwritten when it closes.

mod facts;
mod secret;
mod words;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{AgentState, AgentStatus, HubOptions, HubState, HubStatus};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::confirm::{Pending, Question};
use crate::inventory::friendly;
use crate::{App, MainWindow, MonHub, Monitoring};

use super::wording::{plain, sentence, NAME_CAP};

use self::words::{
    facts, fields_of, options_of, setup_label, setup_reason, state_word, Fields, CHOOSE_BODY,
    FORGET_BODY, PUBLISHES, REMOVE_KEEPS_DATA,
};

pub(in crate::monitoring) use self::facts::project_of;
pub(in crate::monitoring) use self::words::{write_reason, NO_HUB};

/// A question of the hub that waits for its confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HubAsk {
    /// Make the host with this id the hub while another one is.
    Choose(String),
    Forget,
    /// Turn the hub roles off on the host with this id.
    RemoveRoles(String),
    /// Remove the uptime check with this id.
    RemoveCheck(String),
    /// Make a new token for the heartbeat check with this id.
    RenewHeartbeat(String),
    DeleteProject(i64),
    /// Revoke this public key of the project.
    RevokeKey(i64, String),
    /// Delete the source maps of this release of the project.
    DeleteMaps(i64, String),
    /// Replace the upload token of the project.
    NewUploadToken(i64),
}

/// Which checks or projects a panel shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::monitoring) enum Scope {
    /// Everything the hub has, on the Hub page.
    Hub,
    /// What belongs to the app with this id, on its tab.
    App(String),
}

#[derive(Default)]
pub(super) struct Hub {
    /// The hub as the backend last described it.
    status: RefCell<Option<HubStatus>>,
    /// Bumped by every read of the state: an answer to an older one is dropped.
    request: Cell<u64>,
    checking: Cell<bool>,
    /// What the last read of the state said when it failed; empty otherwise.
    problem: RefCell<String>,
    /// The hosts that have an agent, by id and name: the ones that can be the hub.
    hosts: RefCell<Vec<(String, String)>>,
    /// What saving the public address said, and whether it failed.
    url_note: RefCell<(String, bool)>,
    secret: secret::Shown,
    pub(super) facts: facts::Facts,
}

/// What one read of the hub brings.
type Loaded = (HubStatus, Vec<AgentStatus>);

impl App {
    /// Connect the Hub page, the Uptime tab and the Errors tab to their handlers.
    pub(super) fn monitoring_hub_init(self: &Rc<Self>, ui: &MainWindow) {
        let view = ui.global::<MonHub>();
        let publishes: Vec<SharedString> =
            PUBLISHES.iter().map(|(_, label)| (*label).into()).collect();
        view.set_publishes(ModelRc::new(VecModel::from(publishes)));
        self.monitoring_secret_models(&view);
        macro_rules! wire {
            ($on:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = self.clone();
                view.$on(move |$($arg),*| $body);
            }};
        }
        wire!(on_check, |app| app.monitoring_hub_load(true));
        wire!(on_choose, |app, index| app.monitoring_hub_choose(index));
        wire!(on_setup, |app| app.monitoring_hub_setup());
        wire!(on_apply, |app| app.monitoring_hub_apply());
        wire!(on_remove, |app| app.monitoring_hub_remove());
        wire!(on_forget, |app| app.monitoring_hub_forget());
        wire!(on_cancel, |app| app.monitoring_hub_cancel());
        wire!(on_url_save, |app, text| app.monitoring_hub_url_save(&text));
        wire!(on_secret_copy, |app, index| app
            .monitoring_secret_copy(index));
        self.monitoring_uptime_init(ui);
        self.monitoring_errors_init(ui);
    }

    /// The hub as it was last described, when a host is chosen for it.
    pub(in crate::monitoring) fn monitoring_hub_status(&self) -> Option<HubStatus> {
        self.mon.hub.status.borrow().clone()
    }

    /// Why the hub cannot answer for uptime (`errors` false) or errors now; `None` when it
    /// can. While the state is not known yet the sentence is empty.
    pub(in crate::monitoring) fn monitoring_hub_gap(&self, errors: bool) -> Option<String> {
        let status = self.mon.hub.status.borrow();
        let Some(status) = status.as_ref() else {
            // Empty while the state was never read; the failure of the read after that.
            return Some(self.mon.hub.problem.borrow().clone());
        };
        if status.host_id.is_none() {
            return Some(NO_HUB.to_string());
        }
        let role = if errors { status.errors } else { status.uptime };
        match status.state {
            HubState::Ready | HubState::Outdated if role => None,
            HubState::Ready | HubState::Outdated => Some(
                if errors {
                    "Error intake is off on the hub. Turn it on in the hub's settings on the \
                     Hub page."
                } else {
                    "Uptime checks are off on the hub. Turn them on in the hub's settings on \
                     the Hub page."
                }
                .to_string(),
            ),
            _ => Some(sentence(&status.sentence)),
        }
    }

    /// Ask for the hub's state when it was never asked: a tab that needs the hub opened.
    pub(in crate::monitoring) fn monitoring_hub_ensure(self: &Rc<Self>) {
        let hub = &self.mon.hub;
        // A read that failed is asked again by "Check again" or "Read again", not by a redraw.
        if hub.status.borrow().is_none() && hub.problem.borrow().is_empty() {
            self.monitoring_hub_load(false);
        }
    }

    /// Read the hub's state and which hosts have an agent, off the UI thread. `force` dials
    /// the hub's agent now; without it the backend answers from what it knows.
    pub(super) fn monitoring_hub_load(self: &Rc<Self>, force: bool) {
        let hub = &self.mon.hub;
        if !force && hub.checking.get() {
            return;
        }
        let request = hub.request.get() + 1;
        hub.request.set(request);
        hub.checking.set(true);
        hub.problem.borrow_mut().clear();
        self.monitoring_hub_publish();
        let host_ids: Vec<String> = self
            .mon
            .hosts
            .borrow()
            .iter()
            .map(|host| host.host_id.clone())
            .collect();
        let backend = self.backend.clone();
        self.run(
            async move {
                let status = backend.monitoring_hub_status(force).await?;
                // A host that cannot be asked is only left out of the choice.
                let agents = if host_ids.is_empty() {
                    Vec::new()
                } else {
                    backend
                        .monitoring_agent_status(host_ids)
                        .await
                        .unwrap_or_default()
                };
                Ok((status, agents))
            },
            move |app, result| app.monitoring_hub_loaded(request, result),
        );
    }

    fn monitoring_hub_loaded(self: &Rc<Self>, request: u64, result: Result<Loaded, CoreError>) {
        let hub = &self.mon.hub;
        if request != hub.request.get() {
            return;
        }
        hub.checking.set(false);
        match result {
            Ok((status, agents)) => {
                let hosts = agents
                    .iter()
                    .filter(|agent| agent.state != AgentState::NotInstalled)
                    .map(|agent| {
                        (
                            agent.host_id.clone(),
                            self.monitoring_hub_host(&agent.host_id),
                        )
                    })
                    .collect();
                *hub.hosts.borrow_mut() = hosts;
                if let Some(ui) = self.ui.upgrade() {
                    let url = status.public_url.as_deref().unwrap_or("");
                    ui.global::<MonHub>()
                        .set_public_url(plain(url, super::wording::SENTENCE_CAP).into());
                }
                *hub.status.borrow_mut() = Some(status);
            }
            Err(error) => {
                *hub.problem.borrow_mut() = friendly(&error);
                self.monitoring_set_error(&friendly(&error));
            }
        }
        self.monitoring_hub_publish();
        // What the panels and the table show depends on the hub.
        self.monitoring_uptime_sync();
        self.monitoring_errors_sync();
        self.monitoring_hub_facts_read(true);
    }

    fn monitoring_hub_host(&self, host_id: &str) -> String {
        self.mon
            .hosts
            .borrow()
            .iter()
            .find(|host| host.host_id == host_id)
            .map(|host| plain(&host.name, NAME_CAP))
            .unwrap_or_else(|| "a host that was removed".to_string())
    }

    /// The hosts the choice offers: the ones with an agent, and the hub's own.
    fn monitoring_hub_choices(&self) -> Vec<(String, String)> {
        let hub = &self.mon.hub;
        let mut hosts = hub.hosts.borrow().clone();
        if let Some(status) = hub.status.borrow().as_ref() {
            if let Some(host_id) = &status.host_id {
                if !hosts.iter().any(|(id, _)| id == host_id) {
                    hosts.push((host_id.clone(), self.monitoring_hub_host(host_id)));
                }
            }
        }
        hosts
    }

    /// Draw the hub's card from what is known now.
    pub(super) fn monitoring_hub_publish(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonHub>();
        let hub = &self.mon.hub;
        let status = hub.status.borrow();
        let host_id = status.as_ref().and_then(|status| status.host_id.clone());
        let state = status
            .as_ref()
            .map_or(HubState::NotSetUp, |status| status.state);
        let (tone, word) = state_word(state, hub.checking.get() && status.is_none());
        view.set_tone(tone.into());
        view.set_state(word.into());
        view.set_sentence(
            status
                .as_ref()
                .map(|status| sentence(&status.sentence))
                .unwrap_or_default()
                .into(),
        );
        view.set_facts(status.as_ref().map(facts).unwrap_or_default().into());
        let choices = self.monitoring_hub_choices();
        let names: Vec<SharedString> = choices.iter().map(|(_, name)| name.into()).collect();
        let index = host_id
            .as_ref()
            .and_then(|host_id| choices.iter().position(|(id, _)| id == host_id));
        view.set_hosts_note(
            if choices.is_empty() && status.is_some() {
                "No host has an agent yet. Set up monitoring on a host on the Hosts page first."
            } else {
                ""
            }
            .into(),
        );
        view.set_hosts(ModelRc::new(VecModel::from(names)));
        view.set_host(index.map_or(-1, |index| index as i32));
        view.set_chosen(host_id.is_some());
        view.set_checking(hub.checking.get());
        let run = host_id
            .as_deref()
            .map(|host_id| self.monitoring_hub_run_view(host_id))
            .unwrap_or_default();
        let busy = host_id
            .as_deref()
            .is_some_and(|host_id| self.monitoring_agent_busy(host_id));
        view.set_running(run.running);
        view.set_run_tone(run.tone.into());
        view.set_run_title(run.title.into());
        view.set_run_detail(run.detail.into());
        view.set_setup_label(setup_label(state).into());
        view.set_setup_reason(setup_reason(status.as_ref(), busy).into());
        view.set_can_remove(
            !busy
                && matches!(
                    state,
                    HubState::Ready | HubState::Outdated | HubState::Unreachable
                ),
        );
        let (note, failed) = hub.url_note.borrow().clone();
        view.set_url_note(note.into());
        view.set_url_failed(failed);
        let reason = write_reason(status.as_ref());
        view.set_write_reason(reason.into());
        ui.global::<crate::MonErrors>()
            .set_write_reason(reason.into());
    }

    /// Another host was picked in "Hub host". While a host is the hub the user confirms it.
    fn monitoring_hub_choose(self: &Rc<Self>, index: i32) {
        let choices = self.monitoring_hub_choices();
        let Some((host_id, name)) = usize::try_from(index)
            .ok()
            .and_then(|index| choices.get(index))
            .cloned()
        else {
            return;
        };
        let current = self
            .monitoring_hub_status()
            .and_then(|status| status.host_id);
        match current {
            Some(current) if current == host_id => {}
            Some(_) => {
                self.ask(
                    Question {
                        title: format!("Make {name} the hub?"),
                        body: CHOOSE_BODY.to_string(),
                        confirm: "Change hub host".to_string(),
                        danger: false,
                    },
                    Pending::MonitoringHub(HubAsk::Choose(host_id)),
                );
                // The choice shows the hub's host again until the answer.
                self.monitoring_hub_publish();
            }
            None => self.monitoring_hub_chosen(host_id),
        }
    }

    fn monitoring_hub_chosen(self: &Rc<Self>, host_id: String) {
        match self.backend.monitoring_hub_choose(host_id) {
            Ok(()) => {
                *self.mon.hub.url_note.borrow_mut() = Default::default();
                self.monitoring_hub_changed();
            }
            Err(error) => self.monitoring_set_error(&friendly(&error)),
        }
    }

    /// Another host is the hub, or none: what the panels read belongs to the old one.
    fn monitoring_hub_changed(self: &Rc<Self>) {
        self.monitoring_uptime_leave();
        self.monitoring_errors_leave();
        self.mon.hub.facts.clear();
        self.monitoring_hub_load(true);
    }

    /// "Set up the hub" or "Change hub settings": open the dialog with the settings the hub
    /// was last set up with, or the defaults.
    fn monitoring_hub_setup(&self) {
        let Some(status) = self.monitoring_hub_status() else {
            return;
        };
        let Some(host_id) = &status.host_id else {
            return;
        };
        if !setup_reason(Some(&status), self.monitoring_agent_busy(host_id)).is_empty() {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonHub>();
        let fields = fields_of(&status.options.clone().unwrap_or_default());
        let name = self.monitoring_hub_host(host_id);
        view.set_setup_title(format!("{} on {name}", setup_label(status.state)).into());
        view.set_opt_uptime(fields.uptime);
        view.set_opt_errors(fields.errors);
        view.set_opt_port(fields.port.into());
        view.set_opt_publish(fields.publish);
        view.set_opt_domain(fields.domain.into());
        view.set_opt_cert(fields.cert.into());
        view.set_opt_key(fields.key.into());
        view.set_opt_bind(fields.bind.into());
        view.set_opt_proxies(fields.proxies.into());
        view.set_opt_store_cap(fields.store_cap.into());
        view.set_opt_project_quota(fields.project_quota.into());
        view.set_opt_maps_cap(fields.maps_cap.into());
        view.set_setup_problem("".into());
        ui.global::<Monitoring>().set_dialog("hub-setup".into());
    }

    /// The dialog's button: read the fields, then ask for sudo or start the run.
    fn monitoring_hub_apply(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonHub>();
        let Some(host_id) = self
            .monitoring_hub_status()
            .and_then(|status| status.host_id)
        else {
            return;
        };
        let fields = Fields {
            uptime: view.get_opt_uptime(),
            errors: view.get_opt_errors(),
            port: view.get_opt_port().into(),
            publish: view.get_opt_publish(),
            domain: view.get_opt_domain().into(),
            cert: view.get_opt_cert().into(),
            key: view.get_opt_key().into(),
            bind: view.get_opt_bind().into(),
            proxies: view.get_opt_proxies().into(),
            store_cap: view.get_opt_store_cap().into(),
            project_quota: view.get_opt_project_quota().into(),
            maps_cap: view.get_opt_maps_cap().into(),
        };
        let options: HubOptions = match options_of(&fields) {
            Ok(options) => options,
            Err(problem) => {
                view.set_setup_problem(problem.into());
                return;
            }
        };
        if !options.uptime_checks && !options.error_intake {
            view.set_setup_problem("Turn on uptime checks, error intake or both.".into());
            return;
        }
        self.monitoring_hub_run_install(host_id, options);
    }

    /// "Remove hub": ask first, and say that the data stays on the host.
    fn monitoring_hub_remove(&self) {
        let Some(host_id) = self
            .monitoring_hub_status()
            .and_then(|status| status.host_id)
        else {
            return;
        };
        if self.monitoring_agent_busy(&host_id) {
            return;
        }
        self.ask(
            Question {
                title: format!(
                    "Remove the hub from {}?",
                    self.monitoring_hub_host(&host_id)
                ),
                body: REMOVE_KEEPS_DATA.to_string(),
                confirm: "Remove hub".to_string(),
                danger: true,
            },
            Pending::MonitoringHub(HubAsk::RemoveRoles(host_id)),
        );
    }

    fn monitoring_hub_forget(&self) {
        self.ask(
            Question {
                title: "Forget the hub?".to_string(),
                body: FORGET_BODY.to_string(),
                confirm: "Forget hub".to_string(),
                danger: true,
            },
            Pending::MonitoringHub(HubAsk::Forget),
        );
    }

    fn monitoring_hub_cancel(&self) {
        if let Some(host_id) = self
            .monitoring_hub_status()
            .and_then(|status| status.host_id)
        {
            self.monitoring_hub_run_cancel(&host_id);
        }
    }

    /// "Save address": where the intake is published, which DSNs and ping URLs are written
    /// with. An empty field forgets it.
    fn monitoring_hub_url_save(self: &Rc<Self>, text: &str) {
        let url = Some(text.trim().to_string()).filter(|url| !url.is_empty());
        let saved = url.is_some();
        let note = match self.backend.monitoring_hub_set_public_url(url) {
            Ok(()) if saved => (
                "Saved. DSNs and ping URLs are written with this address.".to_string(),
                false,
            ),
            Ok(()) => (
                "The address is forgotten. DSNs and ping URLs need it.".to_string(),
                false,
            ),
            Err(error) => (friendly(&error), true),
        };
        let failed = note.1;
        *self.mon.hub.url_note.borrow_mut() = note;
        if failed {
            self.monitoring_hub_publish();
        } else {
            self.monitoring_hub_load(false);
            // The DSNs of the projects on screen are written with the address.
            self.monitoring_errors_again();
        }
    }

    /// The user confirmed a question of the hub.
    pub(crate) fn monitoring_hub_confirmed(self: &Rc<Self>, ask: HubAsk) {
        match ask {
            HubAsk::Choose(host_id) => self.monitoring_hub_chosen(host_id),
            HubAsk::Forget => match self.backend.monitoring_hub_forget() {
                Ok(()) => {
                    *self.mon.hub.url_note.borrow_mut() = Default::default();
                    self.monitoring_hub_changed();
                }
                Err(error) => self.monitoring_set_error(&friendly(&error)),
            },
            HubAsk::RemoveRoles(host_id) => self.monitoring_hub_run_remove(host_id),
            HubAsk::RemoveCheck(id) => self.monitoring_uptime_remove_confirmed(id),
            HubAsk::RenewHeartbeat(id) => self.monitoring_uptime_renew_confirmed(id),
            HubAsk::DeleteProject(id) => self.monitoring_errors_delete_confirmed(id),
            HubAsk::RevokeKey(id, key) => self.monitoring_errors_revoke_confirmed(id, key),
            HubAsk::DeleteMaps(id, release) => self.monitoring_errors_maps_confirmed(id, release),
            HubAsk::NewUploadToken(id) => self.monitoring_errors_token_confirmed(id),
        }
    }

    /// A dialog over the page closed: nothing typed for a check or a project waits, and a
    /// secret that was shown is gone.
    pub(super) fn monitoring_hub_dialog_closed(&self) {
        self.monitoring_secret_closed();
        self.monitoring_uptime_dialog_closed();
        self.monitoring_errors_dialog_closed();
    }
}
