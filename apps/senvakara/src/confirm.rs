//! The confirmation dialog: what it asks, what is pending on the answer and how `App` runs it.

use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{hostform, jobs, keychain, workflows, workspace, App, Confirm, ConfirmNote, KeyValue};

/// What a confirmation dialog asks.
pub struct Question {
    pub title: String,
    pub body: String,
    pub confirm: String,
    pub danger: bool,
}

/// What a run confirmation shows besides the facts (WF-PROD-23, WF-PROD-24): findings of the
/// preflight and the risk as a word with its shape.
#[derive(Default)]
pub struct Extras {
    pub notes: Vec<ConfirmNote>,
    /// (tone, word): "High risk".
    pub risk: Option<(String, String)>,
}

/// A question that waits for the dialog: one answer at a time, none lost.
pub struct Asked {
    question: Question,
    facts: Vec<KeyValue>,
    warning: String,
    extras: Extras,
    pending: Pending,
}

/// What happens when the user accepts the open confirmation.
pub enum Pending {
    CloseSession(i32),
    /// Host id and the fingerprint the user saw.
    TrustKey(String, String),
    /// A shell command for exactly the phone the dialog named.
    RunShell {
        route_id: String,
        serial: String,
        command: String,
    },
    /// Install a local APK; `label` is what the job list shows.
    InstallApk {
        label: String,
        route_id: String,
        serial: String,
        local_path: String,
    },
    Uninstall {
        route_id: String,
        serial: String,
        package: String,
    },
    /// Route id of a phone that is not connected.
    ForgetDevice(String),
    /// Route id of a Wi-Fi route.
    DisconnectWifi(String),
    /// Start a job again, this time replacing the file that was in the way. Label, job.
    ReplaceFile(String, jobs::JobSpec),
    /// Copies to or from a phone the dialog named: (label, job) each.
    CopyFiles(Vec<(String, jobs::JobSpec)>),
    /// Delete the confirmed files or folders on one side of a Files pane.
    DeleteFiles {
        pane: i32,
        side: usize,
        source: crate::files::Source,
        dir: String,
        names: Vec<String>,
    },
    /// Close the host form although the user typed in it, then go on to something else.
    DiscardHostForm(hostform::Next),
    /// Close the key form although the user typed in it, then go on to something else.
    DiscardKeyForm(keychain::Next),
    /// Id of a key of the Keychain.
    DeleteKey(String),
    /// Host id.
    RemoveHost(String),
    RemoveVpn {
        host_id: String,
        endpoint_id: String,
    },
    /// Database id of a saved workspace.
    DeleteWorkspace(String),
    /// Empty a panel whose session is still going. `workspace` is the pane id.
    CloseWorkspacePanel {
        workspace: i32,
        slot: usize,
    },
    /// Change to a layout that has no room for some panels.
    WorkspaceLayout {
        workspace: i32,
        layout: workspace::Layout,
    },
    /// Database id of a workflow.
    DeleteWorkflow(String),
    /// Run the open workflow in this scope, as the dialog described.
    RunWorkflow(workflows::Scope),
    /// Run `remove.sh` of this node of the open workflow (ADR-033).
    RemoveWorkflowNode(String),
    /// Remove the saved GitHub sign-in from this PC (ADR-032).
    GithubSignOut,
    // node actions
    /// Run this action on this node of the open workflow (ADR-038).
    NodeAction(String, senvakara_app::workflow::NodeAction),
    /// Id of an app of Monitoring: delete it and its components.
    DeleteMonitoringApp(String),
    /// Id of a component of Monitoring: take it out of its app.
    RemoveMonitoringComponent(String),
    /// Id of a provider connection of Monitoring: delete its token and the connection.
    RemoveMonitoringConnection(String),
    /// Id of an alert rule of Monitoring.
    RemoveMonitoringRule(String),
    /// Id of a host: run the remove of its monitoring agent.
    RemoveMonitoringAgent(String),
    /// Id of a host: forget its monitoring agent and the secret saved for it.
    ForgetMonitoringAgent(String),
    /// A question of the monitoring hub: which one, and about what, is in the value.
    MonitoringHub(crate::monitoring::HubAsk),
}

impl App {
    /// Show the confirmation dialog; `pending` runs if the user accepts.
    pub fn ask(&self, question: Question, pending: Pending) {
        self.ask_with(question, Vec::new(), "", pending);
    }

    /// Like [`App::ask`], listing exactly what will be affected. An empty confirm label makes
    /// the dialog informational: only Close is offered. While another question is open this
    /// one waits and is shown after it is answered.
    pub fn ask_with(
        &self,
        question: Question,
        facts: Vec<KeyValue>,
        warning: &str,
        pending: Pending,
    ) {
        self.ask_with_extras(question, facts, warning, Extras::default(), pending);
    }

