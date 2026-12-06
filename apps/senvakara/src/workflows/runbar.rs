//! Following a run on the canvas (WF-PROD-22): the step events a run tab collected reach the
//! live state of their workflow, only the cards of the steps that changed are redrawn, and the
//! run bar under the canvas says where the run stands with Cancel, Open log, Retry failed and
//! Run changes. Also opens a past run, or a step's log, in a run tab.

use std::rc::Rc;

use slint::Model;

use super::live::{bar, now_ms, run_shape, run_word_holds, status_line, RunLive, Sources};
use super::scope::{Mode, Scope};
use crate::run::{past_title, Header, LiveBatch, RunPane};
use crate::{App, Pane, TabInfo};

impl App {
    /// A run of the open workflow, or a preflight for one, is going.
    pub(super) fn workflows_live_active(&self) -> bool {
        let open = self.wf.open.borrow();
        let Some(o) = open.as_ref() else { return false };
        self.wf.live.borrow().get(&o.id).is_some_and(|l| l.active())
    }

    /// What a run tab collected since the last call. Many events arrive as one batch (the run
    /// tab's dirty flag), and only the cards whose step changed are rewritten.
    pub(crate) fn workflows_live(self: &Rc<Self>, batch: LiveBatch) {
        let now = now_ms();
        let (changed, was_active, is_active) = {
            let mut all = self.wf.live.borrow_mut();
            // A newer run of the workflow replaced this one.
            let Some(live) = all
                .get_mut(&batch.workflow_id)
                .filter(|l| l.tab == batch.tab)
            else {
                return;
            };
            let was_active = live.active();
            if let Some(run_id) = &batch.run_id {
                live.started(run_id);
            }
            for ordinal in &batch.logged {
                live.logged(*ordinal);
            }
            let mut changed: Vec<String> = Vec::new();
            for event in &batch.events {
                if let Some(node) = live.apply(event, now) {
                    if !changed.contains(&node) {
                        changed.push(node);
                    }
                }
            }
            if let Some(reason) = &batch.refused {
                live.refused(reason, now);
            }
            (changed, was_active, live.active())
        };
        let open = self.wf.open.borrow().as_ref().map(|o| o.id.clone());
        if open.as_deref() != Some(batch.workflow_id.as_str()) {
            return;
        }
        if batch.refused.is_some() {
            // Nothing ran: every card goes back to its own line.
            self.workflows_refresh(false);
        } else {
            self.workflows_live_rows(&changed);
            self.workflows_fill_bar();
        }
        if was_active != is_active {
            self.workflows_fill_run_buttons();
        }
        // node actions (ADR-038): the pills come back and a password sudo refused is asked again.
        if was_active && !is_active {
            self.workflows_live_ended(&batch.workflow_id);
        }
    }

    /// Rewrites the status line of the cards of `nodes`: the live word over the card's own.
    fn workflows_live_rows(&self, nodes: &[String]) {
        if nodes.is_empty() {
            return;
        }
        let selected = self.workflows_selected();
        let open = self.wf.open.borrow();
        let Some(o) = open.as_ref() else { return };
        let lives = self.wf.live.borrow();
        let live = lives.get(&o.id);
        let outdated =
            live.is_some_and(|l| l.mode == Mode::Check && l.outdated(&run_shape(&o.graph)));
        let base = self.wf.base.borrow();
        for id in nodes {
            let Some(index) = o.graph.nodes.iter().position(|n| &n.id == id) else {
                continue;
            };
            let Some(mut row) = self.wf.nodes.row_data(index) else {
                continue;
            };
            let own = base
                .get(id)
                .cloned()
                .unwrap_or_else(|| (row.tone.to_string(), row.state_text.to_string()));
            let sources = live
                .map(|l| self.workflows_run_sources(l, id, outdated))
                .unwrap_or_default();
            let (tone, text) = status_line(sources, own);
            if row.tone != tone.as_str() || row.state_text != text.as_str() {
                row.tone = tone.into();
                row.state_text = text.into();
                self.wf.nodes.set_row_data(index, row.clone());
                if *id == selected {
                    self.with_view(|v| v.set_sel(row));
                }
            }
        }
    }

    /// What the open workflow's latest run says of `node_id`, in its slot: the run while it
    /// goes (or until the node's state is read after it ended), or a dry run's verdict.
    pub(super) fn workflows_live_word(
        &self,
        graph: &senvakara_app::Workflow,
        id: &str,
        node_id: &str,
        shape: &mut Option<String>,
    ) -> Sources {
        let lives = self.wf.live.borrow();
        let Some(live) = lives.get(id) else {
            return Sources::default();
        };
        let outdated = live.mode == Mode::Check
            && live.outdated(shape.get_or_insert_with(|| run_shape(graph)));
        self.workflows_run_sources(live, node_id, outdated)
    }

