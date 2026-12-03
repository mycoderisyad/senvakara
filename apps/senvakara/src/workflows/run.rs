//! Running the open workflow: the sudo password for this run (memory only, never saved), the
//! confirmation that names every machine and step, then a run tab like a recipe's.

use std::rc::Rc;

use senvakara_app::workflow::{plan, Binding, Plan};
use senvakara_app::{Secret, WorkflowRunRequest};
use slint::{Model, SharedString};

use super::notes;
use super::view::title_of;
use crate::inventory::fact;
use crate::run::{Job, RunPane};
use crate::{App, KeyValue, Pane, Pending, Question, TabInfo};

/// Steps listed one by one in the confirmation; more are counted.
const LISTED_STEPS: usize = 12;

/// What decides whether Run can be pressed.
struct RunFacts {
    problems: usize,
    /// Nodes with an imported script the user has not marked reviewed.
    unreviewed: usize,
    /// Steps of the plan; `None` when there is no plan.
    steps: Option<usize>,
    needs_root: bool,
    has_sudo: bool,
}

/// Why a run is refused, or "" when it can start. The first thing wrong is the one said.
fn run_reason(facts: &RunFacts) -> String {
    if facts.problems > 0 {
        return format!(
            "Fix {} before a run (listed in the inspector).",
            if facts.problems == 1 {
                "1 problem".to_string()
            } else {
                format!("{} problems", facts.problems)
            }
        );
    }
    // Imported scripts come before the plan: they must be read whatever the plan would do.
    if facts.unreviewed > 0 {
        return super::review::RUN_REASON.to_string();
    }
    match facts.steps {
        None => String::new(),
        Some(0) => "Add a step that runs on a host or device.".into(),
        Some(_) if facts.needs_root && !facts.has_sudo => {
            "Enter the sudo password in the workflow panel: some steps run as root.".into()
        }
        Some(_) => String::new(),
    }
}

impl App {
    /// The sudo password typed for the next run.
    pub(super) fn workflows_sudo(self: &Rc<Self>, text: &str) {
        *self.wf.sudo.borrow_mut() = (!text.is_empty()).then(|| Secret::new(text.to_string()));
        self.workflows_refresh(false);
    }

    /// The plan of the open graph, when it has no problems.
    pub(super) fn workflows_plan(&self) -> Option<Plan> {
        let open = self.wf.open.borrow();
        plan(&open.as_ref()?.graph, senvakara_app::catalog()).ok()
    }

    /// Why Run cannot be pressed, or "" when it can.
    pub(super) fn workflows_run_reason(&self, problems: usize) -> String {
        let unreviewed = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map_or(0, |o| super::review::unreviewed_nodes(&o.graph));
        let plan = self.workflows_plan();
        run_reason(&RunFacts {
            problems,
            unreviewed,
            // `None`: the plan could not be made, which the problems already explain.
            steps: plan.as_ref().map(|p| p.steps.len()),
            needs_root: plan.as_ref().is_some_and(Plan::needs_root),
            has_sudo: self.wf.sudo.borrow().is_some(),
        })
    }

    fn machine_name(&self, binding: &Binding) -> String {
        self.wf
            .machines
            .borrow()
            .of(binding)
            .map(|m| m.name)
            .unwrap_or_else(|| "a machine no longer in the inventory".into())
    }