    /// Like [`App::ask_with`], with findings above the facts and a risk word.
    pub fn ask_with_extras(
        &self,
        question: Question,
        facts: Vec<KeyValue>,
        warning: &str,
        extras: Extras,
        pending: Pending,
    ) {
        if self.pending.borrow().is_some() {
            self.asks.borrow_mut().push_back(Asked {
                question,
                facts,
                warning: warning.to_string(),
                extras,
                pending,
            });
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let confirm = ui.global::<Confirm>();
        confirm.set_title(question.title.into());
        confirm.set_body(question.body.into());
        confirm.set_confirm_label(question.confirm.into());
        confirm.set_danger(question.danger);
        confirm.set_warning(warning.into());
        confirm.set_facts(ModelRc::new(VecModel::from(facts)));
        confirm.set_notes(ModelRc::new(VecModel::from(extras.notes)));
        let (tone, word) = extras.risk.unwrap_or_default();
        confirm.set_risk_tone(tone.into());
        confirm.set_risk_text(word.into());
        *self.pending.borrow_mut() = Some(pending);
        confirm.set_open(true);
    }

    /// The user answered the open confirmation. Questions that waited for it come next, then
    /// name clashes of the job list.
    pub(crate) fn answer(self: &Rc<Self>, accepted: bool) {
        self.answer_pending(accepted);
        if self.pending.borrow().is_none() {
            let next = self.asks.borrow_mut().pop_front();
            if let Some(next) = next {
                self.ask_with_extras(
                    next.question,
                    next.facts,
                    &next.warning,
                    next.extras,
                    next.pending,
                );
            }
        }
        self.job_conflict_next();
    }

    fn answer_pending(self: &Rc<Self>, accepted: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        ui.global::<Confirm>().set_open(false);
        let Some(pending) = self.pending.borrow_mut().take() else {
            return;
        };
        if !accepted {
            if let Pending::TrustKey(host, _) = &pending {
                // The key was not accepted: the terminal that waited for it is not opened.
                self.hosts.take_connect_after_trust(host);
            }
            return;
        }
        match pending {
            Pending::CloseSession(id) => {
                let index = self
                    .sessions
                    .borrow()
                    .iter()
                    .position(|pane| pane.id() == id);
                if let Some(index) = index {
                    self.close(index as i32);
                }
            }
            Pending::TrustKey(host, fingerprint) => self.trust_key(host, fingerprint),
            Pending::RunShell {
                route_id,
                serial,
                command,
            } => self.shell_run(route_id, serial, command),
            Pending::InstallApk {
                label,
                route_id,
                serial,
                local_path,
            } => self.job_start(
                label,
                jobs::JobSpec::InstallApk {
                    route_id,
                    serial,
                    local_path,
                },
            ),
            Pending::Uninstall {
                route_id,
                serial,
                package,
            } => self.uninstall(route_id, serial, package),
            Pending::ForgetDevice(route_id) => self.forget(route_id),
            Pending::DisconnectWifi(route_id) => self.disconnect_wifi(route_id),
            Pending::ReplaceFile(label, spec) => self.job_start(label, spec),
            Pending::CopyFiles(jobs) => {
                for (label, spec) in jobs {
                    self.job_start(label, spec);
                }
            }
            Pending::DeleteFiles {
                pane,
                side,
                source,
                dir,
                names,
            } => self.files_delete_run(pane, side, source, dir, names),
            Pending::DiscardHostForm(next) => self.host_form_discard(next),
            Pending::DiscardKeyForm(next) => self.keychain_discard(next),
            Pending::DeleteKey(id) => self.keychain_delete(id),
            Pending::RemoveHost(host_id) => self.host_remove(host_id),
            Pending::RemoveVpn {
                host_id,
                endpoint_id,
            } => self.paths_remove(host_id, endpoint_id),
            Pending::DeleteWorkspace(id) => self.workspace_delete(id),
            Pending::CloseWorkspacePanel { workspace, slot } => {
                self.workspace_clear(workspace, slot)
            }
            Pending::WorkspaceLayout { workspace, layout } => {
                self.workspace_set_layout(workspace, layout)
            }
            Pending::DeleteWorkflow(id) => self.workflow_delete(id),
            Pending::RunWorkflow(scope) => self.workflows_start(scope),
            Pending::RemoveWorkflowNode(id) => self.workflows_remove_start(id),
            Pending::GithubSignOut => self.workflows_account_sign_out(),
            // node actions
            Pending::NodeAction(node, action) => self.workflows_action_confirmed(node, action),
            Pending::DeleteMonitoringApp(id) => self.monitoring_delete_app_confirmed(id),
            Pending::RemoveMonitoringComponent(id) => {
                self.monitoring_remove_component_confirmed(id);
            }
            Pending::RemoveMonitoringConnection(id) => self.monitoring_conn_remove_confirmed(id),
            Pending::RemoveMonitoringRule(id) => self.monitoring_rule_remove_confirmed(id),
            Pending::RemoveMonitoringAgent(id) => self.monitoring_agent_remove_confirmed(id),
            Pending::ForgetMonitoringAgent(id) => self.monitoring_agent_forget_confirmed(id),
            Pending::MonitoringHub(ask) => self.monitoring_hub_confirmed(ask),
        }
    }
}
