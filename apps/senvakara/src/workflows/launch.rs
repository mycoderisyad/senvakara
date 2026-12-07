//! Starting a run of the open workflow in any mode (WF-PROD-21, WF-PROD-23): Run, Check only, a
//! node run, Run from here, a frame or selection run (or only its checks) and Retry failed all
//! take the same path. The workflow is saved, the
//! preflight runs off the UI thread while the button reads "Checking…", blockers go to the
//! inspector's "Before this can run" panel, and otherwise the confirmation asks. A root step on
//! a host whose sudo password the backend does not remember asks for it first (`sudo.rs`,
//! ADR-037), and a password the preflight finds refused asks again. Once accepted
//! the run starts with typed events; its tab is opened beside the others, but the canvas stays
//! in front and follows the run on the cards and in the run bar.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use senvakara_app::workflow::{Binding, Level, PreflightReport};
use senvakara_app::{CmdResult, PreflightRequest, RunRequest};
use slint::SharedString;

use super::live::{now_ms, run_shape, RunLive};
use super::preflight::{check_rows, CheckRow};
use super::scope::{Part, Scope};
use super::sudo::{After, REFUSED};
use super::view::title_of;
use crate::run::{Header, Job, RunPane};
use crate::{App, Pane, TabInfo, WfCheck};

/// The hosts the preflight found without a sudo password or with one sudo refused, in report
/// order, and whether any was refused.
fn sudo_blockers(report: &PreflightReport) -> (Vec<String>, bool) {
    let mut hosts: Vec<String> = Vec::new();
    let mut refused = false;
    for item in &report.items {
        if item.level != Level::Blocker || !matches!(item.code, "sudo_password" | "sudo_rejected") {
            continue;
        }
        refused |= item.code == "sudo_rejected";
        if let Some(host) = &item.host_id {
            if !hosts.contains(host) {
                hosts.push(host.clone());
            }
        }
    }
    (hosts, refused)
}

impl App {
    /// A run in `scope` was asked for: save, check the hosts off the UI thread, then ask.
    pub(super) fn workflows_launch(self: &Rc<Self>, scope: Scope) {
        if self.wf.open.borrow().is_none() || self.wf.preflight.borrow().is_some() {
            return;
        }
        let problems = self.wf.problems.borrow().len();
        let reason = match scope {
            Scope::Full => self.workflows_run_reason(problems),
            _ => self.workflows_check_reason(problems),
        };
        if !reason.is_empty() {
            self.workflows_error(&reason);
            return;
        }
        if let Some(node) = scope.node() {
            let step = self
                .workflows_plan()
                .is_some_and(|p| p.steps.iter().any(|s| s.id == node));
            if !step {
                self.workflows_error(super::menu::NOT_A_STEP);
                return;
            }
        }
        if let Scope::Steps { part, nodes, .. } = &scope {
            let step = self
                .workflows_plan()
                .is_some_and(|p| p.steps.iter().any(|s| nodes.contains(&s.id)));
            if !step {
                self.workflows_error(match part {
                    Part::Node => super::menu::NOT_A_STEP,
                    Part::Frame(_) => super::menu::NO_FRAME_STEP,
                    Part::Selection => super::menu::NO_SELECTED_STEP,
                });
                return;
            }
        }
        // Root steps on hosts with no remembered sudo password ask for it first (ADR-037); a
        // check only asks when its preflight says it needs one.
        if !scope.dry() {
            let hosts = self.workflows_root_hosts(&scope);
            if self.workflows_sudo_ask(After::Launch(scope.clone()), &hosts, "") {
                return;
            }
        }
        let Some(id) = self.workflows_save_for_run() else {
            return;
        };
        *self.wf.preflight.borrow_mut() = Some(scope.clone());
        self.workflows_error("");
        self.workflows_fill_run_buttons();
        let request = PreflightRequest {
            workflow_id: id.clone(),
            mode: scope.request(),
            sudo: None,
            // Checked by the preflight and remembered by the backend once sudo accepted them.
            sudo_by_host: self.workflows_sudo_take_all(),
        };
        let backend = self.backend.clone();
        self.run(
            async move { backend.workflow_preflight(request).await },
            move |app, result| app.workflows_preflight_done(&id, scope, result),
        );
    }

    /// "Retry failed" or "Run from here" in a run tab: the run's workflow is opened in the
    /// Workflows section if it is not, then the run goes the same way as from the canvas.
    pub(crate) fn workflows_run_again(
        self: &Rc<Self>,
        workflow_id: &str,
        node: Option<String>,
        run_id: String,
    ) {
        let open = |app: &App| app.wf.open.borrow().as_ref().map(|o| o.id.clone());
        if open(self).as_deref() != Some(workflow_id) {
            self.workflows_reload(Some(workflow_id.to_string()));
            if open(self).as_deref() != Some(workflow_id) {
                return;
            }
        }
        self.workflows_launch(match node {
            Some(node) => Scope::FromHere(node),
            None => Scope::Retry(run_id),
        });
    }

