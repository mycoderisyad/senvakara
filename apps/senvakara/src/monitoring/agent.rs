//! The host agent on the Hosts page (MON-IMPL-40, ADR-053; `docs/MONITORING.md` section 8):
//! per SSH host whether it has an agent and what the agent took over, "Set up monitoring",
//! update, remove, and the progress of those runs.
//!
//! The state of every host is asked when the Hosts page opens (the backend uses what it knows
//! and dials only a host it has not checked for ten minutes) and again on "Check again" and
//! after a run. An install, an update or a remove is a workflow run on the host: it needs root
//! once, so the sudo password is asked per run (`setup`), handed to the backend and kept
//! nowhere here. A run goes on when the page is left; its progress is shown when the page is
//! opened again.
//!
//! Threads: a run's sink is called on a backend thread and only queues the event (`Inbox`);
//! the UI thread drains the queue.

mod setup;
mod words;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use senvakara_app::monitoring::{AgentState, AgentStatus};
use senvakara_app::CoreError;
use slint::{ModelRc, SharedString, VecModel};

use crate::inventory::friendly;
use crate::{App, MonAgent};

use super::wording::sentence;
use super::Page;

use self::setup::Waiting;
use self::words::{rules_line, setup_label, state_word, unsupported_names, Event, Progress};

/// Where the sinks of the runs, called on backend threads, leave events for the UI thread.
#[derive(Default)]
pub(super) struct Inbox {
    /// Host id and event, in the order they arrived.
    arrivals: Mutex<Vec<(String, Event)>>,
    /// A drain is already queued on the UI thread.
    dirty: AtomicBool,
}

impl Inbox {
    /// Queue one event of the run on `host_id` and wake the UI thread once per burst.
    fn push(&self, host_id: &str, event: Event) {
        self.arrivals
            .lock()
            .unwrap()
            .push((host_id.to_string(), event));
        if !self.dirty.swap(true, Ordering::AcqRel) {
            let _ = slint::invoke_from_event_loop(|| {
                if let Some(app) = crate::app() {
                    app.monitoring_agent_drain();
                }
            });
        }
    }
}

/// What the section knows of the agents.
#[derive(Default)]
pub(super) struct Agents {
    /// The agent of each host, as the backend last said.
    status: RefCell<HashMap<String, AgentStatus>>,
    /// The names of the rules a host card may name, by rule id.
    rule_names: RefCell<HashMap<String, String>>,
    /// The hosts whose agent is being asked now.
    checking: RefCell<HashSet<String>>,
    /// Bumped by every read of all hosts: an answer to an older one is dropped.
    request: Cell<u64>,
    /// The last run on each host, while Senvakara is open.
    runs: RefCell<HashMap<String, Progress>>,
    inbox: Arc<Inbox>,
    /// What the open dialog or the sudo prompt is for.
    waiting: RefCell<Option<Waiting>>,
    /// Hosts whose sudo password was typed here for a run that is under way: the backend
    /// forgets it when the run ends.
    typed: RefCell<HashSet<String>>,
}

/// What the backend said of every host, with the names of the rules it mentions.
type Loaded = (Vec<AgentStatus>, HashMap<String, String>);

impl App {
    /// Whether the Hosts page is the page in front.
    fn monitoring_hosts_shown(&self) -> bool {
        self.mon.shown.get() && *self.mon.page.borrow() == Page::Hosts
    }

    /// Ask the backend for the agent of every SSH host. Called when the Hosts page opens and
    /// when the hosts changed while it is open.
    pub(super) fn monitoring_agents_load(self: &Rc<Self>) {
        if !self.monitoring_hosts_shown() {
            return;
        }
        let agents = &self.mon.agents;
        let host_ids: Vec<String> = self
            .mon
            .hosts
            .borrow()
            .iter()
            .map(|host| host.host_id.clone())
            .collect();
        if host_ids.is_empty() {
            return;
        }
        let request = agents.request.get() + 1;
        agents.request.set(request);
        agents
            .checking
            .borrow_mut()
            .extend(host_ids.iter().cloned());
        self.monitoring_publish_hosts();
        let app_ids: Vec<String> = self
            .mon
            .apps
            .borrow()
            .iter()
            .map(|app| app.app.id.clone())
            .collect();
        let backend = self.backend.clone();
        self.run(
            async move {
                let statuses = backend.monitoring_agent_status(host_ids).await?;
                // Rule names are only read when a host names a rule it cannot judge.
                let mut names = HashMap::new();
                if statuses
                    .iter()
                    .any(|status| !status.rules_unsupported.is_empty())
                {
                    for app_id in app_ids {
                        for rule in backend.monitoring_rules(app_id).unwrap_or_default() {
                            names.insert(rule.rule.id.as_str().to_string(), rule.rule.name.clone());
                        }
                    }
                }
                Ok((statuses, names))
            },
            move |app, result| app.monitoring_agents_loaded(request, result),
        );
    }

    fn monitoring_agents_loaded(&self, request: u64, result: Result<Loaded, CoreError>) {
        let agents = &self.mon.agents;
        if request != agents.request.get() {
            return;
        }
        agents.checking.borrow_mut().clear();
        match result {
            Ok((statuses, names)) => {
                let mut known = agents.status.borrow_mut();
                for status in statuses {
                    known.insert(status.host_id.clone(), status);
                }
                agents.rule_names.borrow_mut().extend(names);
            }
            Err(error) => self.monitoring_set_error(&friendly(&error)),
        }
        self.monitoring_publish_hosts();
    }

