//! Loading, picking, creating, renaming and deleting workflows, and saving the open one a
//! moment after each change (on the backend runtime, so typing never waits for the disk).

use std::rc::Rc;
use std::time::Duration;

use senvakara_app::workflow::{History, Viewport};
use senvakara_app::Workflow;
use slint::{Model, SharedString};

use super::geometry::View;
use super::savestate::SaveState;
use super::scope::Mode;
use super::view::{Machine, Machines};
use super::Open;
use crate::run::{duration_text, friendly_raw, run_state, when_text};
use crate::{App, Pending, Question, WfRun};

/// How long after the last change the workflow is written.
const SAVE_DELAY: Duration = Duration::from_millis(500);
/// Past runs listed in the workflow panel.
const RECENT_RUNS: usize = 5;
/// Runs read to find the last one that was not a dry run.
const HISTORY_RUNS: usize = 20;

impl App {
    /// Reads the saved workflows and opens `keep` (an id), else the one already open, else the
    /// first. Unsaved changes of the open workflow are written first.
    pub(super) fn workflows_reload(self: &Rc<Self>, keep: Option<String>) {
        self.workflows_flush();
        self.workflows_read_machines();
        let list = match self.backend.workflows_list() {
            Ok(list) => list,
            Err(error) => {
                self.workflows_error(&crate::inventory::friendly(&error));
                return;
            }
        };
        let want = keep.or_else(|| self.wf.open.borrow().as_ref().map(|o| o.id.clone()));
        *self.wf.list.borrow_mut() = list
            .iter()
            .map(|w| (w.id.clone(), w.name.clone()))
            .collect();
        self.wf.names.set_vec(
            list.iter()
                .map(|w| SharedString::from(w.name.as_str()))
                .collect::<Vec<_>>(),
        );
        let pick = want
            .and_then(|id| list.iter().find(|w| w.id == id))
            .or(list.first());
        let was = self.wf.open.borrow().as_ref().map(|o| o.id.clone());
        let other = pick.map(|w| &w.id) != was.as_ref();
        if other {
            self.wf.selected.borrow_mut().clear();
            self.wf.drag.take();
            self.wf.script.set(0);
            self.wf.health.borrow_mut().clear();
            self.workflows_states_clear();
            self.workflows_health_changed();
            self.workflows_repo_clear();
            self.workflows_account_leave();
            self.workflows_watch_off();
            // What an import or an export said belongs to the workflow it was about.
            self.workflows_manage_forget();
            // So does what stopped its last run.
            self.wf.blockers.set_vec(Vec::new());
        }
        *self.wf.open.borrow_mut() = pick.map(|w| {
            let v = w.graph.viewport;
            self.wf.view.set(View {
                pan_x: v.x,
                pan_y: v.y,
                zoom: v.zoom.clamp(0.5, 2.0),
            });
            self.workflows_set_save(&SaveState::Saved);
            Open {
                id: w.id.clone(),
                name: w.name.clone(),
                graph: w.graph.clone(),
            }
        });
        self.workflows_history_load(other);
        // History first: the cards show how their steps went in the last run.
        self.workflows_runs_reload();
        self.workflows_postures_load();
        // The cached system of each SSH host: card lines, variants and the palette (ADR-035).
        self.workflows_facts_load();
        self.workflows_palette();
        self.workflows_refresh(true);
        self.workflows_postures_auto(false);
        self.workflows_health_auto(false);
        // GitHub repository nodes not asked yet; a run that ended off screen asks them all.
        self.workflows_repo_auto(self.wf.repo_later.take());
    }