    /// The slots `live` fills for `node_id` (see [`run_word_holds`]).
    fn workflows_run_sources(&self, live: &RunLive, node_id: &str, outdated: bool) -> Sources {
        let Some((tone, text)) = live.word(node_id, outdated) else {
            return Sources::default();
        };
        let line = Some((tone.to_string(), text));
        let dry = live.mode == Mode::Check;
        let state_ms = self.workflows_node_state(node_id).map(|(_, at)| at);
        if !run_word_holds(live.active(), dry, live.ended_at(), state_ms) {
            return Sources::default();
        }
        if dry {
            Sources {
                dry: line,
                ..Sources::default()
            }
        } else {
            Sources {
                live: line,
                ..Sources::default()
            }
        }
    }

    /// Shows the run bar of the open workflow's latest run, or hides it.
    pub(super) fn workflows_fill_bar(&self) {
        let shown = {
            let open = self.wf.open.borrow();
            let lives = self.wf.live.borrow();
            open.as_ref().and_then(|o| {
                let live = lives.get(&o.id).filter(|l| !l.hidden)?;
                let outdated = live.mode == Mode::Check && live.outdated(&run_shape(&o.graph));
                Some(bar(live, outdated))
            })
        };
        self.with_view(|v| {
            v.set_bar_shown(shown.is_some());
            let Some(b) = shown else { return };
            v.set_bar_mode(b.mode.into());
            v.set_bar_tone(b.tone.into());
            v.set_bar_state(b.state.into());
            v.set_bar_count(b.count.into());
            v.set_bar_summary(b.summary.into());
            v.set_bar_active(b.active);
            v.set_bar_cancelling(b.cancelling);
            v.set_bar_can_retry(b.retry);
            v.set_bar_can_run_changes(b.run_changes);
        });
    }

    /// Run, Check only and their reasons, with "Checking…" while a preflight runs, and why the
    /// selected frame cannot run now ("" when it can or no frame is selected).
    pub(super) fn workflows_fill_run_buttons(&self) {
        let problems = self.wf.problems.borrow().len();
        let run = self.workflows_run_reason(problems);
        let check = self.workflows_check_reason(problems);
        let checking = match self.wf.preflight.borrow().as_ref() {
            None => "",
            Some(Scope::Check) => "check",
            Some(_) => "run",
        };
        let frame = self.wf.selected.borrow().group().map(str::to_string);
        let frame_run = frame
            .and_then(|id| self.workflows_frame_run_block(&id))
            .unwrap_or_default();
        self.with_view(|v| {
            v.set_run_reason(run.into());
            v.set_check_reason(check.into());
            v.set_checking(checking.into());
            v.set_sel_frame_run_reason(frame_run.into());
        });
    }

    /// Cancel in the run bar: "Cancelling…" until the engine says the run ended.
    pub(super) fn workflows_bar_cancel(&self) {
        let tab = {
            let open = self.wf.open.borrow();
            let Some(o) = open.as_ref() else { return };
            let mut lives = self.wf.live.borrow_mut();
            let Some(live) = lives.get_mut(&o.id) else {
                return;
            };
            if !live.cancelling() {
                return;
            }
            live.tab
        };
        self.with_pane(tab, |pane, _| {
            if let Pane::Run(pane) = pane {
                pane.cancel();
            }
        });
        self.workflows_fill_bar();
        self.run_present_active();
    }

    /// Open log in the run bar: the run's tab, or the run read back when its tab was closed.
    pub(super) fn workflows_bar_open_log(self: &Rc<Self>) {
        let Some((tab, run_id)) = self.workflows_latest() else {
            return;
        };
        if !self.workflows_select_tab(tab) {
            if let Some(run_id) = run_id {
                self.workflows_open_past(&run_id, None);
            }
        }
    }

    /// Retry failed in the run bar.
    pub(super) fn workflows_bar_retry(self: &Rc<Self>) {
        if let Some((_, Some(run_id))) = self.workflows_latest() {
            self.workflows_launch(Scope::Retry(run_id));
        }
    }

