//! The Live section of the inspector and the card's summary line (ADR-038, WF-PROD-33). What a
//! node's service is doing arrives with the node states (`states.rs`): when the section opens,
//! when a node is selected, after a run or an action, on Watch rounds and on Refresh; nothing
//! here asks for it on a timer. The two reads that need root (firewall rules, recent log lines)
//! run only when the user presses their button, through the sudo prompt (`sudo.rs`) with the
//! remembered password when there is one, and never from Watch.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use senvakara_app::workflow::Node;
use senvakara_app::{
    CmdResult, DetailKind, ErrorCode, NodeDetail, NodeDetailRequest, NodeDetailView,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::details::{self, Block};
use super::review;
use super::states::states_host;
use super::sudo::{After, REFUSED};
use crate::{App, WfLive, WfLiveBlock, WfLiveRow, WfRootButton, WfRuleRow};

/// What the root-only reads found, and what is going on with them, by node id (memory only).
#[derive(Default)]
pub struct State {
    found: RefCell<HashMap<String, Vec<NodeDetail>>>,
    /// The kinds each node was read for, so an empty answer is said instead of left blank.
    read: RefCell<HashMap<String, HashSet<DetailKind>>>,
    /// The read going now: node and kind.
    busy: RefCell<Option<(String, DetailKind)>>,
    /// Why the last read of a node failed.
    errors: RefCell<HashMap<String, String>>,
}

impl State {
    /// Everything read belongs to another workflow now.
    pub(super) fn clear(&self) {
        self.found.borrow_mut().clear();
        self.read.borrow_mut().clear();
        self.errors.borrow_mut().clear();
    }
}

/// The sentence under the heading when there is nothing to show.
fn note(host: bool, anchor: bool, unread: bool, has_state: bool, user_kinds: bool) -> &'static str {
    if !user_kinds {
        "This node's details are read only when you ask for them."
    } else if !host && anchor {
        "Choose a host for this node to read its resources."
    } else if !host {
        "Connect this node to an SSH host to read it live."
    } else if unread {
        "Review the imported scripts and commands first. Nothing is read until then."
    } else if has_state {
        "The host reported nothing for this node yet."
    } else {
        "Not read yet. Refresh asks the host."
    }
}

fn live_rows(block: &Block) -> WfLiveBlock {
    WfLiveBlock {
        heading: block.heading.into(),
        more: block.more_text().into(),
        rows: ModelRc::new(VecModel::from(
            block
                .rows
                .iter()
                .map(|r| WfLiveRow {
                    label: r.label.as_str().into(),
                    value: r.value.as_str().into(),
                    detail: r.detail.as_str().into(),
                    tone: r.tone.into(),
                    mono: r.mono,
                    label_mono: r.label_mono,
                })
                .collect::<Vec<_>>(),
        )),
    }
}

impl App {
    /// Runs `f` with the `WfLive` global, when the window is still there.
    pub(super) fn with_live(&self, f: impl FnOnce(&WfLive<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            f(&ui.global::<WfLive>());
        }
    }

    /// The card's and the Outline row's extra line for node `id`.
    pub(super) fn workflows_card_summary(&self, id: &str) -> String {
        match self.workflows_node_state(id) {
            Some((view, _)) => details::card_summary(
                view.state,
                view.summary.as_deref(),
                self.workflows_live_active(),
            ),
            None => String::new(),
        }
    }