    /// The latest runs of the open workflow, for the workflow panel, and what the cards say
    /// about the last real run. Called on open and whenever a run tab ends.
    pub(crate) fn workflows_runs_reload(&self) {
        let Some(id) = self.wf.open.borrow().as_ref().map(|o| o.id.clone()) else {
            self.wf.runs.set_vec(Vec::new());
            self.wf.run_ids.borrow_mut().clear();
            self.wf.last_run.borrow_mut().clear();
            self.wf.latest_logs.borrow_mut().clear();
            return;
        };
        let runs = self
            .backend
            .workflow_runs(&id, HISTORY_RUNS)
            .unwrap_or_default();
        // A dry run (whole or partial) changes nothing: the cards name the last run that could
        // have.
        let last = runs
            .iter()
            .find(|r| !matches!(r.mode.as_str(), "dry_run" | "dry_steps"))
            .and_then(|r| self.backend.workflow_run_detail(&r.id).ok());
        *self.wf.last_run.borrow_mut() = last
            .iter()
            .flat_map(|d| &d.steps)
            .filter_map(|s| Some((s.node_id.clone()?, (s.status.clone(), s.changed))))
            .collect();
        // "Show log" reads the newest run's step logs.
        let newest = match (runs.first(), &last) {
            (Some(first), Some(detail)) if detail.run.id == first.id => last.clone(),
            (Some(first), _) => self.backend.workflow_run_detail(&first.id).ok(),
            (None, _) => None,
        };
        *self.wf.latest_logs.borrow_mut() = newest
            .iter()
            .flat_map(|d| d.steps.iter().map(move |s| (d.run.id.clone(), s)))
            .filter(|(_, s)| s.log_bytes.unwrap_or(0) > 0)
            .filter_map(|(run, s)| Some((s.node_id.clone()?, (run, s.ordinal))))
            .collect();
        let shown: Vec<_> = runs.iter().take(RECENT_RUNS).collect();
        let rows: Vec<WfRun> = shown
            .iter()
            .map(|r| {
                let (tone, word) = run_state(&r.status);
                WfRun {
                    when: when_text(&r.created_at).into(),
                    tone: tone.into(),
                    state_text: word.into(),
                    result: friendly_raw(r.message.as_deref().unwrap_or_default()).into(),
                    mode: Mode::of_stored(&r.mode).into(),
                    duration: r
                        .seconds
                        .filter(|_| r.status != "running")
                        .map(|s| duration_text(s.saturating_mul(1000)))
                        .unwrap_or_default()
                        .into(),
                }
            })
            .collect();
        *self.wf.run_ids.borrow_mut() = shown.iter().map(|r| r.id.clone()).collect();
        self.wf.runs.set_vec(rows);
    }

    /// A run tab ended: new history, and the cards show how their steps went.
    pub(crate) fn workflows_run_ended(self: &Rc<Self>) {
        // A run may have moved a host's SSH port in Hosts (plan WF §4).
        self.reload();
        self.workflows_runs_reload();
        self.workflows_refresh(false);
        // A run may have changed what the posture check sees.
        self.workflows_postures_auto(true);
        self.workflows_health_auto(true);
        self.workflows_repo_after_run();
        // The values the nodes printed in that run (WF-PROD-34).
        self.workflows_outputs_after_run();
    }

    /// Hosts or phones changed in the inventory: names and states on the cards follow.
    pub(crate) fn workflows_inventory_changed(self: &Rc<Self>) {
        if self.wf.open.borrow().is_none() {
            return;
        }
        self.workflows_read_machines();
        self.workflows_refresh(false);
    }

    /// Hosts and devices from the inventory, for anchor names, colours and state.
    fn workflows_read_machines(&self) {
        let mut machines = Machines::default();
        for host in self.inv.hosts() {
            if host.is_local || host.ssh.is_none() {
                continue;
            }
            let state = if host.connected {
                "Connected"
            } else if host.reconnecting.is_some() {
                "Reconnecting"
            } else {
                "Not connected"
            };
            machines.hosts.insert(
                host.id.clone(),
                Machine {
                    name: host.display_name.clone(),
                    hue: self.inv.hue(&host.id),
                    reachable: host.connected,
                    state: state.into(),
                },
            );
        }
        for device in self.inv.devices() {
            let r = &device.record;
            let available = r.state == "available";
            let state = match r.state.as_str() {
                "available" => "Available",
                "unauthorized" => "Not authorized",
                "offline" => "Offline",
                _ => "Not connected",
            };
            machines.devices.insert(
                r.route_id.clone(),
                Machine {
                    name: format!("{} on {}", r.display_name, r.host_name),
                    hue: self.inv.hue(&r.host_id),
                    reachable: available,
                    state: state.into(),
                },
            );
        }
        *self.wf.machines.borrow_mut() = machines;
    }