    /// Run pressed: save, then ask with every machine and step named.
    pub(super) fn workflows_run_ask(self: &Rc<Self>) {
        let problems = self.wf.problems.borrow().len();
        if !self.workflows_run_reason(problems).is_empty() {
            return;
        }
        let Some(plan) = self.workflows_plan() else {
            return;
        };
        let (name, graph) = match self.wf.open.borrow().as_ref() {
            Some(o) => (o.name.clone(), o.graph.clone()),
            None => return,
        };
        let catalog = senvakara_app::catalog();
        let mut machines: Vec<String> = Vec::new();
        for step in &plan.steps {
            let m = self.machine_name(&step.target);
            if !machines.contains(&m) {
                machines.push(m);
            }
        }
        let mut facts: Vec<KeyValue> = vec![fact("Runs on", machines.join(", "), false)];
        for (i, step) in plan.steps.iter().take(LISTED_STEPS).enumerate() {
            let title = graph
                .node(&step.id)
                .map(|n| title_of(n, catalog))
                .unwrap_or_default();
            // A monitoring step only reads (WF-IMPL-10); a repository step only asks GitHub; a
            // deploy step adds a key to the repository first (WF-IMPL-15, WF-IMPL-16).
            let kind = notes::kind_of(catalog, &step.module, step.needs_root);
            facts.push(fact(
                &format!("Step {}", i + 1),
                notes::step_line(&title, &self.machine_name(&step.target), kind),
                false,
            ));
        }
        if plan.steps.len() > LISTED_STEPS {
            facts.push(fact(
                "More",
                format!("{} more steps", plan.steps.len() - LISTED_STEPS),
                false,
            ));
        }
        // A deploy adds a key to the repository on GitHub: named for every such step, listed
        // above or not, because it is a change outside this PC and the hosts.
        for step in &plan.steps {
            if notes::kind_of(catalog, &step.module, step.needs_root) != notes::Kind::Deploy {
                continue;
            }
            let title = graph
                .node(&step.id)
                .map(|n| title_of(n, catalog))
                .unwrap_or_default();
            let repo = step
                .source
                .as_deref()
                .and_then(|source| notes::repo_of(&graph, source));
            facts.push(fact(
                "GitHub",
                notes::deploy_key_line(&title, repo.as_deref()),
                false,
            ));
        }
        // A step whose service upstream was not running at its last check (WF-IMPL-09).
        let upstream = self.workflows_upstream(&graph);
        let ci = self.workflows_ci_words();
        for step in &plan.steps {
            let Some(issues) = upstream.get(&step.id) else {
                continue;
            };
            facts.push(fact(
                "Upstream",
                super::upstream::run_fact(&graph, catalog, &step.id, issues, &ci),
                false,
            ));
        }
        // Guarded steps (SSH, firewall) and a moving SSH port are named before the run (plan
        // WF §4): confirming the run is the confirmation that Hosts follows the new port.
        for step in &plan.steps {
            let Some(guard) = catalog
                .get(&step.module)
                .and_then(|m| m.manifest.guard.as_ref())
            else {
                continue;
            };
            let title = graph
                .node(&step.id)
                .map(|n| title_of(n, catalog))
                .unwrap_or_default();
            let machine = self.machine_name(&step.target);
            facts.push(fact(
                "Safety net",
                format!(
                    "{title}: {machine} undoes it by itself after {} s unless Senvakara signs in again",
                    guard.rollback_secs
                ),
                false,
            ));
            let new_port = guard
                .port_param
                .as_ref()
                .and_then(|p| step.params.get(p))
                .and_then(|v| match v {
                    senvakara_app::workflow::ParamValue::Int(n) => u16::try_from(*n).ok(),
                    _ => None,
                });
            let current = match &step.target {
                Binding::Host { host_id } => {
                    self.inv.host(host_id).and_then(|h| h.ssh).map(|s| s.port)
                }
                _ => None,
            };
            if let (Some(port), Some(current)) = (new_port, current) {
                if port != current {
                    facts.push(fact(
                        "SSH port",
                        format!("{machine} moves from port {current} to {port}; Hosts is updated once Senvakara signed in on {port}"),
                        false,
                    ));
                }
            }
        }
        let root = plan.steps.iter().filter(|s| s.needs_root).count();
        let warning = if root > 0 {
            format!("{root} step(s) run as root through sudo. Each script is shown in its node before you run it.")
        } else {
            String::new()
        };
        self.ask_with(
            Question {
                title: format!("Run {name}?"),
                body: "Your changes are saved first. Steps run one at a time in order; a failed step skips the steps that wait for it, and Stop ends the running script and everything it started.".into(),
                confirm: "Run workflow".into(),
                danger: false,
            },
            facts,
            &warning,
            Pending::RunWorkflow,
        );
    }

