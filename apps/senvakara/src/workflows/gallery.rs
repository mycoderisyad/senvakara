//! The template gallery (ADR-040, WF-PROD-18): Templates... in the toolbar menu lists the bundled
//! templates; "Add to this workflow" puts one next to what is on the canvas (or on the selected
//! SSH host), "New workflow from this" starts a workflow named after it. The backend builds the
//! nodes; this file chooses where they go, shows them and selects them.

use std::rc::Rc;

use senvakara_app::workflow::{Group, Node, TemplateInfo};
use senvakara_app::{CoreError, ErrorCode, TemplateAdded, Workflow};

use super::geometry::{View, NODE_H, NODE_W};
use super::manage::{template_name, template_rows};
use super::view::{sentence, title_of};
use crate::inventory::friendly;
use crate::App;

/// Space between the nodes already on the canvas and a template added beside them.
const GAP: f32 = 80.0;
/// Where a template goes on an empty canvas.
const START: (f32, f32) = (60.0, 60.0);
/// Space kept around new nodes when the view moves to show them.
const MARGIN: f32 = 24.0;

/// The top left corner for a template added beside the content of `wf`: a gap to the right of
/// the rightmost node or frame, level with the topmost one. Nothing already there is covered.
pub(super) fn free_origin(wf: &Workflow) -> (f32, f32) {
    if wf.nodes.is_empty() && wf.groups.is_empty() {
        return START;
    }
    // (top, right edge) of every node and frame.
    let edges = wf
        .nodes
        .iter()
        .map(|n: &Node| (n.y, n.x + NODE_W))
        .chain(wf.groups.iter().map(|g: &Group| (g.y, g.x + g.w)));
    let (top, right) = edges.fold((f32::MAX, f32::MIN), |(top, right), (y, r)| {
        (top.min(y), right.max(r))
    });
    ((right + GAP).round(), top.round())
}

/// The box (x, y, width, height, in graph units) around the nodes of `wf` named in `ids`.
pub(super) fn bounds_of(wf: &Workflow, ids: &[String]) -> Option<(f32, f32, f32, f32)> {
    let nodes: Vec<&Node> = ids.iter().filter_map(|id| wf.node(id)).collect();
    let first = nodes.first()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.x, first.y, first.x + NODE_W, first.y + NODE_H);
    for n in &nodes {
        x0 = x0.min(n.x);
        y0 = y0.min(n.y);
        x1 = x1.max(n.x + NODE_W);
        y1 = y1.max(n.y + NODE_H);
    }
    Some((x0, y0, x1 - x0, y1 - y0))
}

/// How far to move something that starts at `start` and is `len` long so it lies inside `room`
/// with a margin; its start wins when it is too long to fit.
fn shift(start: f32, len: f32, room: f32) -> f32 {
    let end = start + len;
    if start < MARGIN {
        MARGIN - start
    } else if end > room - MARGIN {
        ((room - MARGIN) - end).max(MARGIN - start)
    } else {
        0.0
    }
}

/// `view`, moved the least that shows the box `bounds` (graph units) in a canvas of size `room`.
pub(super) fn reveal(view: View, room: (f32, f32), bounds: (f32, f32, f32, f32)) -> View {
    if room.0 <= 0.0 || room.1 <= 0.0 {
        return view;
    }
    let (x, y, w, h) = bounds;
    let (sx, sy) = view.to_screen(x, y);
    View {
        pan_x: view.pan_x + shift(sx, w * view.zoom, room.0),
        pan_y: view.pan_y + shift(sy, h * view.zoom, room.1),
        ..view
    }
}

/// The selected node when it is the only one selected and an SSH host: the machine a template
/// may join instead of adding its own.
pub(super) fn anchor_of(wf: &Workflow, selected: &[String]) -> Option<String> {
    match selected {
        [id] if wf.node(id).is_some_and(|n| n.module == "host.ssh") => Some(id.clone()),
        _ => None,
    }
}

