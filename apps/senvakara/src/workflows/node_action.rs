//! Node actions (ADR-038, WF-PROD-29): Install or Apply, Start, Stop, Restart and Test of one
//! node, from the pill on its card (the action that fits its state), the inspector's Actions
//! section and the node's menu. Stop, Restart and Install ask first, naming the host and its
//! route with the risk; Test does not. Root actions ask for the host's sudo password when the
//! backend remembers none (`sudo.rs`). An action runs as a one-step run with its own tab beside
//! the others, followed on the card and in the run bar like any run (mode "Action"), and the
//! host's states are read again when it ends.

mod words;

use words::{action_reason, confirm_words, pack, pill_label_for_reader};

use std::rc::Rc;

use senvakara_app::workflow::{ActionSpec, Node, NodeAction, Risk};
use senvakara_app::{NodeActionRequest, NodeState};
use slint::{ModelRc, SharedString, VecModel};

use super::consent::risk_word;
use super::live::{now_ms, run_shape, RunLive};
use super::menu::{MenuItem, NOT_READY, RUN_GOING};
use super::node_state::{action_id, action_of, pill_label, primary_action, unsupported_text};
use super::posture::age_text;
use super::scope::{action_word, Mode};
use super::states::state_host;
use super::sudo::{After, REFUSED};
use super::view::{sentence, title_of};
use crate::inventory::fact;
use crate::run::{Header, Job, RunPane};
use crate::{
    App, ConfirmNote, Pane, Pending, Question, TabInfo, WfActionLine, WfNodeAction, WfPill,
};

/// Width the inspector's action buttons are packed into, in pixels.
const LINE_WIDTH: f32 = 280.0;

/// What an action needs to know about its node.
struct Ctx {
    title: String,
    module: String,
    host: Option<String>,
    state: NodeState,
    detail: String,
    checked_at: Option<u64>,
    actions: Vec<ActionSpec>,
}