    /// The user confirmed: save, then open a run tab. The sudo password is handed to the run
    /// and forgotten here.
    pub(crate) fn workflows_start(self: &Rc<Self>) {
        // Asked again: nothing may have changed since the question, but a run never starts on
        // a reason that holds (imported scripts not reviewed, ADR-040).
        let problems = self.wf.problems.borrow().len();
        if !self.workflows_run_reason(problems).is_empty() {
            return;
        }
        let Some(plan) = self.workflows_plan() else {
            return;
        };
        let (id, name, graph) = match self.wf.open.borrow().as_ref() {
            Some(o) => (o.id.clone(), o.name.clone(), o.graph.clone()),
            None => return,
        };
        // The backend reads the workflow from the database: write it now.
        self.wf.save_timer.stop();
        if let Err(error) = self
            .backend
            .workflow_save(Some(id.clone()), name.clone(), &graph)
        {
            self.workflows_error(&crate::inventory::friendly(&error));
            return;
        }
        let mut serials = std::collections::HashMap::new();
        for step in &plan.steps {
            if let Binding::Device { route_id } = &step.target {
                if let Some(device) = self.inv.device(route_id) {
                    serials.insert(route_id.clone(), device.record.serial.clone());
                }
            }
        }
        let catalog = senvakara_app::catalog();
        let labels: Vec<String> = plan
            .steps
            .iter()
            .map(|s| {
                graph
                    .node(&s.id)
                    .map(|n| title_of(n, catalog))
                    .unwrap_or_default()
            })
            .collect();
        let mut machines: Vec<String> = Vec::new();
        for step in &plan.steps {
            let m = self.machine_name(&step.target);
            if !machines.contains(&m) {
                machines.push(m);
            }
        }
        let hue = plan
            .steps
            .first()
            .and_then(|s| self.wf.machines.borrow().of(&s.target))
            .map_or(0, |m| m.hue);
        let request = WorkflowRunRequest {
            workflow_id: id,
            sudo: self.wf.sudo.borrow_mut().take(),
            serials,
        };
        let tab = self.take_id();
        let title = format!("Run {name}");
        let pane = RunPane::start(
            tab,
            self.backend.clone(),
            title.clone(),
            machines.join(", "),
            hue,
            labels,
            Job::Workflow(request),
            crate::notifier(tab),
        );
        self.sessions.borrow_mut().push(Pane::Run(pane));
        self.tabs.push(TabInfo {
            id: tab,
            kind: "run".into(),
            title: title.into(),
            detail: SharedString::new(),
            hue,
            exited: false,
        });
        self.with_view(|v| v.set_sudo_text("".into()));
        self.workflows_refresh(false);
        self.select(self.tabs.row_count() as i32 - 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> RunFacts {
        RunFacts {
            problems: 0,
            unreviewed: 0,
            steps: Some(2),
            needs_root: false,
            has_sudo: false,
        }
    }

    #[test]
    fn a_workflow_that_is_ready_has_no_reason() {
        assert_eq!(run_reason(&ready()), "");
    }

    #[test]
    fn imported_scripts_must_be_reviewed_before_a_run() {
        let facts = RunFacts {
            unreviewed: 1,
            ..ready()
        };
        assert!(run_reason(&facts).starts_with("Review the custom scripts first"));
        // Not even a missing sudo password is asked for until they are read.
        let facts = RunFacts {
            needs_root: true,
            ..facts
        };
        assert!(run_reason(&facts).starts_with("Review the custom scripts first"));
    }

    #[test]
    fn problems_come_before_scripts_and_scripts_before_the_plan() {
        let facts = RunFacts {
            problems: 2,
            unreviewed: 1,
            steps: Some(0),
            ..ready()
        };
        assert!(run_reason(&facts).starts_with("Fix 2 problems"));
        let facts = RunFacts {
            problems: 1,
            ..ready()
        };
        assert!(run_reason(&facts).starts_with("Fix 1 problem before"));
        let facts = RunFacts {
            steps: Some(0),
            ..ready()
        };
        assert_eq!(
            run_reason(&facts),
            "Add a step that runs on a host or device."
        );
    }

    #[test]
    fn root_steps_need_the_sudo_password_and_no_plan_says_nothing() {
        let facts = RunFacts {
            needs_root: true,
            ..ready()
        };
        assert!(run_reason(&facts).starts_with("Enter the sudo password"));
        let facts = RunFacts {
            has_sudo: true,
            ..facts
        };
        assert_eq!(run_reason(&facts), "");
        let facts = RunFacts {
            steps: None,
            ..ready()
        };
        assert_eq!(run_reason(&facts), "");
    }
}