/// What the two buttons will do, as one paragraph over the list.
pub(super) fn target_text(open: bool, host_title: Option<&str>) -> String {
    if !open {
        return "No workflow is open. Use New workflow from this.".into();
    }
    match host_title {
        Some(title) => format!(
            "Add to this workflow joins the selected host, {title}. New workflow from this starts a separate workflow."
        ),
        None => "Add to this workflow puts the template to the right of the nodes already there, with its own host node. Select one SSH host first to use that host instead. New workflow from this starts a separate workflow.".into(),
    }
}

/// A refused template as a sentence: the backend's reason for a bad request, else the common
/// words for the error.
pub(super) fn template_problem(error: &CoreError) -> String {
    if error.code == ErrorCode::InvalidInput && !error.message.is_empty() {
        sentence(&error.message)
    } else {
        friendly(error)
    }
}

/// Whether the canvas still holds the graph that was sent, ignoring the view, which moves
/// without being an edit.
fn unchanged(sent: &Workflow, now: &Workflow) -> bool {
    let mut now = now.clone();
    now.viewport = sent.viewport;
    now == *sent
}

impl App {
    /// Templates...: lists the bundled templates in a dialog.
    pub(super) fn workflows_templates_open(self: &Rc<Self>) {
        let backend = self.backend.clone();
        self.run(async move { backend.workflow_templates() }, |app, infos| {
            app.workflows_templates_show(infos)
        });
    }

    fn workflows_templates_show(&self, infos: Vec<TemplateInfo>) {
        self.wf.templates.set_vec(template_rows(&infos));
        *self.wf.template_infos.borrow_mut() = infos;
        let target = self.workflows_template_target();
        self.with_view(|v| {
            v.set_template_index(0);
            v.set_template_target(target.into());
            v.set_dialog_busy(false);
        });
        self.workflows_dialog("templates", "");
    }

    /// The SSH host a template would join: the one selected node, when it is an SSH host.
    fn workflows_template_anchor(&self) -> Option<String> {
        let open = self.wf.open.borrow();
        let selection = self.wf.selected.borrow();
        anchor_of(&open.as_ref()?.graph, selection.nodes())
    }

    fn workflows_template_target(&self) -> String {
        let anchor = self.workflows_template_anchor();
        let open = self.wf.open.borrow();
        let title = anchor.as_deref().and_then(|id| {
            let node = open.as_ref()?.graph.node(id)?;
            Some(title_of(node, senvakara_app::catalog()))
        });
        target_text(open.is_some(), title.as_deref())
    }

    /// The name of template `id` as the gallery lists it.
    fn workflows_template_label(&self, id: &str) -> String {
        self.wf
            .template_infos
            .borrow()
            .iter()
            .find(|t| t.id == id)
            .map_or_else(|| id.to_string(), |t| t.name.clone())
    }

    fn workflows_dialog_waits(&self, on: bool) {
        self.with_view(|v| v.set_dialog_busy(on));
    }

    /// "Add to this workflow": the canvas is stored, the backend adds the template to the stored
    /// workflow, and the result replaces the canvas as one undoable change.
    pub(super) fn workflows_template_add(self: &Rc<Self>, id: &str) {
        if self.wf.template_infos.borrow().iter().all(|t| t.id != id) {
            return;
        }
        let Some((workflow_id, name, graph)) = self.workflows_snapshot() else {
            self.workflows_dialog(
                "templates",
                "Open or create a workflow first, or use New workflow from this.",
            );
            return;
        };
        let anchor = self.workflows_template_anchor();
        let origin = free_origin(&graph);
        let label = self.workflows_template_label(id);
        let template = id.to_string();
        self.workflows_dialog("templates", "");
        self.workflows_dialog_waits(true);
        let backend = self.backend.clone();
        let sent = graph.clone();
        self.run(
            async move {
                backend
                    .workflow_save(Some(workflow_id.clone()), name, &graph)
                    .and_then(|_| {
                        backend.workflow_template_add(&workflow_id, &template, anchor, origin)
                    })
            },
            move |app, result| {
                app.workflows_dialog_waits(false);
                match result {
                    Ok(added) => app.workflows_template_added(&sent, added, &label),
                    Err(error) => app.workflows_dialog("templates", &template_problem(&error)),
                }
            },
        );
    }