    /// Writes the open workflow now, because the backend reads it from the database; returns
    /// its id, or `None` after saying why it could not be written.
    pub(super) fn workflows_save_for_run(self: &Rc<Self>) -> Option<String> {
        let (id, name, graph) = self.workflows_snapshot()?;
        self.wf.save_timer.stop();
        if let Err(error) = self.backend.workflow_save(Some(id.clone()), name, &graph) {
            self.workflows_error(&crate::inventory::friendly(&error));
            return None;
        }
        Some(id)
    }

    fn workflows_preflight_done(
        self: &Rc<Self>,
        id: &str,
        scope: Scope,
        result: CmdResult<PreflightReport>,
    ) {
        self.wf.preflight.take();
        self.workflows_fill_run_buttons();
        // Another workflow was opened meanwhile: this answer is about nothing on screen.
        if self.wf.open.borrow().as_ref().map(|o| o.id.as_str()) != Some(id) {
            return;
        }
        let report = match result {
            Ok(report) => report,
            Err(error) => {
                self.workflows_error(&crate::inventory::friendly(&error));
                return;
            }
        };
        let rows = self.workflows_check_rows(&report);
        let (blockers, rest): (Vec<CheckRow>, Vec<CheckRow>) =
            rows.into_iter().partition(|r| r.level == Level::Blocker);
        if !report.can_run || !blockers.is_empty() {
            // Only sudo stops it: the prompt asks again for those hosts, then the run goes on.
            let (hosts, refused) = sudo_blockers(&report);
            if !hosts.is_empty() && blockers.iter().all(|r| r.sudo) {
                self.workflows_show_blockers(&[]);
                self.workflows_error("");
                let error = if refused { REFUSED } else { "" };
                if self.workflows_sudo_ask(After::Launch(scope.clone()), &hosts, error) {
                    return;
                }
            }
            self.workflows_show_blockers(&blockers);
            self.workflows_error(
                "This run cannot start yet. What stops it is listed under Before this can run in the settings panel.",
            );
            return;
        }
        self.workflows_show_blockers(&[]);
        self.workflows_confirm(scope, rest);
    }

    /// The preflight's findings worded with host and node names.
    fn workflows_check_rows(&self, report: &PreflightReport) -> Vec<CheckRow> {
        let catalog = senvakara_app::catalog();
        let open = self.wf.open.borrow();
        let graph = open.as_ref().map(|o| &o.graph);
        check_rows(
            &report.items,
            |host| self.inv.host(host).map(|h| h.display_name),
            |node| graph?.node(node).map(|n| title_of(n, catalog)),
        )
    }

    /// Fills the "Before this can run" panel; with blockers the workflow's own panel is shown,
    /// where it sits.
    fn workflows_show_blockers(self: &Rc<Self>, rows: &[CheckRow]) {
        let items: Vec<WfCheck> = rows
            .iter()
            .map(|r| WfCheck {
                tone: r.tone.into(),
                word: r.word.into(),
                place: r.place.as_str().into(),
                text: r.text.as_str().into(),
                node: r.node_id.as_str().into(),
            })
            .collect();
        let any = !items.is_empty();
        self.wf.blockers.set_vec(items);
        if !any {
            return;
        }
        // A run tab asked (Retry failed): the panel is in Workflows.
        if self.active.get() >= 0 {
            self.go_to_section("workflows");
        }
        self.with_view(|v| v.set_inspector_shown(true));
        self.workflows_select("");
    }

    /// The SSH hosts where a step `scope` covers runs as root, in run order.
    fn workflows_root_hosts(&self, scope: &Scope) -> Vec<String> {
        let Some(plan) = self.workflows_plan() else {
            return Vec::new();
        };
        let covered = scope.covered(&plan, self.workflows_retry_sets(scope));
        plan.steps
            .iter()
            .zip(covered)
            .filter(|(step, on)| *on && step.needs_root)
            .filter_map(|(step, _)| match &step.target {
                Binding::Host { host_id } => Some(host_id.clone()),
                _ => None,
            })
            .collect()
    }