    /// Ask for the agents when the Hosts page shows a host whose agent was never asked: the
    /// hosts changed, or the section was opened again on this page.
    pub(super) fn monitoring_agents_ensure(self: &Rc<Self>) {
        let agents = &self.mon.agents;
        let unknown =
            {
                let known = agents.status.borrow();
                let checking = agents.checking.borrow();
                self.mon.hosts.borrow().iter().any(|host| {
                    !known.contains_key(&host.host_id) && !checking.contains(&host.host_id)
                })
            };
        if unknown {
            self.monitoring_agents_load();
        }
    }

    /// "Check again": dial the host's agent now.
    pub(super) fn monitoring_agent_check(self: &Rc<Self>, host_id: &str) {
        let agents = &self.mon.agents;
        if !agents.checking.borrow_mut().insert(host_id.to_string()) {
            return;
        }
        self.monitoring_publish_hosts();
        let backend = self.backend.clone();
        let host = host_id.to_string();
        let asked = host.clone();
        self.run(
            async move { backend.monitoring_agent_check(asked).await },
            move |app, result| {
                let agents = &app.mon.agents;
                agents.checking.borrow_mut().remove(&host);
                match result {
                    Ok(status) => {
                        agents.status.borrow_mut().insert(host, status);
                    }
                    Err(error) => app.monitoring_set_error(&friendly(&error)),
                }
                app.monitoring_publish_hosts();
            },
        );
    }

    /// Take in what the sinks of the runs queued. A run that ended has its typed sudo password
    /// forgotten by the backend and the host's agent asked again.
    pub(super) fn monitoring_agent_drain(self: &Rc<Self>) {
        let agents = &self.mon.agents;
        agents.inbox.dirty.store(false, Ordering::Release);
        let arrivals = std::mem::take(&mut *agents.inbox.arrivals.lock().unwrap());
        let mut ended = Vec::new();
        {
            let mut runs = agents.runs.borrow_mut();
            for (host_id, event) in arrivals {
                let Some(progress) = runs.get_mut(&host_id) else {
                    continue;
                };
                let was_running = progress.running();
                progress.apply(event);
                if was_running && !progress.running() {
                    ended.push(host_id);
                }
            }
        }
        for key in ended {
            // A run of the hub roles is kept under the hub's own key.
            let hub_host = key.strip_prefix("hub:");
            let host_id = hub_host.unwrap_or(&key).to_string();
            if agents.typed.borrow_mut().remove(&host_id) {
                self.backend.workflow_sudo_forget(Some(&host_id));
            }
            if hub_host.is_some() {
                self.monitoring_hub_load(true);
                continue;
            }
            // What the charts knew of this host's history is about the agent as it was.
            self.mon.charts.history.reset();
            self.monitoring_agent_check(&host_id);
        }
        self.monitoring_agent_progress_changed();
    }

    /// The agent of `host_id` as its host card shows it.
    pub(super) fn monitoring_agent_view(&self, host_id: &str) -> MonAgent {
        let agents = &self.mon.agents;
        let known = agents.status.borrow();
        let status = known.get(host_id);
        let checking = agents.checking.borrow().contains(host_id);
        let runs = agents.runs.borrow();
        let run = runs.get(host_id);
        let running = run.is_some_and(Progress::running);
        let state = status.map(|status| status.state);
        let (tone, word) = state_word(status, checking);
        let names = agents.rule_names.borrow();
        let unsupported: Vec<SharedString> = status
            .map(|status| unsupported_names(status, |id| names.get(id).cloned()))
            .unwrap_or_default()
            .into_iter()
            .map(SharedString::from)
            .collect();
        let answers = matches!(
            state,
            Some(AgentState::Installed) | Some(AgentState::Outdated)
        );
        MonAgent {
            tone: tone.into(),
            status: word.into(),
            sentence: status
                .map(|status| sentence(&status.sentence))
                .unwrap_or_default()
                .into(),
            rules: status.map(rules_line).unwrap_or_default().into(),
            unsupported: ModelRc::new(VecModel::from(unsupported)),
            rules_note: status
                .and_then(|status| status.rules_note.as_deref())
                .map(sentence)
                .unwrap_or_default()
                .into(),
            setup_label: setup_label(state).into(),
            can_remove: answers || state == Some(AgentState::Unreachable),
            can_forget: !answers && status.is_some_and(|status| status.secret_saved),
            checking,
            running,
            run_tone: run.map(Progress::tone).unwrap_or_default().into(),
            run_title: run.map(Progress::title).unwrap_or_default().into(),
            run_detail: run.map(Progress::detail).unwrap_or_default().into(),
        }
    }

    /// The name of a host as the user knows it.
    fn monitoring_host_name(&self, host_id: &str) -> String {
        self.mon
            .hosts
            .borrow()
            .iter()
            .find(|host| host.host_id == host_id)
            .map(|host| super::wording::plain(&host.name, super::wording::NAME_CAP))
            .unwrap_or_else(|| "a host no longer in Hosts".to_string())
    }
}