    fn workflows_template_added(
        self: &Rc<Self>,
        sent: &Workflow,
        added: TemplateAdded,
        label: &str,
    ) {
        let same = self
            .wf
            .open
            .borrow()
            .as_ref()
            .is_some_and(|o| o.id == added.record.id && unchanged(sent, &o.graph));
        if !same {
            self.workflows_dialog(
                "templates",
                "The workflow was edited while the template was added, so nothing was changed on the canvas. Try again.",
            );
            return;
        }
        let graph = added.record.graph;
        self.workflows_edit(|wf| {
            let viewport = wf.viewport;
            *wf = graph.clone();
            wf.viewport = viewport;
        });
        // The new nodes sit beside the old ones, maybe outside what is on screen.
        if let Some(bounds) = bounds_of(&graph, &added.added) {
            let view = self.wf.view.get();
            self.wf.view.set(reveal(view, self.wf.size.get(), bounds));
        }
        self.workflows_dialog_close();
        self.workflows_select_nodes(&added.added);
        self.workflows_note(&added_note(label, added.added.len()));
    }

    /// "New workflow from this": a new workflow named after the template, with the template in
    /// it, opened with its nodes selected.
    pub(super) fn workflows_template_new(self: &Rc<Self>, id: &str) {
        if self.wf.template_infos.borrow().iter().all(|t| t.id != id) {
            return;
        }
        let label = self.workflows_template_label(id);
        let name = template_name(&label, &self.workflows_names());
        let template = id.to_string();
        self.workflows_dialog("templates", "");
        self.workflows_dialog_waits(true);
        let backend = self.backend.clone();
        self.run(
            async move {
                let saved = backend.workflow_save(None, name, &Workflow::default())?;
                match backend.workflow_template_add(&saved.id, &template, None, START) {
                    Ok(added) => Ok(added),
                    Err(error) => {
                        // No empty workflow is left behind by a template that did not fit.
                        let _ = backend.workflow_delete(&saved.id);
                        Err(error)
                    }
                }
            },
            move |app, result| {
                app.workflows_dialog_waits(false);
                match result {
                    Ok(added) => {
                        app.workflows_dialog_close();
                        app.workflows_reload(Some(added.record.id.clone()));
                        app.workflows_select_nodes(&added.added);
                        app.workflows_note(&format!(
                            "Created \"{}\" from the {label} template.",
                            added.record.name
                        ));
                    }
                    Err(error) => app.workflows_dialog("templates", &template_problem(&error)),
                }
            },
        );
    }

    /// Selects exactly the nodes `ids` and shows them in the inspector.
    fn workflows_select_nodes(self: &Rc<Self>, ids: &[String]) {
        self.workflows_change_selection(|selection| {
            selection.replace(ids.iter().map(String::as_str))
        });
    }
}

