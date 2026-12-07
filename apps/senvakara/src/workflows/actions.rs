//! What the canvas commands do (WF-PROD-12, WF-PROD-13): select all, delete, nudge, copy, cut,
//! paste, duplicate, Esc, rename, the Hand tool and framing (WF-PROD-16), each on the whole
//! selection. A shortcut, a
//! toolbar button and the Outline all arrive here through `Workflows.command(id)`.

use std::collections::HashSet;
use std::rc::Rc;

use crate::{App, WfEdge};

use super::clipboard::Fragment;
use super::commands::{command, Command, Gesture};
use super::edit;
use super::scope::Scope;

/// How far a paste without the pointer over the canvas, or a duplicate, lands from the copied
/// nodes, in world units; each further paste of the same copy one step more.
const PASTE_OFFSET: f32 = 32.0;

/// The in-app clipboard: the copied nodes and how often they were pasted since.
#[derive(Default)]
pub(super) struct Clipboard {
    fragment: Option<Fragment>,
    pasted: u32,
}

impl Clipboard {
    /// Nothing was copied yet: Paste says why it cannot be used.
    pub(super) fn is_empty(&self) -> bool {
        self.fragment.is_none()
    }
}

impl App {
    /// Runs the command named `id`; an unknown id does nothing.
    pub(super) fn workflows_command(self: &Rc<Self>, id: &str) {
        let Some(command) = command(id) else { return };
        if self.wf.open.borrow().is_none() {
            return;
        }
        match command {
            Command::SelectAll => self.workflows_select_all(),
            Command::Copy => {
                self.workflows_copy();
            }
            Command::Cut => {
                if self.workflows_copy() {
                    self.workflows_delete_selection();
                }
            }
            Command::Paste => self.workflows_paste(),
            Command::Duplicate => self.workflows_duplicate(),
            Command::Undo => self.workflows_undo(false),
            Command::Redo => self.workflows_undo(true),
            Command::Delete => self.workflows_delete_selection(),
            Command::Escape => self.workflows_escape(),
            Command::Rename => self.workflows_rename_focus(),
            Command::Nudge(dx, dy) => self.workflows_nudge(dx, dy),
            Command::AutoLayout => self.workflows_auto_layout(),
            Command::Hand => {
                self.with_canvas(|c| c.set_hand(!c.get_hand()));
            }
            Command::Group => self.workflows_frame_selection(),
            Command::Ungroup => self.workflows_ungroup(),
            Command::Run => self.workflows_launch(Scope::Full),
            // Ctrl+Enter: the frame, the selected nodes or the one node runs alone.
            Command::RunNode => {
                let id = self.workflows_selected();
                let several = self.wf.selected.borrow().nodes().len() > 1;
                if self.wf.selected.borrow().group().is_some() {
                    self.workflows_frame_run(false);
                } else if several {
                    self.workflows_selection_run(false);
                } else if id.is_empty() {
                    self.workflows_error(
                        "Select a node, several nodes or a frame to run them on their own.",
                    );
                } else {
                    self.workflows_launch(Scope::Only(id));
                }
            }
        }
    }

    /// An Outline row was clicked or got Space: it is selected alone, toggled with Ctrl
    /// (`toggle`) or added with Shift (`add`).
    pub(super) fn workflows_pick_node(self: &Rc<Self>, id: &str, toggle: bool, add: bool) {
        self.workflows_change_selection(|selection| {
            if toggle || add {
                selection.press(id, toggle, add);
            } else {
                selection.only(id);
            }
        });
    }

