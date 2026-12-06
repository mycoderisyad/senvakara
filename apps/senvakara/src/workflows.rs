//! Workflows (plan WF, ADR-028): the canvas where hosts, devices and the steps that set them up
//! are drawn as connected nodes. This module owns the open graph, turns it into screen rows
//! (the software renderer cannot scale, so Rust positions everything), and saves every change
//! shortly after it is made. A run (ADR-036) is checked first (preflight), confirmed with its
//! scope and risk, and then followed on the cards and in the run bar under the canvas.

mod actions;
mod area;
mod canvas;
mod clipboard;
mod commands;
mod context;
mod edit;
mod frames;
mod geometry;
mod groups;
mod hit;
mod inspector;
mod layer_tree;
mod layers;
mod layout;
mod menu;
mod notes;
mod pointer;
mod posture;
mod repo;
mod run;
mod selection;
mod service;
mod snap;
mod store;
mod undo;
mod upstream;
mod view;
mod watch;
mod wire;

// run modes, live status, preflight and risk (WF-PROD-21, -22, -23, -24)
mod consent;
mod launch;
mod live;
mod preflight;
mod runbar;
mod scope;

// workflow management (WF-PROD-17, -18, -19)
mod gallery;
mod manage;
mod review;
mod savestate;
mod transfer;

// node icons (WF-PROD-32)
mod icons;
// node actions: node states, actions, the sudo prompt, host facts and script variants
// (WF-PROD-26, -27, -28, -29)
mod node_action;
mod node_state;
mod scripts;
mod states;
mod sudo;
mod system;
// contextual monitoring, outputs and inputs between nodes, the Copy files node
// (WF-PROD-33, -34, -35)
mod copy_node;
mod details;
mod inputs;
mod io_section;
mod live_section;

pub(crate) use scope::Scope;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::{Workflow, WorkflowProblem};
use slint::{ComponentHandle, Model, SharedString, VecModel};

use crate::{
    App, WfCanvas, WfCheck, WfControl, WfField, WfLink, WfManageItem, WfModule, WfNode, WfProblem,
    WfRun, WfTemplate, Workflows,
};

use geometry::View;
use selection::Selection;
use view::Machines;

/// The workflow open on the canvas, as edited.
struct Open {
    id: String,
    name: String,
    graph: Workflow,
}