    pub(super) fn workflows_pick(self: &Rc<Self>, index: i32) {
        let id = self
            .wf
            .list
            .borrow()
            .get(index.max(0) as usize)
            .map(|(id, _)| id.clone());
        if id.is_some() {
            self.workflows_reload(id);
        }
    }

    pub(super) fn workflows_create(self: &Rc<Self>) {
        self.workflows_flush();
        let taken: Vec<String> = self
            .wf
            .list
            .borrow()
            .iter()
            .map(|(_, n)| n.clone())
            .collect();
        let name = (1..)
            .map(|i| {
                if i == 1 {
                    "New workflow".to_string()
                } else {
                    format!("New workflow {i}")
                }
            })
            .find(|n| !taken.contains(n))
            .expect("a free name");
        match self.backend.workflow_save(None, name, &Workflow::default()) {
            Ok(saved) => self.workflows_reload(Some(saved.id)),
            Err(error) => self.workflows_error(&crate::inventory::friendly(&error)),
        }
    }

    pub(super) fn workflows_rename(self: &Rc<Self>, name: &str) {
        let Some(id) = self.wf.open.borrow().as_ref().map(|o| o.id.clone()) else {
            return;
        };
        if name.trim().is_empty() {
            self.with_view(|w| {
                w.set_save_state("A workflow needs a name; the old one is kept.".into())
            });
            return;
        }
        if let Some(open) = self.wf.open.borrow_mut().as_mut() {
            open.name = name.trim().to_string();
        }
        if let Some(entry) = self.wf.list.borrow_mut().iter_mut().find(|(i, _)| *i == id) {
            entry.1 = name.trim().to_string();
        }
        let index = self.wf.list.borrow().iter().position(|(i, _)| *i == id);
        if let Some(i) = index {
            self.wf.names.set_row_data(i, name.trim().into());
        }
        self.workflows_schedule_save();
    }