    /// Fills the Live section for the selected node: the blocks of its details, when they were
    /// read, and the root-only buttons with whatever they found. Hidden for a node that offers
    /// no details.
    pub(super) fn workflows_fill_live(&self, node: &Node) {
        let catalog = senvakara_app::catalog();
        let offered = catalog
            .get(&node.module)
            .map(senvakara_app::workflow::detail_offered)
            .unwrap_or_default();
        let Some(module) = catalog.get(&node.module).filter(|_| !offered.is_empty()) else {
            self.with_live(|l| l.set_live_shown(false));
            return;
        };
        let (host, unread) = match self.wf.open.borrow().as_ref() {
            Some(o) => (
                states_host(&o.graph, node),
                review::unreviewed_nodes(&o.graph) > 0,
            ),
            None => (None, false),
        };
        let state = self.workflows_node_state(&node.id);
        let blocks = state
            .as_ref()
            .map(|(view, _)| details::blocks(&view.details))
            .unwrap_or_default();
        let checked = state
            .as_ref()
            .map(|(view, at)| details::checked_text(view.checked_at.unwrap_or(*at)))
            .unwrap_or_default();
        let user_kinds = offered.iter().any(|k| !k.root_only());
        let anchor = module.is_anchor();
        let said = if blocks.is_empty() {
            note(host.is_some(), anchor, unread, state.is_some(), user_kinds)
        } else {
            ""
        };
        let busy = host
            .as_ref()
            .is_some_and(|h| self.wf.health_busy.borrow().contains(h));
        let buttons: Vec<(DetailKind, &'static str)> = if host.is_some() {
            details::module_buttons(module)
        } else {
            Vec::new()
        };
        let ui = &self.wf.live_ui;
        let root_busy = ui
            .busy
            .borrow()
            .as_ref()
            .filter(|(n, _)| *n == node.id)
            .map(|(_, k)| k.as_str())
            .unwrap_or_default();
        let found = ui.found.borrow().get(&node.id).cloned().unwrap_or_default();
        let read = ui.read.borrow().get(&node.id).cloned().unwrap_or_default();
        let error = ui
            .errors
            .borrow()
            .get(&node.id)
            .cloned()
            .unwrap_or_default();
        let table = details::rules(&found);
        let log = details::log_lines(&found);
        self.with_live(|l| {
            l.set_live_shown(true);
            l.set_live_blocks(ModelRc::new(VecModel::from(
                blocks.iter().map(live_rows).collect::<Vec<_>>(),
            )));
            l.set_live_checked(checked.into());
            l.set_live_note(said.into());
            l.set_live_busy(busy);
            l.set_root_buttons(ModelRc::new(VecModel::from(
                buttons
                    .iter()
                    .map(|(kind, label)| WfRootButton {
                        id: kind.as_str().into(),
                        label: (*label).into(),
                    })
                    .collect::<Vec<_>>(),
            )));
            l.set_root_busy(root_busy.into());
            l.set_root_error(error.into());
            l.set_rules_shown(read.contains(&DetailKind::Fw));
            let heads = table.as_ref().map_or(["To", "Action", "From"], |t| t.heads);
            l.set_rule_heads(ModelRc::new(VecModel::from(
                heads
                    .iter()
                    .map(|h| SharedString::from(*h))
                    .collect::<Vec<_>>(),
            )));
            let rows: Vec<WfRuleRow> = table
                .as_ref()
                .map(|t| {
                    t.rows
                        .iter()
                        .map(|[a, b, c]| WfRuleRow {
                            a: a.as_str().into(),
                            b: b.as_str().into(),
                            c: c.as_str().into(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            l.set_rules(ModelRc::new(VecModel::from(rows)));
            let rules_note = match &table {
                Some(t) => t.note.clone(),
                None => "No firewall rules were returned.".into(),
            };
            l.set_rules_note(rules_note.into());
            l.set_log_shown(read.contains(&DetailKind::Journal));
            let text = log.map_or_else(
                || "No log lines were returned.".to_string(),
                |lines| lines.join("\n"),
            );
            l.set_log_text(text.into());
        });
    }

    /// Refresh in the Live section: asks the selected node's host now, connecting when needed.
    pub(super) fn workflows_live_refresh(self: &Rc<Self>) {
        let host = {
            let open = self.wf.open.borrow();
            let selected = self.workflows_selected();
            open.as_ref().and_then(|o| {
                o.graph
                    .node(&selected)
                    .and_then(|n| states_host(&o.graph, n))
            })
        };
        if let Some(host) = host {
            self.workflows_health_check(host, true);
        }
    }

    /// A root-only button was pressed: the sudo prompt first when no password is remembered for
    /// the host, then the read.
    pub(super) fn workflows_root_show(self: &Rc<Self>, id: &str) {
        let Some(kind) = DetailKind::parse(id).filter(|k| k.root_only()) else {
            return;
        };
        let node = self.workflows_selected();
        let (host, unread) = match self.wf.open.borrow().as_ref() {
            Some(o) => (
                o.graph.node(&node).and_then(|n| states_host(&o.graph, n)),
                review::unreviewed_nodes(&o.graph) > 0,
            ),
            None => return,
        };
        let Some(host) = host else { return };
        if self.wf.live_ui.busy.borrow().is_some() {
            return;
        }
        if unread {
            self.workflows_root_failed(&node, review::RUN_REASON.to_string());
            return;
        }
        self.wf.live_ui.errors.borrow_mut().remove(&node);
        let after = After::Detail(node.clone(), kind);
        if self.workflows_sudo_ask(after, std::slice::from_ref(&host), "") {
            return;
        }
        self.workflows_root_start(&node, kind);
    }

    fn workflows_root_failed(self: &Rc<Self>, node: &str, text: String) {
        self.wf
            .live_ui
            .errors
            .borrow_mut()
            .insert(node.to_string(), text);
        self.workflows_fill_inspector(false);
    }

    /// Starts the read: the graph is saved (the backend reads it from the database) and the
    /// call runs off the UI thread; the typed password, if any, goes with it and is dropped here.
    pub(super) fn workflows_root_start(self: &Rc<Self>, node: &str, kind: DetailKind) {
        let host = self
            .wf
            .open
            .borrow()
            .as_ref()
            .and_then(|o| o.graph.node(node).and_then(|n| states_host(&o.graph, n)));
        let Some(host) = host else { return };
        let sudo = self.workflows_sudo_take(&host);
        let Some(workflow_id) = self.workflows_save_for_run() else {
            return;
        };
        *self.wf.live_ui.busy.borrow_mut() = Some((node.to_string(), kind));
        self.workflows_fill_inspector(false);
        let request = NodeDetailRequest {
            workflow_id: workflow_id.clone(),
            node_id: node.to_string(),
            kinds: vec![kind],
            sudo,
        };
        let backend = self.backend.clone();
        let node = node.to_string();
        self.run(
            async move { backend.workflow_node_detail_root(request).await },
            move |app, result| app.workflows_root_arrived(&workflow_id, &node, kind, &host, result),
        );
    }

    fn workflows_root_arrived(
        self: &Rc<Self>,
        workflow_id: &str,
        node: &str,
        kind: DetailKind,
        host: &str,
        result: CmdResult<NodeDetailView>,
    ) {
        self.wf.live_ui.busy.take();
        // Another workflow was opened meanwhile: this answer is about nothing on screen.
        if self.wf.open.borrow().as_ref().map(|o| o.id.as_str()) != Some(workflow_id) {
            return;
        }
        match result {
            Ok(view) => {
                let ui = &self.wf.live_ui;
                {
                    let mut found = ui.found.borrow_mut();
                    let rows = found.entry(node.to_string()).or_default();
                    rows.retain(|d| d.kind != kind);
                    rows.extend(view.details.into_iter().filter(|d| d.kind == kind));
                }
                ui.read
                    .borrow_mut()
                    .entry(node.to_string())
                    .or_default()
                    .insert(kind);
                ui.errors.borrow_mut().remove(node);
            }
            Err(error) => {
                // A password that was missing or that sudo refused: ask again, naming the host.
                if error.code == ErrorCode::Unauthorized && error.message.contains("sudo password")
                {
                    let said = if error.message.contains("did not accept") {
                        REFUSED
                    } else {
                        ""
                    };
                    let after = After::Detail(node.to_string(), kind);
                    if self.workflows_sudo_ask(after, &[host.to_string()], said) {
                        self.workflows_fill_inspector(false);
                        return;
                    }
                }
                self.workflows_root_failed(node, crate::inventory::friendly(&error));
                return;
            }
        }
        self.workflows_fill_inspector(false);
    }

    /// The workflow changed: nothing read for the old one is shown any more.
    pub(super) fn workflows_live_forget(&self) {
        self.wf.live_ui.clear();
    }

    /// Wires the callbacks of the Live section.
    pub(super) fn workflows_live_wire(self: &Rc<Self>, l: &WfLive<'_>) {
        let app = self.clone();
        l.on_refresh(move || app.workflows_live_refresh());
        let app = self.clone();
        l.on_root_show(move |kind| app.workflows_root_show(&kind));
    }
}
