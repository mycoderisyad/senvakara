//! Handlers of the Layers tab: filling the list, and what a click, the chevron and the keys do.

use std::rc::Rc;

use slint::ComponentHandle;

use crate::workflows::geometry::{Rect, NODE_H, NODE_W};
use crate::workflows::{groups, icons, sync_rows};
use crate::{App, WfLayer, WfLayers, Workflows};

use super::{label, reveal, rows, step, Key, Kind, Row, Step};

/// The row Slint draws for row `index` of `rows`.
fn layer_row(rows: &[Row], index: usize) -> WfLayer {
    let row = &rows[index];
    WfLayer {
        frame: row.kind == Kind::Frame,
        depth: row.depth as i32,
        title: row.title.as_str().into(),
        label: label(rows, index).into(),
        glyph: row.icon.map(icons::image).unwrap_or_default(),
        color: i32::from(row.color),
        has_children: row.has_children,
        collapsed: row.collapsed,
        selected: row.selected,
    }
}

impl App {
    /// Binds the list's model and callbacks.
    pub(in crate::workflows) fn workflows_layers_init(self: &Rc<Self>, ui: &crate::MainWindow) {
        let layers = ui.global::<WfLayers>();
        layers.set_rows(self.wf.layer_tree.model.clone().into());
        let app = self.clone();
        layers.on_opened(move || app.workflows_layers_fill());
        let app = self.clone();
        layers.on_pick(move |index, ctrl, shift| app.workflows_layers_pick(index, ctrl, shift));
        let app = self.clone();
        layers.on_fold(move |index| app.workflows_layers_fold(index));
        let app = self.clone();
        layers.on_key(move |name, ctrl, shift| app.workflows_layers_key(&name, ctrl, shift));
    }

    /// The graph or the selection changed: the list follows when it is on screen. While the
    /// Layers tab is not the one shown, or the panel is collapsed, nothing is built; the list
    /// fills itself when it comes back (`WfLayers.opened`).
    pub(in crate::workflows) fn workflows_layers_changed(&self) {
        let on_screen = self.ui.upgrade().is_some_and(|ui| {
            ui.global::<WfLayers>().get_tab() == "layers"
                && ui.global::<Workflows>().get_palette_shown()
        });
        if on_screen {
            self.workflows_layers_fill();
        }
    }

    /// Builds the rows from the open graph, the collapsed frames and the selection.
    fn workflows_layers_fill(&self) {
        let state = &self.wf.layer_tree;
        let built = {
            let open = self.wf.open.borrow();
            match open.as_ref() {
                Some(o) => {
                    // Another workflow: its frames are other frames, though their ids repeat.
                    if *state.workflow.borrow() != o.id {
                        state.workflow.replace(o.id.clone());
                        state.collapsed.borrow_mut().clear();
                        state.current.replace(None);
                    }
                    rows(
                        &o.graph,
                        senvakara_app::catalog(),
                        &state.collapsed.borrow(),
                        &self.wf.selected.borrow(),
                    )
                }
                None => Vec::new(),
            }
        };
        let drawn = (0..built.len()).map(|i| layer_row(&built, i)).collect();
        state.rows.replace(built);
        sync_rows(&state.model, drawn);
        self.workflows_layers_show_current();
    }

    /// The index of the row the keyboard is on, when that row is still in the list.
    fn workflows_layers_current(&self) -> Option<usize> {
        let state = &self.wf.layer_tree;
        let current = state.current.borrow();
        let (kind, id) = current.as_ref()?;
        state
            .rows
            .borrow()
            .iter()
            .position(|row| row.key() == (*kind, id.as_str()))
    }