impl App {
    /// What stops every node action of the open workflow now, or `None`.
    fn workflows_action_block(&self) -> Option<&'static str> {
        if self.workflows_live_active() || self.wf.preflight.borrow().is_some() {
            return Some(RUN_GOING);
        }
        let unread = self
            .wf
            .open
            .borrow()
            .as_ref()
            .is_some_and(|o| super::review::unreviewed_nodes(&o.graph) > 0);
        if unread {
            return Some(super::review::RUN_REASON);
        }
        (!self.wf.problems.borrow().is_empty()).then_some(NOT_READY)
    }

    fn workflows_action_ctx(&self, id: &str) -> Option<Ctx> {
        let (view, _) = self.workflows_node_state(id)?;
        let open = self.wf.open.borrow();
        let o = open.as_ref()?;
        let node = o.graph.node(id)?;
        let catalog = senvakara_app::catalog();
        Some(Ctx {
            title: title_of(node, catalog),
            module: catalog
                .get(&node.module)
                .map_or_else(|| node.module.clone(), |m| m.manifest.name.clone()),
            host: state_host(&o.graph, node),
            state: view.state,
            detail: view.detail,
            checked_at: view.checked_at,
            actions: view.actions,
        })
    }

    fn workflows_unsupported_of(&self, ctx: &Ctx) -> String {
        unsupported_text(&ctx.module, &self.workflows_system_of(ctx.host.as_deref()))
    }

    /// The pill on node `node`'s card: the action that fits its state, or an empty pill. None
    /// while a run of the workflow goes or anything else stops actions.
    pub(super) fn workflows_pill(&self, node: &Node, blocked: bool) -> WfPill {
        if blocked {
            return WfPill::default();
        }
        let Some(ctx) = self.workflows_action_ctx(&node.id) else {
            return WfPill::default();
        };
        let Some(spec) = primary_action(ctx.state, &ctx.actions) else {
            return WfPill::default();
        };
        let label = pill_label(spec.action, ctx.state);
        WfPill {
            id: action_id(spec.action).into(),
            label: label.into(),
            reader: pill_label_for_reader(label, &ctx.title).into(),
        }
    }

    /// Whether the cards offer no action now, with `problems` in the open graph (the canvas
    /// counts them before it stores them).
    pub(super) fn workflows_pills_blocked_with(&self, problems: usize) -> bool {
        let unread = self
            .wf
            .open
            .borrow()
            .as_ref()
            .is_some_and(|o| super::review::unreviewed_nodes(&o.graph) > 0);
        problems > 0
            || unread
            || self.workflows_live_active()
            || self.wf.preflight.borrow().is_some()
    }

    /// Fills the inspector's Actions section for the selected node.
    pub(super) fn workflows_fill_node_actions(&self, node: &Node) {
        let Some(ctx) = self.workflows_action_ctx(&node.id) else {
            self.with_view(|v| v.set_actions_shown(false));
            return;
        };
        let block = self.workflows_action_block();
        let unsupported = self.workflows_unsupported_of(&ctx);
        let rows: Vec<WfNodeAction> = ctx
            .actions
            .iter()
            .map(|spec| WfNodeAction {
                id: action_id(spec.action).into(),
                label: spec.label.into(),
                reason: action_reason(spec, ctx.state, block, &unsupported)
                    .unwrap_or_default()
                    .into(),
            })
            .collect();
        let labels: Vec<&str> = ctx.actions.iter().map(|s| s.label).collect();
        let lines: Vec<WfActionLine> = pack(&labels, LINE_WIDTH)
            .into_iter()
            .map(|line| WfActionLine {
                items: ModelRc::new(VecModel::from(
                    line.into_iter()
                        .map(|i| rows[i].clone())
                        .collect::<Vec<_>>(),
                )),
            })
            .collect();
        // Each unusable action says why; the same reason for all of them is said once.
        let mut reasons: Vec<SharedString> = Vec::new();
        match block.filter(|_| !rows.is_empty()) {
            Some(block) => reasons.push(block.into()),
            None => {
                for row in rows.iter().filter(|r| !r.reason.is_empty()) {
                    reasons.push(format!("{}: {}", row.label, row.reason).into());
                }
            }
        }
        let system = self.workflows_system_of(ctx.host.as_deref());
        let (tone, word) = super::node_state::state_mark(ctx.state, &system);
        let detail = if ctx.state == NodeState::Unsupported {
            unsupported
        } else {
            let mut text = sentence(&ctx.detail);
            if let Some(at) = ctx.checked_at {
                let secs = now_ms().saturating_sub(at) / 1000;
                text.push_str(&format!(" Checked {}.", age_text(secs as i64)));
            }
            text
        };
        self.with_view(|v| {
            v.set_actions_shown(true);
            v.set_action_state_tone(tone.into());
            v.set_action_state(word.into());
            v.set_action_detail(detail.into());
            v.set_action_lines(ModelRc::new(VecModel::from(lines)));
            v.set_action_reasons(ModelRc::new(VecModel::from(reasons)));
        });
    }

    /// The node menu's action items, enabled or with their reason.
    pub(super) fn workflows_menu_actions(&self, node: &str) -> Vec<MenuItem> {
        let Some(ctx) = self.workflows_action_ctx(node) else {
            return Vec::new();
        };
        let block = self.workflows_action_block();
        let unsupported = self.workflows_unsupported_of(&ctx);
        let rows: Vec<(String, String, Option<String>)> = ctx
            .actions
            .iter()
            .map(|spec| {
                (
                    format!("node-{}", action_id(spec.action)),
                    spec.label.to_string(),
                    action_reason(spec, ctx.state, block, &unsupported),
                )
            })
            .collect();
        super::menu::node_action_items(&rows)
    }

    /// An action was asked for on node `node` (pill, inspector or menu): checked, confirmed
    /// when it asks for that, then started.
    pub(super) fn workflows_node_action(self: &Rc<Self>, node: &str, id: &str) {
        let Some(action) = action_of(id) else { return };
        let Some(ctx) = self.workflows_action_ctx(node) else {
            return;
        };
        let Some(spec) = ctx.actions.iter().find(|s| s.action == action).cloned() else {
            return;
        };
        let unsupported = self.workflows_unsupported_of(&ctx);
        if let Some(reason) = action_reason(
            &spec,
            ctx.state,
            self.workflows_action_block(),
            &unsupported,
        ) {
            self.workflows_error(&reason);
            return;
        }
        self.workflows_error("");
        if !spec.confirm {
            self.workflows_action_go(node, action);
            return;
        }
        let host = ctx.host.as_deref().and_then(|h| self.inv.host(h));
        let host_name = host
            .as_ref()
            .map_or_else(|| "its host".to_string(), |h| h.display_name.clone());
        let route = host
            .as_ref()
            .and_then(|h| h.ssh.as_ref())
            .map(|s| format!("{}@{}:{}", s.username, s.address, s.port))
            .unwrap_or_default();
        let (title, body, confirm, danger) =
            confirm_words(action, spec.label, &ctx.title, &host_name);
        let mut facts = vec![
            fact("Host", host_name.clone(), false),
            fact("Route", route, true),
            fact("Node", ctx.title.clone(), false),
            fact("Scope", "This node only".to_string(), false),
        ];
        if spec.needs_root {
            facts.push(fact("Runs as", "root, through sudo".to_string(), false));
        }
        let (tone, word) = risk_word(spec.risk);
        let notes = if spec.risk >= Risk::Medium {
            vec![ConfirmNote {
                tone: tone.into(),
                word: word.into(),
                text: format!(
                    "{} of {}: {}.",
                    action_word(action),
                    ctx.title,
                    word.to_lowercase()
                )
                .into(),
            }]
        } else {
            Vec::new()
        };
        let warning = if spec.needs_root {
            "It runs as root through sudo, with a fixed script shown in the node's Script section or reviewed with the app."
        } else {
            ""
        };
        self.ask_with_extras(
            Question {
                title,
                body,
                confirm,
                danger: danger || spec.risk == Risk::High,
            },
            facts,
            warning,
            crate::confirm::Extras {
                notes,
                risk: Some((tone.to_string(), word.to_string())),
            },
            Pending::NodeAction(node.to_string(), action),
        );
    }

    /// The user confirmed an action.
    pub(crate) fn workflows_action_confirmed(self: &Rc<Self>, node: String, action: NodeAction) {
        self.workflows_action_go(&node, action);
    }

    /// Asks for the sudo password when the action runs as root and none is remembered, then
    /// starts it.
    fn workflows_action_go(self: &Rc<Self>, node: &str, action: NodeAction) {
        let Some(ctx) = self.workflows_action_ctx(node) else {
            return;
        };
        let root = ctx
            .actions
            .iter()
            .any(|s| s.action == action && s.needs_root);
        if let (true, Some(host)) = (root, &ctx.host) {
            let after = After::Action(node.to_string(), action);
            if self.workflows_sudo_ask(after, std::slice::from_ref(host), "") {
                return;
            }
        }
        self.workflows_action_start(node, action);
    }

    /// Starts the action: the graph is saved, a run tab opens beside the others and the card
    /// and the run bar follow it.
    pub(super) fn workflows_action_start(self: &Rc<Self>, node: &str, action: NodeAction) {
        let Some(ctx) = self.workflows_action_ctx(node) else {
            return;
        };
        let sudo = ctx
            .host
            .as_deref()
            .and_then(|h| self.workflows_sudo_take(h));
        if let Some(block) = self.workflows_action_block() {
            self.workflows_error(block);
            return;
        }
        let Some(id) = self.workflows_save_for_run() else {
            return;
        };
        let graph = match self.wf.open.borrow().as_ref() {
            Some(o) => o.graph.clone(),
            None => return,
        };
        let machine = ctx
            .host
            .as_ref()
            .and_then(|h| self.wf.machines.borrow().hosts.get(h).cloned());
        let (target, hue) = machine.map_or((String::new(), 0), |m| (m.name, m.hue));
        let tab_title = format!("{} {}", action_word(action), ctx.title);
        let request = NodeActionRequest {
            workflow_id: id.clone(),
            node_id: node.to_string(),
            action,
            // Asked in the confirmation for the actions that need it.
            confirmed: true,
            sudo,
        };
        let tab = self.take_id();
        let header = Header {
            title: tab_title.clone(),
            target,
            hue,
        };
        let pane = RunPane::start(
            tab,
            self.backend.clone(),
            header,
            vec![(tab_title.clone(), node.to_string())],
            Job::NodeAction(request),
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
            Mode::Action(action),
            tab,
            vec![(node.to_string(), true)],
            run_shape(&graph),
            now_ms(),
        );
        self.wf.live.borrow_mut().insert(id, live);
        self.workflows_refresh(false);
    }

    /// A run or action of the open workflow ended: a step sudo refused asks for the password
    /// of its host again, and on Enter the same work is asked for again.
    pub(super) fn workflows_live_ended(self: &Rc<Self>, workflow_id: &str) {
        let (mode, failed, run_id, refused) = {
            let lives = self.wf.live.borrow();
            let Some(live) = lives.get(workflow_id) else {
                return;
            };
            let refused = live.phase == super::live::Phase::Ended(super::live::Ended::Refused)
                && live.message.contains("sudo password");
            (live.mode, live.sudo_failed(), live.run_id.clone(), refused)
        };
        // The pills come back, and the run's words give way to the states read next.
        self.workflows_refresh(false);
        let host_of = |node: &str| {
            let open = self.wf.open.borrow();
            open.as_ref()
                .and_then(|o| o.graph.node(node).and_then(|n| state_host(&o.graph, n)))
        };
        match mode {
            Mode::Action(action) => {
                let node = match (failed.first(), refused) {
                    (Some(node), _) => node.clone(),
                    (None, true) => match self.wf.live.borrow().get(workflow_id) {
                        Some(live) => live.step_node(0).unwrap_or_default(),
                        None => return,
                    },
                    (None, false) => return,
                };
                let Some(host) = host_of(&node) else { return };
                let error = if refused { "" } else { REFUSED };
                self.workflows_sudo_ask(After::Action(node, action), &[host], error);
            }
            _ => {
                let (Some(node), Some(run_id)) = (failed.first(), run_id) else {
                    return;
                };
                let Some(host) = host_of(node) else { return };
                let after = After::Launch(super::scope::Scope::Retry(run_id));
                self.workflows_sudo_ask(after, &[host], REFUSED);
            }
        }
    }
}
