//! "Set up monitoring", update and remove (MON-IMPL-40): the dialog with the agent's options,
//! the sudo prompt, and the start of the run.
//!
//! Root is needed once per run. As for a workflow run (ADR-037), a host whose sudo password
//! the backend does not remember is asked for it first: what is typed goes straight into a
//! [`Secret`], the dialog's field is emptied on submit so no Slint property keeps it, it is
//! handed to the backend with the run and never logged or written to disk. The backend keeps
//! a password sudo accepted in memory for the run; `drain` has it forgotten when the run ends.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use senvakara_app::monitoring::{AgentOptions, AgentRun, HubOptions};
use senvakara_app::{CmdResult, CoreError, FlowEvent, RunEvent, Secret, Sink};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::confirm::{Pending, Question};
use crate::inventory::friendly;
use crate::{App, Monitoring};

use super::words::{
    interval_index, interval_labels, options_of, setup_titles, Event, Progress, Work, CAP_HELP,
    DOCKER_HELP, DOWNGRADE_HELP, INTERVAL_HELP, NEEDS_ROOT, REMOVE_KEEPS_DATA, SESSION_HELP,
    WHAT_IS_INSTALLED,
};

/// Said under the sudo field.
const SUDO_KEPT: &str = "Used for this run only and never written to disk.";
/// Said when the field was submitted empty.
const SUDO_EMPTY: &str =
    "Type the sudo password of the account Senvakara signs in with, or press Esc to cancel.";

/// What the open dialog or the sudo prompt is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Waiting {
    /// The options dialog is open for this host.
    Options { host_id: String, work: Work },
    /// The options were accepted; the sudo prompt asks for this host.
    Install {
        host_id: String,
        work: Work,
        options: AgentOptions,
    },
    /// The remove was confirmed; the sudo prompt asks for this host.
    Remove { host_id: String },
    /// The hub's options were accepted; the sudo prompt asks for the hub's host.
    HubInstall {
        host_id: String,
        options: Box<HubOptions>,
    },
    /// The remove of the hub roles was confirmed; the sudo prompt asks for the hub's host.
    HubRemove { host_id: String },
}

/// What a run that is about to start does.
enum Job {
    Install(AgentOptions),
    Remove,
    HubInstall(HubOptions),
    HubRemove,
}

/// The key of the hub's run on `host_id` among the runs: a host can have a run of its agent
/// and one of its hub roles remembered side by side.
pub(in crate::monitoring) fn hub_key(host_id: &str) -> String {
    format!("hub:{host_id}")
}

/// A run as a card shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::monitoring) struct RunView {
    pub(in crate::monitoring) running: bool,
    pub(in crate::monitoring) tone: String,
    pub(in crate::monitoring) title: String,
    pub(in crate::monitoring) detail: String,
}

impl Waiting {
    fn host_id(&self) -> &str {
        match self {
            Waiting::Options { host_id, .. }
            | Waiting::Install { host_id, .. }
            | Waiting::Remove { host_id }
            | Waiting::HubInstall { host_id, .. }
            | Waiting::HubRemove { host_id } => host_id,
        }
    }
}

impl App {
    /// Whether a run is under way on `host_id`, of its agent or of its hub roles: a second
    /// one waits for it.
    pub(in crate::monitoring) fn monitoring_agent_busy(&self, host_id: &str) -> bool {
        let runs = self.mon.agents.runs.borrow();
        [host_id.to_string(), hub_key(host_id)]
            .iter()
            .any(|key| runs.get(key).is_some_and(Progress::running))
    }

    /// The last run of the hub roles on `host_id`, for the Hub page.
    pub(in crate::monitoring) fn monitoring_hub_run_view(&self, host_id: &str) -> RunView {
        let runs = self.mon.agents.runs.borrow();
        runs.get(&hub_key(host_id))
            .map(|run| RunView {
                running: run.running(),
                tone: run.tone().to_string(),
                title: run.title(),
                detail: run.detail(),
            })
            .unwrap_or_default()
    }

