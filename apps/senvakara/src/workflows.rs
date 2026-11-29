//! Workflows (plan WF, ADR-028): the canvas where hosts, devices and the steps that set them up
//! are drawn as connected nodes. This module owns the open graph, turns it into screen rows
//! (the software renderer cannot scale, so Rust positions everything), and saves every change
//! shortly after it is made. Runs arrive with the run engine (WF-SPIKE-02); until then Run says
//! why it is unavailable.

mod canvas;
mod edit;
mod geometry;
mod inspector;
mod layout;
mod notes;
mod posture;
mod repo;
mod run;
mod service;
mod store;
mod upstream;
mod view;
mod watch;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::{Secret, Workflow, WorkflowProblem};
use slint::{ComponentHandle, Model, SharedString, VecModel};

use crate::{
    App, WfControl, WfEdge, WfField, WfLink, WfModule, WfNode, WfProblem, WfRun, Workflows,
};

use geometry::View;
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
    /// Selected node id, "" for none.
    selected: RefCell<String>,
    /// Which script of the selected node the inspector shows.
    script: Cell<usize>,
    query: RefCell<String>,
    /// Palette categories that are folded, by their heading.
    folded: RefCell<std::collections::HashSet<String>>,
    problems: RefCell<Vec<WorkflowProblem>>,
    machines: RefCell<Machines>,
    /// The view when the empty canvas was pressed: panning moves from there.
    pan_from: Cell<Option<View>>,
    /// A card moved since it was pressed; a plain click changes nothing.
    dragged: Cell<bool>,
    /// Saves the open workflow a moment after the last change.
    save_timer: slint::Timer,
    /// Sudo password for the next run; memory only, handed to that run.
    sudo: RefCell<Option<Secret>>,
    nodes: Rc<VecModel<WfNode>>,
    edges: Rc<VecModel<WfEdge>>,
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
    /// Where the cards were before the last Auto layout (WF-IMPL-12).
    layout_undo: RefCell<Option<layout::Undo>>,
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
        w.set_edges(s.edges.clone().into());
        w.set_grid_x(s.grid_x.clone().into());
        w.set_grid_y(s.grid_y.clone().into());
        w.set_modules(s.modules.clone().into());
        w.set_names(s.names.clone().into());
        w.set_fields(s.fields.clone().into());
        w.set_links(s.links.clone().into());
        w.set_sel_problems(s.sel_problems.clone().into());
        w.set_problems(s.all_problems.clone().into());
        w.set_runs(s.runs.clone().into());
        w.set_security(s.security.clone().into());
        // The catalog is fixed while the app runs: the palette is built once, then filtered.
        *s.folded.borrow_mut() = view::folded_at_start(senvakara_app::catalog());
        self.workflows_palette();

        macro_rules! wire {
            ($on:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = self.clone();
                w.$on(move |$($arg),*| $body);
            }};
        }
        wire!(on_pick, |app, index| app.workflows_pick(index));
        wire!(on_create, |app| app.workflows_create());
        wire!(on_rename, |app, name| app.workflows_rename(&name));
        wire!(on_remove, |app| app.workflows_remove_ask());
        wire!(on_search, |app, text| app.workflows_search(&text));
        wire!(on_fold_category, |app, name| app.workflows_fold(&name));
        wire!(on_add_module, |app, id| app.workflows_add(&id));
        wire!(on_canvas_resized, |app, wd, ht| app
            .workflows_resized(wd, ht));
        wire!(on_canvas_pressed, |app| app.workflows_canvas_pressed());
        wire!(on_canvas_panned, |app, dx, dy| app.workflows_panned(dx, dy));
        wire!(on_canvas_wheel, |app, dx, dy, x, y, zoom| app
            .workflows_wheel(dx, dy, x, y, zoom));
        wire!(on_zoom_step, |app, by| app.workflows_zoom_step(by));
        wire!(on_zoom_reset, |app| app.workflows_zoom_reset());
        wire!(on_node_pressed, |app, id| app.workflows_select(&id));
        wire!(on_node_dragged, |app, id, dx, dy| app
            .workflows_drag(&id, dx, dy));
        wire!(on_node_released, |app, id| app.workflows_dropped(&id));
        wire!(on_link_dragged, |app, from, x, y| app
            .workflows_link_drag(&from, x, y));
        wire!(on_link_released, |app, from, x, y| app
            .workflows_link_drop(&from, x, y));
        wire!(on_key_move, |app, dx, dy| app.workflows_key_move(dx, dy));
        wire!(on_delete_selected, |app| app.workflows_delete_selected());
        wire!(on_auto_layout, |app| app.workflows_auto_layout());
        wire!(on_undo_layout, |app| app.workflows_undo_layout());
        wire!(on_canvas_shortcut, |app, text| app
            .workflows_canvas_shortcut(&text));
        wire!(on_select_node, |app, id| app.workflows_select(&id));
        wire!(on_set_title, |app, text| app.workflows_set_title(&text));
        wire!(on_pick_machine, |app, index| app
            .workflows_pick_machine(index));
        wire!(on_field_text, |app, name, text| app
            .workflows_field_text(&name, &text));
        wire!(on_field_checked, |app, name, on| app
            .workflows_field_checked(&name, on));
        wire!(on_field_choice, |app, name, index| app
            .workflows_field_choice(&name, index));
        wire!(on_field_browse, |app, name| app
            .workflows_field_browse(&name));
        wire!(on_pick_script, |app, index| app
            .workflows_pick_script(index));
        wire!(on_script_edited, |app, text| app
            .workflows_script_edited(&text));
        wire!(on_script_reset, |app| app.workflows_script_reset());
        wire!(on_connect_to, |app, index| app.workflows_connect_to(index));
        wire!(on_link_remove, |app, from, to| app
            .workflows_link_remove(&from, &to));
        wire!(on_link_service, |app, from, to, on| app
            .workflows_link_service(&from, &to, on));
        wire!(on_set_permission, |app, which, on| app
            .workflows_set_permission(&which, on));
        wire!(on_run, |app| app.workflows_run_ask());
        wire!(on_sudo_edited, |app, text| app.workflows_sudo(&text));
        wire!(on_posture_refresh, |app| app.workflows_posture_refresh());
        wire!(on_posture_fix, |app, control| app
            .workflows_posture_fix(&control));
        wire!(on_add_template, |app, id| app.workflows_add_template(&id));
        wire!(on_service_refresh, |app| app.workflows_service_refresh());
        wire!(on_service_remove, |app| app.workflows_service_remove_ask());
        wire!(on_repo_refresh, |app| app.workflows_repo_refresh());
        wire!(on_field_secret_save, |app, name, value| app
            .workflows_secret_save(&name, &value));
        wire!(on_field_secret_clear, |app, name| app
            .workflows_secret_clear(&name));
        wire!(on_watch_toggled, |app, on| app.workflows_watch_toggle(on));
        wire!(on_watch_picked, |app, index| app
            .workflows_watch_pick(index));
        self.workflows_account_init(ui);
        self.workflows_watch_init();
    }

    /// The Workflows section was opened: read the saved workflows and the machines.
    pub fn workflows_opened(self: &Rc<Self>) {
        self.workflows_account_opened();
        self.workflows_reload(None);
    }

    /// Runs `f` with the Workflows global, when the window is still there.
    fn with_view(&self, f: impl FnOnce(&Workflows<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            f(&ui.global::<Workflows>());
        }
    }
}