    fn workflows_layers_show_current(&self) {
        let index = self.workflows_layers_current().map_or(-1, |i| i as i32);
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<WfLayers>().set_current(index);
        }
    }

    /// Puts the keyboard on row `index`; the row itself, when there is one.
    fn workflows_layers_go(&self, index: usize) -> Option<Row> {
        let row = self.wf.layer_tree.rows.borrow().get(index).cloned()?;
        self.wf
            .layer_tree
            .current
            .replace(Some((row.kind, row.id.clone())));
        Some(row)
    }

    /// A row was clicked or got Enter: its node or frame is selected the way the canvas and the
    /// Outline select (Ctrl toggles a node, Shift adds it; a frame is selected alone), and
    /// brought into view when it is not all on the canvas.
    fn workflows_layers_pick(self: &Rc<Self>, index: i32, ctrl: bool, shift: bool) {
        let Some(row) = usize::try_from(index)
            .ok()
            .and_then(|i| self.workflows_layers_go(i))
        else {
            return;
        };
        // Both end in `workflows_refresh`, which fills this list again.
        match row.kind {
            Kind::Node => self.workflows_pick_node(&row.id, ctrl, shift),
            Kind::Frame => self.workflows_pick_frame(&row.id),
        }
        // Ctrl may have taken the node out of the selection: the view stays.
        if !ctrl {
            self.workflows_layers_reveal(&row);
        }
    }

    /// Pans the canvas, at its zoom, so that the row's node or frame is in the middle, unless it
    /// is on screen already. The pan is saved with the workflow like any other.
    fn workflows_layers_reveal(self: &Rc<Self>, row: &Row) {
        let item = {
            let open = self.wf.open.borrow();
            let Some(o) = open.as_ref() else { return };
            match row.kind {
                Kind::Node => o.graph.node(&row.id).map(|n| Rect {
                    x: n.x,
                    y: n.y,
                    w: NODE_W,
                    h: NODE_H,
                }),
                Kind::Frame => groups::group(&o.graph, &row.id).map(|g| Rect {
                    x: g.x,
                    y: g.y,
                    w: g.w,
                    h: g.h,
                }),
            }
        };
        let moved = item.and_then(|item| reveal(self.wf.view.get(), self.wf.size.get(), &item));
        if let Some(view) = moved {
            self.wf.view.set(view);
            self.workflows_relayout();
            self.workflows_schedule_save();
        }
    }

    /// The chevron of row `index` was clicked: its frame is collapsed or expanded, and the
    /// keyboard goes to it (the row it was on may be hidden now).
    fn workflows_layers_fold(&self, index: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let folded = self
            .wf
            .layer_tree
            .rows
            .borrow()
            .get(index)
            .map(|row| row.collapsed);
        if let Some(folded) = folded {
            self.workflows_layers_set_folded(index, !folded);
        }
    }

    fn workflows_layers_set_folded(&self, index: usize, folded: bool) {
        let Some(row) = self.workflows_layers_go(index) else {
            return;
        };
        if row.kind != Kind::Frame || !row.has_children {
            return;
        }
        {
            let mut collapsed = self.wf.layer_tree.collapsed.borrow_mut();
            if folded {
                collapsed.insert(row.id);
            } else {
                collapsed.remove(&row.id);
            }
        }
        self.workflows_layers_fill();
    }

    /// A key on the list, by the word the view sends: "up", "down", "left", "right", "home",
    /// "end", or "select" for Enter and Space. Says whether the key was one of the list's.
    fn workflows_layers_key(self: &Rc<Self>, name: &str, ctrl: bool, shift: bool) -> bool {
        let current = self.workflows_layers_current();
        if name == "select" {
            if let Some(index) = current {
                self.workflows_layers_pick(index as i32, ctrl, shift);
            }
            return true;
        }
        let Some(key) = Key::named(name) else {
            return false;
        };
        let next = step(&self.wf.layer_tree.rows.borrow(), current, key);
        match next {
            Step::Stay => {}
            Step::To(index) => {
                self.workflows_layers_go(index);
                self.workflows_layers_show_current();
            }
            Step::Fold(index, folded) => self.workflows_layers_set_folded(index, folded),
        }
        true
    }
}