#[derive(Default)]
pub struct State {
    /// Saved workflows as (id, name), in picker order.
    list: RefCell<Vec<(String, String)>>,
    open: RefCell<Option<Open>>,
    view: Cell<View>,
    /// Canvas size in pixels, for the grid and for cutting curves to what is visible.
    size: Cell<(f32, f32)>,
    /// What is selected on the canvas; the inspector shows its single node.
    selected: RefCell<Selection>,
    /// Which script of the selected node the inspector shows.
    script: Cell<usize>,
    query: RefCell<String>,
    /// Palette categories that are folded, by their heading.
    folded: RefCell<std::collections::HashSet<String>>,
    problems: RefCell<Vec<WorkflowProblem>>,
    machines: RefCell<Machines>,
    /// A pan in progress: the view and the pointer when it started (WF-PROD-11).
    pan_from: Cell<Option<(View, f32, f32)>>,
    /// The cards being dragged and how far (WF-PROD-10).
    drag: RefCell<pointer::Drag>,
    /// Nodes whose service was not running at its last check, for the dotted connections;
    /// built from `health` when needed and dropped whenever `health` changes.
    down: RefCell<Option<std::collections::HashSet<String>>>,
    /// Saves the open workflow a moment after the last change.
    save_timer: slint::Timer,
    nodes: Rc<VecModel<WfNode>>,
    /// Connection rows by how they are drawn, in graph order inside each.
    edges: layers::Layers,
    /// Where the grid lines are: x of the vertical ones, y of the horizontal ones.
    grid_x: Rc<VecModel<f32>>,
    grid_y: Rc<VecModel<f32>>,
    modules: Rc<VecModel<WfModule>>,
    names: Rc<VecModel<SharedString>>,
    fields: Rc<VecModel<WfField>>,
    links: Rc<VecModel<WfLink>>,
    sel_problems: Rc<VecModel<WfProblem>>,
    /// Node ids behind the "Connect to" picker, after its "choose" entry.
    connect_ids: RefCell<Vec<String>>,
    all_problems: Rc<VecModel<WfProblem>>,
    runs: Rc<VecModel<WfRun>>,
    /// Each node's step in the newest run: (status, changed).
    last_run: RefCell<std::collections::HashMap<String, (String, Option<bool>)>>,
    /// Last security posture by host id (plan WF §5).
    postures: RefCell<std::collections::HashMap<String, senvakara_app::PostureView>>,
    /// Hosts whose posture check is running.
    checking: RefCell<std::collections::HashSet<String>>,
    /// Why the last posture check of a host did not finish, by host id.
    posture_errors: RefCell<std::collections::HashMap<String, String>>,
    security: Rc<VecModel<WfControl>>,
    /// Last health of each service node of the open workflow, with when it was taken
    /// (memory only; checked on demand, ADR-033).
    health: RefCell<
        std::collections::HashMap<String, (senvakara_app::workflow::Health, std::time::Instant)>,
    >,
    /// Hosts whose health check is running.
    health_busy: RefCell<std::collections::HashSet<String>>,
    /// The GitHub account: signed in or not, a sign-in being waited for, the repository list.
    account: repo::account::State,
    /// Last status of each GitHub repository node, with the settings it was asked for
    /// (WF-IMPL-17); its health also sits in `health`.
    repos: RefCell<std::collections::HashMap<String, repo::Entry>>,
    /// Repository nodes whose status call is running.
    repo_busy: RefCell<std::collections::HashSet<String>>,
    /// A run ended while Workflows was not on screen: ask again once it is.
    repo_later: Cell<bool>,
    /// Watch (ADR-034): the switch, the chosen interval, the round timer (running only while
    /// the section is on screen) and when the last round started.
    watch_on: Cell<bool>,
    watch_choice: Cell<usize>,
    watch_timer: slint::Timer,
    watch_last: Cell<Option<std::time::Instant>>,
    /// Every change to the open workflow since it was opened, for Undo and Redo (WF-PROD-15).
    history: RefCell<Option<senvakara_app::workflow::History>>,
    /// Nodes copied in this app (WF-PROD-13).
    clipboard: RefCell<actions::Clipboard>,

    // workflow management (WF-PROD-17, -18, -19)
    /// An import, an export or a copy is being worked on in the background.
    busy: Cell<bool>,
    /// The entries of the toolbar menu, filled when it opens.
    manage_items: Rc<VecModel<WfManageItem>>,
    /// The template gallery's rows, and the templates as the backend listed them.
    templates: Rc<VecModel<WfTemplate>>,
    template_infos: RefCell<Vec<senvakara_app::workflow::TemplateInfo>>,
    /// What to do before the first run of the imported workflow that is open.
    import_notes: Rc<VecModel<SharedString>>,
    // Canvas menu and frames (WF-PROD-14, WF-PROD-16, WF-PROD-20).
    /// Frame rows in drawing order, the Outline rows and the items of the open menu.
    frames: Rc<VecModel<crate::WfFrame>>,
    outline: Rc<VecModel<crate::WfOutlineItem>>,
    menu: Rc<VecModel<crate::WfMenuItem>>,
    /// The world point the canvas menu was opened at, for "New frame here".
    menu_at: Cell<(f32, f32)>,
    // Runs (WF-PROD-21, -22, -23, -24).
    /// The latest run of each workflow while the app runs, by workflow id.
    live: RefCell<std::collections::HashMap<String, live::RunLive>>,
    /// Each card's own status line (tone, words) under the live run's words, by node id.
    base: RefCell<std::collections::HashMap<String, live::Line>>,
    /// The run whose preflight is going; Run and Check only wait for it.
    preflight: RefCell<Option<Scope>>,
    /// What stops the last run that was asked for, for "Before this can run".
    blockers: Rc<VecModel<WfCheck>>,
    /// The ids of the Recent runs rows.
    run_ids: RefCell<Vec<String>>,
    /// Steps of the newest recorded run that wrote a log: node id to (run id, ordinal).
    latest_logs: RefCell<std::collections::HashMap<String, (String, usize)>>,
    // node actions (WF-PROD-26, -27, -28, -29)
    /// Each node's state on its host and the actions it allows, with when it arrived
    /// (milliseconds since the Unix epoch); memory only (`states.rs`).
    states: RefCell<std::collections::HashMap<String, (senvakara_app::NodeStateView, u64)>>,
    /// When each host's states last arrived, and the hosts to ask again once their call ends.
    states_at: RefCell<std::collections::HashMap<String, std::time::Instant>>,
    states_again: RefCell<std::collections::HashSet<String>>,
    /// Host facts by host id, as the backend last cached them (`system.rs`).
    facts: RefCell<std::collections::HashMap<String, senvakara_app::HostFactsView>>,
    facts_busy: RefCell<std::collections::HashSet<String>>,
    facts_errors: RefCell<std::collections::HashMap<String, String>>,
    /// The sudo prompt and what was typed into it (`sudo.rs`).
    sudo: sudo::Prompt,
    /// The Workflows section is the one on Home (until another section opens).
    shown: Cell<bool>,
    /// Each card's action pill, in node order.
    pills: Rc<VecModel<crate::WfPill>>,
    // contextual monitoring and values between nodes (WF-PROD-33, -34)
    /// What the root-only reads found (`live_section.rs`).
    live_ui: live_section::State,
    /// Fetched outputs and the Add input form (`io_section.rs`).
    io: io_section::State,
    /// The Layers tab of the left panel (`layer_tree.rs`).
    layer_tree: layer_tree::State,
}

