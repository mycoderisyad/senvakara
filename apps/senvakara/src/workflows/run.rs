//! Whether the open workflow can run: the sudo password for the next run (memory only, never
//! saved), the plan, and why Run or Check only cannot be pressed. Starting a run is in
//! `launch.rs`, its confirmation in `consent.rs`.

use std::rc::Rc;

use senvakara_app::workflow::{plan, Binding, Plan};
use senvakara_app::Secret;

use crate::App;

/// What decides whether Run can be pressed.
struct RunFacts {
    problems: usize,
    /// Nodes with an imported script the user has not marked reviewed.
    unreviewed: usize,
    /// Steps of the plan; `None` when there is no plan.
    steps: Option<usize>,
    needs_root: bool,
    has_sudo: bool,
    /// A run of this workflow is going.
    active: bool,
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
        Some(_) if facts.active => {
            "A run of this workflow is going. Cancel it in the bar under the canvas, or wait for it to end.".into()
        }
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
        self.workflows_reason(problems, true)
    }

    /// Why Check only, a node run or a retry cannot start, or "" when it can. The sudo password
    /// is not asked for here: the preflight says whether these steps need it.
    pub(super) fn workflows_check_reason(&self, problems: usize) -> String {
        self.workflows_reason(problems, false)
    }

    fn workflows_reason(&self, problems: usize, full: bool) -> String {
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
            needs_root: full && plan.as_ref().is_some_and(Plan::needs_root),
            has_sudo: self.wf.sudo.borrow().is_some(),
            active: self.workflows_live_active(),
        })
    }

    pub(super) fn machine_name(&self, binding: &Binding) -> String {
        self.wf
            .machines
            .borrow()
            .of(binding)
            .map(|m| m.name)
            .unwrap_or_else(|| "a machine no longer in the inventory".into())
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
            active: false,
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
    fn a_workflow_runs_once_at_a_time() {
        let facts = RunFacts {
            active: true,
            needs_root: true,
            ..ready()
        };
        assert!(run_reason(&facts).starts_with("A run of this workflow is going."));
        // Problems still come first.
        let facts = RunFacts {
            problems: 1,
            ..facts
        };
        assert!(run_reason(&facts).starts_with("Fix 1 problem"));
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