    /// The node ids that failed and that succeeded in the run `scope` retries.
    pub(super) fn workflows_retry_sets(
        &self,
        scope: &Scope,
    ) -> (BTreeSet<String>, BTreeSet<String>) {
        let Scope::Retry(run_id) = scope else {
            return Default::default();
        };
        let Ok(detail) = self.backend.workflow_run_detail(run_id) else {
            return Default::default();
        };
        let ids = |status: &str| {
            detail
                .steps
                .iter()
                .filter(|s| s.status == status)
                .filter_map(|s| s.node_id.clone())
                .collect()
        };
        (ids("failed"), ids("succeeded"))
    }

    /// The user confirmed: the run starts with typed events and its tab opens beside the
    /// others, without taking the screen. The sudo password is handed to the run and forgotten
    /// here.
    pub(crate) fn workflows_start(self: &Rc<Self>, scope: Scope) {
        // Asked again: nothing may have changed since the question, but a run never starts on
        // a reason that holds (imported scripts not reviewed, ADR-040).
        let problems = self.wf.problems.borrow().len();
        let reason = match scope {
            Scope::Full => self.workflows_run_reason(problems),
            _ => self.workflows_check_reason(problems),
        };
        if !reason.is_empty() {
            self.workflows_error(&reason);
            return;
        }
        let Some(plan) = self.workflows_plan() else {
            return;
        };
        let Some(id) = self.workflows_save_for_run() else {
            return;
        };
        let (name, graph) = match self.wf.open.borrow().as_ref() {
            Some(o) => (o.name.clone(), o.graph.clone()),
            None => return,
        };
        let catalog = senvakara_app::catalog();
        let title = |node: &str| {
            graph
                .node(node)
                .map(|n| title_of(n, catalog))
                .unwrap_or_default()
        };
        let mut serials = HashMap::new();
        for step in &plan.steps {
            if let Binding::Device { route_id } = &step.target {
                if let Some(device) = self.inv.device(route_id) {
                    serials.insert(route_id.clone(), device.record.serial.clone());
                }
            }
        }
        let covered = scope.covered(&plan, self.workflows_retry_sets(&scope));
        let mut machines: Vec<String> = Vec::new();
        for (step, _) in plan.steps.iter().zip(&covered).filter(|(_, on)| **on) {
            let m = self.machine_name(&step.target);
            if !machines.contains(&m) {
                machines.push(m);
            }
        }
        let hue = plan
            .steps
            .iter()
            .zip(&covered)
            .find(|(_, on)| **on)
            .and_then(|(s, _)| self.wf.machines.borrow().of(&s.target))
            .map_or(0, |m| m.hue);
        let node = scope.node().map(&title).unwrap_or_default();
        let tab_title = match &scope {
            Scope::Full => format!("Run {name}"),
            Scope::Check => format!("Check {name}"),
            Scope::Only(_) => format!("Run {node}"),
            Scope::FromHere(_) => format!("Run {name} from {node}"),
            Scope::Steps { part, dry, .. } => {
                let verb = if *dry { "Check" } else { "Run" };
                match part {
                    Part::Node => format!("{verb} {node}"),
                    Part::Frame(title) => format!("{verb} frame {title}"),
                    Part::Selection => match covered.iter().filter(|on| **on).count() {
                        1 => format!("{verb} 1 selected node"),
                        n => format!("{verb} {n} selected nodes"),
                    },
                }
            }
            Scope::Retry(_) => format!("Retry {name}"),
        };
        let request = RunRequest {
            workflow_id: id.clone(),
            mode: scope.request(),
            sudo: None,
            // Usually empty: the preflight handed the typed passwords to the backend's cache.
            sudo_by_host: self.workflows_sudo_take_all(),
            serials,
            max_parallel_hosts: None,
        };
        let steps: Vec<(String, String)> = plan
            .steps
            .iter()
            .map(|s| (title(&s.id), s.id.clone()))
            .collect();
        let tab = self.take_id();
        let header = Header {
            title: tab_title.clone(),
            target: machines.join(", "),
            hue,
        };
        let pane = RunPane::start(
            tab,
            self.backend.clone(),
            header,
            steps,
            Job::Execute(request),
            crate::notifier(tab),
        );
        self.sessions.borrow_mut().push(Pane::Run(pane));
        self.tabs.push(TabInfo {
            id: tab,
            kind: "run".into(),
            title: tab_title.into(),
            detail: SharedString::new(),
            hue,
            exited: false,
        });
        let live = RunLive::new(
            scope.mode(),
            tab,
            plan.steps
                .iter()
                .zip(covered)
                .map(|(s, on)| (s.id.clone(), on))
                .collect(),
            run_shape(&graph),
            now_ms(),
        );
        self.wf.live.borrow_mut().insert(id, live);
        // The canvas stays in front: the cards and the run bar follow the run.
        self.workflows_refresh(false);
    }
}