    fn workflows_select_all(self: &Rc<Self>) {
        let ids: Vec<String> = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| o.graph.nodes.iter().map(|n| n.id.clone()).collect())
            .unwrap_or_default();
        self.workflows_change_selection(|selection| {
            selection.replace(ids.iter().map(String::as_str))
        });
    }

    /// Deletes the selected nodes with their connections as one change, or the selected
    /// connection, or the selected frame alone (its nodes stay).
    pub(super) fn workflows_delete_selection(self: &Rc<Self>) {
        if self.wf.selected.borrow().group().is_some() {
            self.workflows_ungroup();
            return;
        }
        let (ids, edge) = {
            let selection = self.wf.selected.borrow();
            (
                selection.nodes().to_vec(),
                selection
                    .edge()
                    .map(|(f, t)| (f.to_string(), t.to_string())),
            )
        };
        if !ids.is_empty() {
            self.workflows_edit(|wf| ids.iter().for_each(|id| edit::delete_node(wf, id)));
        } else if let Some((from, to)) = edge {
            self.workflows_link_remove(&from, &to);
        } else {
            return;
        }
        let (nodes, edges): (HashSet<String>, HashSet<(String, String)>) = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| {
                (
                    o.graph.nodes.iter().map(|n| n.id.clone()).collect(),
                    o.graph
                        .edges
                        .iter()
                        .map(|e| (e.from.clone(), e.to.clone()))
                        .collect(),
                )
            })
            .unwrap_or_default();
        self.workflows_change_selection(|selection| {
            selection.retain(|id| nodes.contains(id));
            selection.retain_edge(|from, to| edges.contains(&(from.to_string(), to.to_string())));
        });
    }

    /// Moves the selected cards by (`dx`, `dy`) world units. Nudges of the same cards one after
    /// another undo as one step.
    fn workflows_nudge(self: &Rc<Self>, dx: f32, dy: f32) {
        let ids = self.wf.selected.borrow().nodes().to_vec();
        if ids.is_empty() {
            return;
        }
        let key = format!("nudge:{}", ids.join(","));
        self.workflows_edit_as(Some(&key), |wf| {
            for id in &ids {
                if let Some((x, y)) = wf.node(id).map(|n| (n.x, n.y)) {
                    edit::move_node(wf, id, x + dx, y + dy);
                }
            }
        });
        self.workflows_relayout();
    }

    /// Copies the selected nodes to the in-app clipboard; false when no node is selected.
    fn workflows_copy(&self) -> bool {
        let fragment = self.workflows_fragment();
        let copied = fragment.is_some();
        if copied {
            *self.wf.clipboard.borrow_mut() = Clipboard {
                fragment,
                pasted: 0,
            };
        }
        copied
    }

    fn workflows_fragment(&self) -> Option<Fragment> {
        let ids = self.wf.selected.borrow().nodes().to_vec();
        let open = self.wf.open.borrow();
        Fragment::copy(&open.as_ref()?.graph, senvakara_app::catalog(), &ids)
    }

    /// Pastes the clipboard at the pointer when it is over the canvas, else a step down and to
    /// the right of where the nodes were copied from.
    fn workflows_paste(self: &Rc<Self>) {
        let (fragment, pasted) = {
            let mut clipboard = self.wf.clipboard.borrow_mut();
            let Some(fragment) = clipboard.fragment.clone() else {
                return;
            };
            clipboard.pasted += 1;
            (fragment, clipboard.pasted)
        };
        let pointer = self
            .with_canvas(|c| {
                c.get_pointer_in()
                    .then(|| (c.get_pointer_x(), c.get_pointer_y()))
            })
            .flatten();
        let at = match pointer {
            Some((x, y)) => self.wf.view.get().to_world(x, y),
            None => {
                let (x, y) = fragment.origin();
                let shift = PASTE_OFFSET * pasted as f32;
                (x + shift, y + shift)
            }
        };
        self.workflows_place(&fragment, at);
    }

    /// Copies the selected nodes next to themselves, without touching the clipboard.
    fn workflows_duplicate(self: &Rc<Self>) {
        let Some(fragment) = self.workflows_fragment() else {
            return;
        };
        let (x, y) = fragment.origin();
        self.workflows_place(&fragment, (x + PASTE_OFFSET, y + PASTE_OFFSET));
    }

    /// Adds `fragment` at world `at` as one change and selects what was added.
    fn workflows_place(self: &Rc<Self>, fragment: &Fragment, at: (f32, f32)) {
        let mut result = Ok(Vec::new());
        self.workflows_edit(|wf| result = fragment.paste(wf, at));
        match result {
            Ok(ids) => self.workflows_change_selection(|selection| {
                selection.replace(ids.iter().map(String::as_str))
            }),
            Err(text) => self.workflows_error(&text),
        }
    }

    /// Esc: cancels the gesture in progress, else clears the selection.
    fn workflows_escape(self: &Rc<Self>) {
        let gesture = self
            .with_canvas(|c| {
                let gesture = Gesture::of(&c.get_gesture());
                c.set_gesture("".into());
                c.set_marquee_shown(false);
                gesture
            })
            .unwrap_or(Gesture::None);
        match gesture {
            Gesture::Drag => self.workflows_drag_cancel(),
            Gesture::Pan => self.workflows_pan_cancel(),
            // Slint draws a resize until the release, and stops once the gesture is cleared.
            Gesture::Marquee | Gesture::Resize => {}
            Gesture::Link => self.with_view(|v| v.set_preview(WfEdge::default())),
            Gesture::None => {
                if !self.wf.selected.borrow().is_empty() {
                    self.workflows_change_selection(|selection| selection.clear());
                }
            }
        }
    }

    /// F2: shows the inspector and puts the cursor in the selected node's or frame's title
    /// field.
    fn workflows_rename_focus(&self) {
        if self.workflows_selected().is_empty() && self.wf.selected.borrow().group().is_none() {
            return;
        }
        self.with_view(|v| {
            v.set_inspector_shown(true);
            v.set_rename_pending(true);
        });
    }
}