/// Replaces a model's rows but keeps the row instances when the count is unchanged, so the
/// card under the pointer is never rebuilt mid-drag (that would drop the press).
fn sync_rows<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    if model.row_count() != rows.len() {
        model.set_vec(rows);
        return;
    }
    for (i, row) in rows.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&row) {
            model.set_row_data(i, row);
        }
    }
}

impl App {
    pub fn init_workflows(self: &Rc<Self>, ui: &crate::MainWindow) {
        let w = ui.global::<Workflows>();
        let s = &self.wf;
        w.set_nodes(s.nodes.clone().into());
        w.set_run_on_edges(s.edges.runs_on().into());
        w.set_order_edges(s.edges.order().into());
        w.set_down_edges(s.edges.down().into());
        w.set_grid_x(s.grid_x.clone().into());
        w.set_grid_y(s.grid_y.clone().into());
        w.set_modules(s.modules.clone().into());
        w.set_names(s.names.clone().into());
        w.set_fields(s.fields.clone().into());
        w.set_links(s.links.clone().into());
        w.set_sel_problems(s.sel_problems.clone().into());
        w.set_problems(s.all_problems.clone().into());
        w.set_runs(s.runs.clone().into());
        w.set_blockers(s.blockers.clone().into());
        w.set_security(s.security.clone().into());
        // node actions
        w.set_pills(s.pills.clone().into());
        // The catalog is fixed while the app runs: the palette is built once, then filtered.
        *s.folded.borrow_mut() = view::folded_at_start(senvakara_app::catalog());
        self.workflows_palette();
        self.workflows_manage_init(&w);
        self.workflows_wire(&w);
        self.workflows_wire_canvas(&ui.global::<WfCanvas>());
        self.workflows_live_wire(&ui.global::<crate::WfLive>());
        self.workflows_io_wire(&ui.global::<crate::WfLive>());
        self.workflows_frames_init(&w);
        self.workflows_layers_init(ui);
        self.workflows_account_init(ui);
        self.workflows_watch_init();
        self.workflows_fill_undo();
    }

    /// The Workflows section was opened: read the saved workflows and the machines.
    pub fn workflows_opened(self: &Rc<Self>) {
        self.wf.shown.set(true);
        self.workflows_account_opened();
        self.workflows_reload(None);
    }

    /// Runs `f` with the Workflows global, when the window is still there.
    fn with_view(&self, f: impl FnOnce(&Workflows<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            f(&ui.global::<Workflows>());
        }
    }

    /// Runs `f` with the WfCanvas global (the card drag), when the window is still there.
    fn with_canvas<T>(&self, f: impl FnOnce(&WfCanvas<'_>) -> T) -> Option<T> {
        self.ui.upgrade().map(|ui| f(&ui.global::<WfCanvas>()))
    }

    /// The one selected node, "" when none or more than one is selected: the node the
    /// inspector and the node actions work on.
    fn workflows_selected(&self) -> String {
        self.wf
            .selected
            .borrow()
            .single()
            .unwrap_or_default()
            .to_string()
    }
}
