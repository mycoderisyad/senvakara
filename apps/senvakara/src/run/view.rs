//! Drawing a run tab and its buttons: Cancel, picking a step, Load more, and Retry failed or
//! Run from here on a failed step, which go through Workflows like the same buttons there.

use std::rc::Rc;

use slint::{ComponentHandle, Model};

use super::{past, RunPane};
use crate::{App, Run};

impl App {
    pub fn init_run(self: &Rc<Self>, ui: &crate::MainWindow) {
        let run = ui.global::<Run>();
        run.on_cancel({
            let app = self.clone();
            move || {
                app.with_active_run(|pane| pane.cancel());
                app.run_present_active();
            }
        });
        run.on_focus_step({
            let app = self.clone();
            move |ordinal| app.run_focus(usize::try_from(ordinal).ok())
        });
        run.on_load_more({
            let app = self.clone();
            move || app.run_load_more()
        });
        run.on_retry_failed({
            let app = self.clone();
            move || app.run_again(None)
        });
        run.on_run_from({
            let app = self.clone();
            move |ordinal| app.run_again(usize::try_from(ordinal).ok())
        });
    }

    /// Runs `f` on the run tab on screen, if a run tab is on screen.
    pub(crate) fn with_active_run<T>(&self, f: impl FnOnce(&RunPane) -> T) -> Option<T> {
        let index = usize::try_from(self.active.get()).ok()?;
        match self.sessions.borrow().get(index) {
            Some(crate::Pane::Run(pane)) => Some(f(pane)),
            _ => None,
        }
    }

    /// Draws the run tab on screen again.
    pub(crate) fn run_present_active(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.with_active_run(|pane| self.present_run(&ui, pane, false));
    }

    /// "Retry failed" (`None`) or "Run from here" on a step of the run tab on screen: the same
    /// preflight and confirmation as in Workflows.
    fn run_again(self: &Rc<Self>, from: Option<usize>) {
        let asked = self.with_active_run(|pane| {
            let workflow = pane.workflow_id()?.to_string();
            match from {
                None => Some((workflow, None, pane.run_id()?)),
                Some(ordinal) => Some((
                    workflow,
                    Some(pane.node_of(ordinal)?.to_string()),
                    String::new(),
                )),
            }
        });
        if let Some(Some((workflow, node, run_id))) = asked {
            self.workflows_run_again(&workflow, node, run_id);
        }
    }

    /// Draw the run tab on screen.
    pub fn present_run(&self, ui: &crate::MainWindow, pane: &RunPane, switched: bool) {
        let view = ui.global::<Run>();
        if switched {
            view.set_title(pane.title.as_str().into());
            view.set_target(pane.target.as_str().into());
            view.set_hue(pane.hue);
            view.set_steps(pane.steps.clone().into());
            view.set_log(pane.log.model().into());
        }
        view.set_past(pane.past.is_some());
        view.set_max_chars(pane.log.max_chars() as i32);
        view.set_focus(pane.log.focus().map_or(-1, |f| f as i32));
        view.set_log_label(self.run_log_label(pane).into());
        view.set_more(pane.past.as_ref().is_some_and(past::Past::more));
        view.set_loading(pane.past.as_ref().is_some_and(past::Past::loading));
        view.set_actions(pane.offers_retry());
        let done = pane.done.borrow();
        let (tone, word, kind, text) = match &*done {
            None if pane.cancelling.get() => ("busy", "Cancelling", "", String::new()),
            None if pane.run_id.borrow().is_none() => ("busy", "Starting", "", String::new()),
            None => ("busy", "Running", "", String::new()),
            Some((status, message)) => match status.as_str() {
                "succeeded" => ("live", "Succeeded", "success", message.clone()),
                "cancelled" => (
                    "idle",
                    "Cancelled",
                    "warning",
                    if message.is_empty() {
                        "The run was cancelled.".to_string()
                    } else {
                        format!("The run was cancelled. {message}")
                    },
                ),
                _ => ("attention", "Failed", "danger", message.clone()),
            },
        };
        view.set_tone(tone.into());
        view.set_state_text(word.into());
        view.set_done_kind(kind.into());
        view.set_done_text(text.into());
        view.set_cancel_reason(
            if done.is_some() {
                "The run has ended."
            } else if pane.cancelling.get() {
                "The run stops at the next point where it can."
            } else if pane.run_id.borrow().is_none() {
                "The run is starting."
            } else {
                ""
            }
            .into(),
        );
        // Scrolls the log to its end; also when the tab comes back on screen.
        view.set_revision(pane.log.revision().wrapping_add(switched as i32));
    }

    /// "Every step" or "Step 3, Install Docker": whose lines the log shows.
    fn run_log_label(&self, pane: &RunPane) -> String {
        match pane.log.focus() {
            None if pane.past.is_some() => "Choose a step to read its log.".into(),
            None => "Every step".into(),
            Some(ordinal) => {
                let label = pane
                    .steps
                    .row_data(ordinal)
                    .map(|s| s.label.to_string())
                    .unwrap_or_default();
                format!("Step {}, {label}", ordinal + 1)
            }
        }
    }
}