    /// The run bar was closed; the cards keep the result.
    pub(super) fn workflows_bar_dismiss(&self) {
        let open = self.wf.open.borrow().as_ref().map(|o| o.id.clone());
        if let Some(id) = open {
            if let Some(live) = self.wf.live.borrow_mut().get_mut(&id) {
                // A run that is going keeps its bar: Cancel stays in reach.
                live.hidden = !live.active();
            }
        }
        self.workflows_fill_bar();
    }

    /// The tab and run id of the open workflow's latest run.
    fn workflows_latest(&self) -> Option<(i32, Option<String>)> {
        let open = self.wf.open.borrow();
        let lives = self.wf.live.borrow();
        let live = lives.get(&open.as_ref()?.id)?;
        Some((live.tab, live.run_id.clone()))
    }

    /// Puts tab `tab` on screen; false when it is closed.
    fn workflows_select_tab(self: &Rc<Self>, tab: i32) -> bool {
        let index = self.sessions.borrow().iter().position(|p| p.id() == tab);
        match index {
            Some(index) => {
                self.select(index as i32);
                true
            }
            None => false,
        }
    }

    /// The step of `node_id` in the latest run that wrote a log: (live tab if still open, run
    /// id, ordinal).
    pub(super) fn workflows_log_of(
        &self,
        node_id: &str,
    ) -> Option<(Option<i32>, Option<String>, usize)> {
        let open = self.wf.open.borrow();
        let id = &open.as_ref()?.id;
        if let Some(live) = self.wf.live.borrow().get(id) {
            if let Some((ordinal, step)) = live.step_of(node_id).filter(|(_, s)| s.covered) {
                return step
                    .logged
                    .then(|| (Some(live.tab), live.run_id.clone(), ordinal));
            }
        }
        let (run_id, ordinal) = self.wf.latest_logs.borrow().get(node_id).cloned()?;
        Some((None, Some(run_id), ordinal))
    }

    /// Show log on a node: the run tab at that step.
    pub(super) fn workflows_show_log(self: &Rc<Self>, node_id: &str) {
        let Some((tab, run_id, ordinal)) = self.workflows_log_of(node_id) else {
            return;
        };
        if let Some(tab) = tab.filter(|tab| self.workflows_select_tab(*tab)) {
            self.run_show_step(tab, Some(ordinal));
            return;
        }
        if let Some(run_id) = run_id {
            self.workflows_open_past(&run_id, Some(ordinal));
        }
    }

    /// A row of Recent runs was picked: that run in a tab, read-only when it is over.
    pub(super) fn workflows_open_run(self: &Rc<Self>, index: i32) {
        let run_id = self
            .wf
            .run_ids
            .borrow()
            .get(usize::try_from(index).unwrap_or(usize::MAX))
            .cloned();
        if let Some(run_id) = run_id {
            self.workflows_open_past(&run_id, None);
        }
    }

    /// Opens run `run_id` in a tab: the tab that already shows it, else the run read back from
    /// the history. `focus` picks the step whose log is shown; by default the first failed one.
    fn workflows_open_past(self: &Rc<Self>, run_id: &str, focus: Option<usize>) {
        let open_tab = self.sessions.borrow().iter().find_map(|p| match p {
            Pane::Run(pane) if pane.run_id().as_deref() == Some(run_id) => Some(pane.id),
            _ => None,
        });
        if let Some(tab) = open_tab {
            self.workflows_select_tab(tab);
            if focus.is_some() {
                self.run_show_step(tab, focus);
            }
            return;
        }
        let detail = match self.backend.workflow_run_detail(run_id) {
            Ok(detail) => detail,
            Err(error) => {
                self.workflows_error(&crate::inventory::friendly(&error));
                return;
            }
        };
        let focus = focus.or_else(|| {
            let failed = detail.steps.iter().position(|s| s.status == "failed");
            failed.or_else(|| {
                detail
                    .steps
                    .iter()
                    .position(|s| s.log_bytes.unwrap_or(0) > 0)
            })
        });
        let name = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| o.name.clone())
            .unwrap_or_default();
        let title = past_title(&detail.run);
        let tab = self.take_id();
        let header = Header {
            title: title.clone(),
            target: name,
            hue: 0,
        };
        let pane = RunPane::past(tab, self.backend.clone(), header, &detail);
        self.sessions.borrow_mut().push(Pane::Run(pane));
        self.tabs.push(TabInfo {
            id: tab,
            kind: "run".into(),
            title: title.into(),
            detail: Default::default(),
            hue: 0,
            exited: true,
        });
        self.select(self.tabs.row_count() as i32 - 1);
        if focus.is_some() {
            self.run_show_step(tab, focus);
        }
    }
}