    pub(super) fn workflows_remove_ask(self: &Rc<Self>) {
        let Some((id, name)) = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| (o.id.clone(), o.name.clone()))
        else {
            return;
        };
        self.ask(
            Question {
                title: "Delete this workflow?".into(),
                body: format!(
                    "\"{name}\" and its nodes, settings and edited scripts are deleted from this PC. Past runs stay in the history. Nothing on your hosts or devices changes."
                ),
                confirm: "Delete workflow".into(),
                danger: true,
            },
            Pending::DeleteWorkflow(id),
        );
    }

    /// The user confirmed: delete the workflow and open the next one.
    pub(crate) fn workflow_delete(self: &Rc<Self>, id: String) {
        self.wf.save_timer.stop();
        if let Err(error) = self.backend.workflow_delete(&id) {
            self.workflows_error(&crate::inventory::friendly(&error));
            return;
        }
        *self.wf.open.borrow_mut() = None;
        self.workflows_reload(None);
    }

    /// Changes the permissions of the open workflow.
    pub(super) fn workflows_set_permission(self: &Rc<Self>, which: &str, on: bool) {
        self.workflows_edit(|wf| {
            let p = &mut wf.permissions;
            match which {
                "root" => p.root = on,
                "shell" => p.shell = on,
                "install" => p.install = on,
                "network" => p.network = on,
                _ => {}
            }
        });
        self.workflows_refresh(true);
    }

    /// Applies `change` to the open graph as one undo step and saves it soon.
    pub(super) fn workflows_edit(self: &Rc<Self>, change: impl FnOnce(&mut Workflow)) {
        self.workflows_edit_as(None, change);
    }

    /// The one way the open graph changes (WF-PROD-15): applies `change`, records it for Undo
    /// and saves it soon. Edits with the same `key` right after each other undo as one step:
    /// typing in one field, consecutive nudges of the same cards.
    pub(super) fn workflows_edit_as(
        self: &Rc<Self>,
        key: Option<&str>,
        change: impl FnOnce(&mut Workflow),
    ) {
        {
            let mut open = self.wf.open.borrow_mut();
            let Some(open) = open.as_mut() else { return };
            let mut history = self.wf.history.borrow_mut();
            let history = history.get_or_insert_with(|| History::new(open.graph.clone()));
            super::undo::record_edit(&mut open.graph, history, key, change);
        }
        // A repository whose settings changed is no longer what was asked about.
        self.workflows_repo_forget_stale();
        self.workflows_schedule_save();
        self.workflows_fill_undo();
        // A change that is only laid out again (a drop, a nudge, auto layout) reaches the Layers
        // list here; one that is refreshed fills it once more, which changes no row.
        self.workflows_layers_changed();
    }

    pub(super) fn workflows_schedule_save(self: &Rc<Self>) {
        self.workflows_set_save(&SaveState::Saving);
        let app = Rc::downgrade(self);
        self.wf
            .save_timer
            .start(slint::TimerMode::SingleShot, SAVE_DELAY, move || {
                if let Some(app) = app.upgrade() {
                    app.workflows_save_now();
                }
            });
    }

    /// Writes a pending change at once (before switching workflows or leaving the section).
    pub(crate) fn workflows_flush(self: &Rc<Self>) {
        if self.wf.save_timer.running() {
            self.wf.save_timer.stop();
            self.workflows_save_now();
        }
    }

    /// The window is closing: writes a pending change on this thread, because the backend
    /// runtime ends with the process and a queued write could be lost. A failure cannot be
    /// shown any more.
    pub(crate) fn workflows_flush_on_exit(&self) {
        if !self.wf.save_timer.running() {
            return;
        }
        self.wf.save_timer.stop();
        if let Some((id, name, graph)) = self.workflows_snapshot() {
            let _ = self.backend.workflow_save(Some(id), name, &graph);
        }
    }

    /// Retry on the save chip: one more write now, without waiting for the timer.
    pub(super) fn workflows_save_retry(self: &Rc<Self>) {
        self.wf.save_timer.stop();
        self.workflows_set_save(&SaveState::Saving);
        self.workflows_save_now();
    }

    /// The open workflow as it would be written now: id, name and graph with the view as the
    /// user has it.
    pub(super) fn workflows_snapshot(&self) -> Option<(String, String, Workflow)> {
        let (id, name, mut graph) = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| (o.id.clone(), o.name.clone(), o.graph.clone()))?;
        let v = self.wf.view.get();
        graph.viewport = Viewport {
            x: v.pan_x,
            y: v.pan_y,
            zoom: v.zoom,
        };
        Some((id, name, graph))
    }

    fn workflows_save_now(self: &Rc<Self>) {
        let Some((id, name, graph)) = self.workflows_snapshot() else {
            return;
        };
        let backend = self.backend.clone();
        self.run(
            async move { backend.workflow_save(Some(id), name, &graph) },
            |app, result| {
                // A newer change is already waiting: its own write reports the state.
                if app.wf.save_timer.running() {
                    return;
                }
                let state = match result {
                    Ok(_) => SaveState::Saved,
                    Err(error) => SaveState::Failed(crate::inventory::friendly(&error)),
                };
                app.workflows_set_save(&state);
            },
        );
    }

    pub(super) fn workflows_error(&self, text: &str) {
        self.with_view(|w| w.set_error(text.into()));
    }
}