    /// Set the hub roles up on `host_id` with `options`: ask for sudo like any run, then
    /// start.
    pub(in crate::monitoring) fn monitoring_hub_run_install(
        self: &Rc<Self>,
        host_id: String,
        options: HubOptions,
    ) {
        *self.mon.agents.waiting.borrow_mut() = Some(Waiting::HubInstall {
            host_id,
            options: Box::new(options),
        });
        self.monitoring_agent_sudo_or_start();
    }

    /// Turn the hub roles off on `host_id`, after the user confirmed it.
    pub(in crate::monitoring) fn monitoring_hub_run_remove(self: &Rc<Self>, host_id: String) {
        *self.mon.agents.waiting.borrow_mut() = Some(Waiting::HubRemove { host_id });
        self.monitoring_agent_sudo_or_start();
    }

    /// "Cancel" beside the hub's run.
    pub(in crate::monitoring) fn monitoring_hub_run_cancel(&self, host_id: &str) {
        self.monitoring_agent_cancel(&hub_key(host_id));
    }

    fn monitoring_agent_dialog(&self, dialog: &str, problem: &str) {
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_agent_problem(problem.into());
            view.set_dialog(dialog.into());
        }
    }

    /// "Set up monitoring", "Update agent" or "Change agent settings" on a host card: open
    /// the dialog with the default options.
    pub(in crate::monitoring) fn monitoring_agent_setup(&self, host_id: &str) {
        if self.monitoring_agent_busy(host_id) {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let state = self
            .mon
            .agents
            .status
            .borrow()
            .get(host_id)
            .map(|status| status.state);
        let (title, action) = setup_titles(state, &self.monitoring_host_name(host_id));
        let defaults = AgentOptions::default();
        let labels: Vec<SharedString> = interval_labels()
            .into_iter()
            .map(SharedString::from)
            .collect();
        view.set_agent_title(title.into());
        view.set_agent_action(action.into());
        view.set_agent_what(WHAT_IS_INSTALLED.into());
        view.set_agent_root(NEEDS_ROOT.into());
        view.set_agent_intervals(ModelRc::new(VecModel::from(labels)));
        view.set_agent_interval(interval_index(defaults.sample_interval_secs));
        view.set_agent_interval_help(INTERVAL_HELP.into());
        view.set_agent_cap(defaults.store_cap_mb.to_string().into());
        view.set_agent_cap_help(CAP_HELP.into());
        view.set_agent_docker_gate(defaults.docker_gate);
        view.set_agent_docker_help(DOCKER_HELP.into());
        view.set_agent_session_user(defaults.add_session_user);
        view.set_agent_session_help(SESSION_HELP.into());
        view.set_agent_downgrade(defaults.force_downgrade);
        view.set_agent_downgrade_help(DOWNGRADE_HELP.into());
        *self.mon.agents.waiting.borrow_mut() = Some(Waiting::Options {
            host_id: host_id.to_string(),
            work: Work::for_state(state),
        });
        self.monitoring_agent_dialog("agent", "");
    }

    /// The dialog's button: check the options, then ask for sudo or start.
    pub(in crate::monitoring) fn monitoring_agent_apply(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let Some(Waiting::Options { host_id, work }) = self.mon.agents.waiting.borrow().clone()
        else {
            return;
        };
        let options = options_of(
            view.get_agent_interval(),
            &view.get_agent_cap(),
            view.get_agent_docker_gate(),
            view.get_agent_session_user(),
            view.get_agent_downgrade(),
        );
        let options = match options {
            Ok(options) => options,
            Err(problem) => {
                view.set_agent_problem(problem.into());
                return;
            }
        };
        *self.mon.agents.waiting.borrow_mut() = Some(Waiting::Install {
            host_id,
            work,
            options,
        });
        self.monitoring_agent_sudo_or_start();
    }

    /// Ask for the sudo password of the host that waits, unless the backend remembers one.
    fn monitoring_agent_sudo_or_start(self: &Rc<Self>) {
        let Some(host_id) = self
            .mon
            .agents
            .waiting
            .borrow()
            .as_ref()
            .map(|waiting| waiting.host_id().to_string())
        else {
            return;
        };
        if self.backend.workflow_sudo_cached().contains(&host_id) {
            self.monitoring_agent_start(None);
            return;
        }
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_agent_sudo_host(self.monitoring_host_name(&host_id).into());
            view.set_agent_sudo_note(SUDO_KEPT.into());
        }
        self.monitoring_agent_dialog("agent-sudo", "");
    }

    /// The sudo prompt's field was submitted. The text becomes a [`Secret`] at once; the field
    /// was emptied by the dialog.
    pub(in crate::monitoring) fn monitoring_agent_sudo_submit(self: &Rc<Self>, text: &str) {
        if text.is_empty() {
            self.monitoring_agent_dialog("agent-sudo", SUDO_EMPTY);
            return;
        }
        self.monitoring_agent_start(Some(Secret::new(text.to_string())));
    }

    /// Start the run that waits, with the password typed for it.
    fn monitoring_agent_start(self: &Rc<Self>, sudo: Option<Secret>) {
        let agents = &self.mon.agents;
        let waiting = agents.waiting.borrow_mut().take();
        self.monitoring_agent_dialog("", "");
        let (host_id, work, job) = match waiting {
            Some(Waiting::Install {
                host_id,
                work,
                options,
            }) => (host_id, work, Job::Install(options)),
            Some(Waiting::Remove { host_id }) => (host_id, Work::Remove, Job::Remove),
            Some(Waiting::HubInstall { host_id, options }) => {
                (host_id, Work::HubSetup, Job::HubInstall(*options))
            }
            Some(Waiting::HubRemove { host_id }) => (host_id, Work::HubRemove, Job::HubRemove),
            _ => return,
        };
        if self.monitoring_agent_busy(&host_id) {
            return;
        }
        // The run's key among the runs: the host for its agent, the hub's own key for its
        // hub roles.
        let key = match job {
            Job::Install(_) | Job::Remove => host_id.clone(),
            Job::HubInstall(_) | Job::HubRemove => hub_key(&host_id),
        };
        agents
            .runs
            .borrow_mut()
            .insert(key.clone(), Progress::new(work));
        if sudo.is_some() {
            agents.typed.borrow_mut().insert(host_id.clone());
        }
        self.monitoring_agent_progress_changed();
        let backend = self.backend.clone();
        let inbox = agents.inbox.clone();
        let (host, run_key) = (host_id.clone(), key.clone());
        let started = move |app: &Rc<App>, result: CmdResult<AgentRun>| {
            app.monitoring_agent_started(&run_key, &host, work, result);
        };
        let queued = key;
        let run_sink = {
            let (inbox, queued) = (inbox.clone(), queued.clone());
            move || -> Sink<RunEvent> {
                Arc::new(move |event| {
                    if let Some(event) = Event::of_run(event) {
                        inbox.push(&queued, event);
                    }
                    true
                })
            }
        };
        let flow_sink = move || -> Sink<FlowEvent> {
            Arc::new(move |event| {
                if let Some(event) = Event::of_flow(event) {
                    inbox.push(&queued, event);
                }
                true
            })
        };
        match job {
            Job::HubInstall(options) => {
                let sink = run_sink();
                self.run(
                    async move {
                        backend
                            .monitoring_hub_install(host_id, options, sudo, sink)
                            .await
                    },
                    started,
                );
            }
            Job::HubRemove => {
                let sink = flow_sink();
                self.run(
                    async move { backend.monitoring_hub_remove(sudo, sink).await },
                    started,
                );
            }
            Job::Install(options) => {
                let sink = run_sink();
                let by_host: HashMap<String, Secret> = sudo
                    .into_iter()
                    .map(|sudo| (host_id.clone(), sudo))
                    .collect();
                self.run(
                    async move {
                        backend
                            .monitoring_agent_install(vec![host_id], options, None, by_host, sink)
                            .await
                            .and_then(|runs| {
                                runs.into_iter().next().ok_or_else(|| {
                                    CoreError::internal("the backend started no run")
                                })
                            })
                    },
                    started,
                );
            }
            Job::Remove => {
                let sink = flow_sink();
                self.run(
                    async move { backend.monitoring_agent_remove(host_id, sudo, sink).await },
                    started,
                );
            }
        }
    }

    /// The backend started the run kept under `key`, or refused it before its first step.
    fn monitoring_agent_started(
        self: &Rc<Self>,
        key: &str,
        host_id: &str,
        work: Work,
        result: CmdResult<AgentRun>,
    ) {
        let agents = &self.mon.agents;
        match result {
            Ok(run) => {
                if let Some(progress) = agents.runs.borrow_mut().get_mut(key) {
                    progress.run_id = Some(run.run_id);
                }
            }
            Err(error) => {
                agents
                    .runs
                    .borrow_mut()
                    .insert(key.to_string(), Progress::refused(work, &friendly(&error)));
                if agents.typed.borrow_mut().remove(host_id) {
                    self.backend.workflow_sudo_forget(Some(host_id));
                }
            }
        }
        self.monitoring_agent_progress_changed();
    }

    /// A run started, moved or ended: draw the host cards and the hub's card again.
    pub(in crate::monitoring) fn monitoring_agent_progress_changed(self: &Rc<Self>) {
        self.monitoring_publish_hosts();
        self.monitoring_hub_publish();
    }

    /// "Cancel" beside a run under way; `host_id` is the run's key.
    pub(in crate::monitoring) fn monitoring_agent_cancel(&self, host_id: &str) {
        let run_id = self
            .mon
            .agents
            .runs
            .borrow()
            .get(host_id)
            .filter(|progress| progress.running())
            .and_then(|progress| progress.run_id.clone());
        if let Some(run_id) = run_id {
            self.backend.flow_cancel(&run_id);
        }
    }

    /// "Remove agent": ask first, and say that the data stays on the host.
    pub(in crate::monitoring) fn monitoring_agent_remove(&self, host_id: &str) {
        if self.monitoring_agent_busy(host_id) {
            return;
        }
        self.ask(
            Question {
                title: format!(
                    "Remove the agent from {}?",
                    self.monitoring_host_name(host_id)
                ),
                body: REMOVE_KEEPS_DATA.to_string(),
                confirm: "Remove agent".to_string(),
                danger: true,
            },
            Pending::RemoveMonitoringAgent(host_id.to_string()),
        );
    }

    pub(crate) fn monitoring_agent_remove_confirmed(self: &Rc<Self>, host_id: String) {
        *self.mon.agents.waiting.borrow_mut() = Some(Waiting::Remove { host_id });
        self.monitoring_agent_sudo_or_start();
    }

    /// "Forget agent" on a host whose agent is gone but whose write secret is still saved.
    pub(in crate::monitoring) fn monitoring_agent_forget(&self, host_id: &str) {
        self.ask(
            Question {
                title: format!(
                    "Forget the agent of {}?",
                    self.monitoring_host_name(host_id)
                ),
                body: "Senvakara forgets this host's agent and deletes the secret it saved for \
                       it in Credential Manager. Nothing on the host is touched. Use this when \
                       the agent was removed by hand."
                    .to_string(),
                confirm: "Forget agent".to_string(),
                danger: true,
            },
            Pending::ForgetMonitoringAgent(host_id.to_string()),
        );
    }

    pub(crate) fn monitoring_agent_forget_confirmed(self: &Rc<Self>, host_id: String) {
        match self.backend.monitoring_agent_forget(host_id.clone()) {
            Ok(()) => {
                self.mon.agents.status.borrow_mut().remove(&host_id);
                self.monitoring_agent_check(&host_id);
            }
            Err(error) => self.monitoring_set_error(&friendly(&error)),
        }
    }

    /// The dialog or the prompt was closed: nothing waits any more and nothing typed is kept.
    pub(in crate::monitoring) fn monitoring_agent_dialog_closed(&self) {
        self.mon.agents.waiting.borrow_mut().take();
    }
}