fn added_note(label: &str, count: usize) -> String {
    if count == 1 {
        format!("Added the {label} template: 1 node.")
    } else {
        format!("Added the {label} template: {count} nodes.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::edit::add_node;

    fn graph() -> Workflow {
        let mut wf = Workflow::default();
        add_node(&mut wf, "host.ssh", 100.0, 40.0);
        add_node(&mut wf, "security.system_update", 400.0, 200.0);
        wf
    }

    #[test]
    fn a_template_goes_right_of_the_rightmost_node_level_with_the_topmost() {
        let (x, y) = free_origin(&graph());
        assert_eq!((x, y), (400.0 + NODE_W + GAP, 40.0));
    }

    #[test]
    fn a_frame_pushes_the_free_spot_past_its_edge_too() {
        let mut wf = graph();
        wf.groups.push(Group {
            id: "g1".into(),
            title: "Web".into(),
            color: 0,
            x: 50.0,
            y: 0.0,
            w: 900.0,
            h: 300.0,
        });
        assert_eq!(free_origin(&wf), (950.0 + GAP, 0.0));
    }

    #[test]
    fn an_empty_canvas_starts_near_its_corner() {
        assert_eq!(free_origin(&Workflow::default()), START);
    }

    #[test]
    fn the_box_around_the_added_nodes_covers_each_of_them() {
        let wf = graph();
        let ids = vec!["n1".to_string(), "n2".to_string()];
        let (x, y, w, h) = bounds_of(&wf, &ids).unwrap();
        assert_eq!((x, y), (100.0, 40.0));
        assert_eq!((w, h), (400.0 + NODE_W - 100.0, 200.0 + NODE_H - 40.0));
        assert_eq!(bounds_of(&wf, &["gone".to_string()]), None);
    }

    #[test]
    fn the_view_stays_when_the_nodes_are_already_in_sight() {
        let view = View::default();
        assert_eq!(
            reveal(view, (1000.0, 600.0), (100.0, 100.0, 300.0, 200.0)),
            view
        );
        // An unknown canvas size leaves the view alone.
        assert_eq!(reveal(view, (0.0, 0.0), (5000.0, 5000.0, 10.0, 10.0)), view);
    }

    #[test]
    fn the_view_moves_the_least_to_show_nodes_that_are_off_to_the_right() {
        let view = View::default();
        let next = reveal(view, (1000.0, 600.0), (1200.0, 100.0, 300.0, 200.0));
        // The right edge now sits one margin inside the canvas; height was fine.
        let (sx, _) = next.to_screen(1200.0 + 300.0, 0.0);
        assert_eq!(sx, 1000.0 - MARGIN);
        assert_eq!(next.pan_y, view.pan_y);
        // Too wide to fit: its left edge wins.
        let wide = reveal(view, (1000.0, 600.0), (2000.0, 100.0, 3000.0, 200.0));
        assert_eq!(wide.to_screen(2000.0, 0.0).0, MARGIN);
    }

    #[test]
    fn only_a_single_selected_ssh_host_is_offered_as_the_anchor() {
        let wf = graph();
        assert_eq!(anchor_of(&wf, &["n1".to_string()]), Some("n1".to_string()));
        // An action node is not a machine; two nodes are not one anchor; nothing is nothing.
        assert_eq!(anchor_of(&wf, &["n2".to_string()]), None);
        assert_eq!(anchor_of(&wf, &["n1".to_string(), "n2".to_string()]), None);
        assert_eq!(anchor_of(&wf, &[]), None);
    }

    #[test]
    fn the_gallery_says_where_the_template_will_go() {
        assert!(target_text(true, Some("Fedora")).contains("joins the selected host, Fedora"));
        assert!(target_text(true, None).contains("to the right of the nodes already there"));
        assert!(target_text(false, None).starts_with("No workflow is open"));
    }

    #[test]
    fn a_refused_template_reads_as_a_sentence() {
        let refused = CoreError::new(
            ErrorCode::InvalidInput,
            "choose an SSH host node for this template",
        );
        assert_eq!(
            template_problem(&refused),
            "Choose an SSH host node for this template."
        );
        let other = CoreError::new(ErrorCode::Timeout, "");
        assert_eq!(template_problem(&other), friendly(&other));
    }

    #[test]
    fn an_edit_during_the_wait_is_noticed_but_a_pan_is_not() {
        let sent = graph();
        let mut now = sent.clone();
        now.viewport.x += 120.0;
        assert!(unchanged(&sent, &now));
        now.nodes[0].x += 20.0;
        assert!(!unchanged(&sent, &now));
    }

    #[test]
    fn the_added_note_counts_nodes() {
        assert_eq!(
            added_note("Docker host", 3),
            "Added the Docker host template: 3 nodes."
        );
        assert_eq!(added_note("Tiny", 1), "Added the Tiny template: 1 node.");
    }
}
