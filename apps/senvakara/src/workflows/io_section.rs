//! Outputs and inputs between nodes in the inspector (WF-PROD-34, WF-PROD-35). A node's Outputs
//! are the values it prints as `SV_OUT <name> <value>`: those its manifest declares and those a
//! run printed, each with its last value. They are asked from the backend when a node is selected
//! and after a run ends (`workflow_node_outputs`), never on a timer; until an answer comes the
//! manifest's own list is shown. Its Inputs are the values it takes from earlier nodes; the Add
//! input form checks the rules of `inputs.rs` and every change is one undoable edit of the graph
//! (`workflows_edit`), saved like any other.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use senvakara_app::workflow::{Node, SOURCE_INPUT};
use senvakara_app::{CmdResult, OutputSpec};
use slint::{ModelRc, SharedString, VecModel};

use super::copy_node::{self, HostPick};
use super::inputs;
use crate::run::shown_value;
use crate::{App, WfInput, WfLive, WfOutput};

/// Characters of an output's summary kept in the value picker.
const PICKER_SUMMARY: usize = 48;

/// The fetched outputs and the Add input form's picker contents.
#[derive(Default)]
pub struct State {
    /// What `workflow_node_outputs` last said, by node id.
    outputs: RefCell<HashMap<String, Vec<OutputSpec>>>,
    /// Nodes whose outputs are being asked for.
    busy: RefCell<HashSet<String>>,
    /// The key whose value was copied last.
    copied: RefCell<String>,
    /// The nodes behind the "Read from" picker, after its first entry.
    form_nodes: RefCell<Vec<String>>,
    /// The values behind the "Value" picker, after its first entry.
    form_keys: RefCell<Vec<String>>,
    /// The node the form is about: another node empties it.
    form_for: RefCell<String>,
}

/// "key, what it is" for the value picker, the description cut short.
fn key_label(spec: &OutputSpec) -> String {
    if spec.summary.is_empty() {
        return spec.key.clone();
    }
    let mut summary: String = spec.summary.chars().take(PICKER_SUMMARY).collect();
    if spec.summary.chars().count() > PICKER_SUMMARY {
        summary.push_str("...");
    }
    format!("{}, {summary}", spec.key)
}

impl App {
    /// The outputs of node `id` as far as known: what the backend last said, else what its
    /// manifest declares.
    pub(super) fn workflows_known_outputs(&self, id: &str) -> Vec<OutputSpec> {
        if let Some(found) = self.wf.io.outputs.borrow().get(id) {
            return found.clone();
        }
        match self.wf.open.borrow().as_ref() {
            Some(o) => inputs::declared_outputs(&o.graph, senvakara_app::catalog(), id),
            None => Vec::new(),
        }
    }

    /// The "Copy from host" choices and the text a bound source path shows, for the settings of
    /// `node`.
    pub(super) fn workflows_field_extras(&self, node: &Node) -> (HostPick, String) {
        let catalog = senvakara_app::catalog();
        let open = self.wf.open.borrow();
        let Some(o) = open.as_ref() else {
            return (HostPick::default(), String::new());
        };
        let machines = self.wf.machines.borrow();
        let pick = copy_node::host_choices(&o.graph, catalog, &node.id, |host| {
            machines.hosts.get(host).map(|m| m.name.clone())
        });
        let bound = node
            .inputs
            .get(SOURCE_INPUT)
            .map(|source| inputs::source_text(&o.graph, catalog, source))
            .unwrap_or_default();
        (pick, bound)
    }

    /// Fills the Outputs and Inputs sections for the selected node; both are hidden for a host,
    /// a device and this PC, which print and read nothing.
    pub(super) fn workflows_fill_io(&self, node: &Node) {
        let catalog = senvakara_app::catalog();
        if catalog.get(&node.module).is_none_or(|m| m.is_anchor()) {
            self.with_live(|l| {
                l.set_outputs_shown(false);
                l.set_inputs_shown(false);
            });
            return;
        }
        let specs = self.workflows_known_outputs(&node.id);
        let copied = self.wf.io.copied.borrow().clone();
        let out_rows: Vec<WfOutput> = specs
            .iter()
            .map(|s| WfOutput {
                key: s.key.as_str().into(),
                summary: s.summary.as_str().into(),
                value: s
                    .last_value
                    .as_deref()
                    .map(shown_value)
                    .unwrap_or_default()
                    .into(),
                produced: s.last_value.is_some(),
            })
            .collect();
        let out_note = if specs.is_empty() {
            "This node prints no values yet. A script can print one with SV_OUT name value, and a later node can read it."
        } else {
            ""
        };
        let (upstream, in_rows) = match self.wf.open.borrow().as_ref() {
            Some(o) => (
                inputs::upstream_nodes(&o.graph, catalog, &node.id),
                node.inputs
                    .iter()
                    .map(|(name, source)| WfInput {
                        name: name.as_str().into(),
                        source: inputs::source_text(&o.graph, catalog, source).into(),
                        variable: inputs::variable(name).into(),
                    })
                    .collect::<Vec<_>>(),
            ),
            None => (Vec::new(), Vec::new()),
        };
        // Another node, or an upstream that went away: the form starts again.
        let io = &self.wf.io;
        let changed = *io.form_for.borrow() != node.id;
        let ids: Vec<String> = upstream.iter().map(|(id, _)| id.clone()).collect();
        let picked = self.with_live_get(|l| l.get_form_node());
        let stale = usize::try_from(picked).is_ok_and(|p| p > ids.len());
        if changed || stale {
            *io.form_for.borrow_mut() = node.id.clone();
            self.workflows_form_reset();
        }
        *io.form_nodes.borrow_mut() = ids;
        let mut names: Vec<SharedString> = Vec::new();
        if !upstream.is_empty() {
            names.push("Choose a node".into());
            names.extend(
                upstream
                    .iter()
                    .map(|(_, label)| SharedString::from(label.as_str())),
            );
        }
        let hint = if upstream.is_empty() {
            "Connect this node after the one whose output it needs."
        } else {
            ""
        };
        self.with_live(|l| {
            l.set_outputs_shown(true);
            l.set_outputs(ModelRc::new(VecModel::from(out_rows)));
            l.set_outputs_note(out_note.into());
            l.set_outputs_copied(copied.into());
            l.set_inputs_shown(true);
            l.set_inputs(ModelRc::new(VecModel::from(in_rows)));
            l.set_input_nodes(ModelRc::new(VecModel::from(names)));
            l.set_input_hint(hint.into());
        });
        self.workflows_fill_keys();
    }

    /// The "Value" picker for the node picked in "Read from".
    fn workflows_fill_keys(&self) {
        let picked = self.with_live_get(|l| l.get_form_node());
        let source = usize::try_from(picked)
            .ok()
            .and_then(|p| p.checked_sub(1))
            .and_then(|i| self.wf.io.form_nodes.borrow().get(i).cloned());
        let specs = source
            .map(|id| self.workflows_known_outputs(&id))
            .unwrap_or_default();
        *self.wf.io.form_keys.borrow_mut() = specs.iter().map(|s| s.key.clone()).collect();
        let mut names: Vec<SharedString> = Vec::new();
        if !specs.is_empty() {
            names.push("Choose a value".into());
            names.extend(specs.iter().map(|s| SharedString::from(key_label(s))));
        }
        self.with_live(|l| l.set_input_keys(ModelRc::new(VecModel::from(names))));
    }

    /// Runs `f` on the `WfLive` global and returns what it gives, or the default when the window
    /// is gone.
    fn with_live_get<T: Default>(&self, f: impl FnOnce(&WfLive<'_>) -> T) -> T {
        use slint::ComponentHandle;
        self.ui
            .upgrade()
            .map(|ui| f(&ui.global::<WfLive>()))
            .unwrap_or_default()
    }

    fn workflows_form_reset(&self) {
        self.with_live(|l| {
            l.set_form_name(SharedString::new());
            l.set_form_node(0);
            l.set_form_key(0);
            l.set_form_free_key(SharedString::new());
            l.set_form_error(SharedString::new());
            l.set_form_variable(SharedString::new());
        });
    }

    /// A node was selected: its outputs are asked for (an action node only).
    pub(super) fn workflows_outputs_on_select(self: &Rc<Self>) {
        let node = self.workflows_selected();
        self.workflows_outputs_fetch(&node);
    }

    /// A run or an action ended: what was fetched is old, and the selected node's outputs are
    /// asked for again.
    pub(super) fn workflows_outputs_after_run(self: &Rc<Self>) {
        self.wf.io.outputs.borrow_mut().clear();
        self.workflows_outputs_on_select();
    }

    /// Asks the backend for the outputs of `node`, once at a time. The call runs off the UI
    /// thread; it reads the saved workflow, so a node added a moment ago keeps its manifest's
    /// list until the next ask.
    fn workflows_outputs_fetch(self: &Rc<Self>, node: &str) {
        let catalog = senvakara_app::catalog();
        let asked = self.wf.open.borrow().as_ref().and_then(|o| {
            let n = o.graph.node(node)?;
            let action = catalog.get(&n.module).is_some_and(|m| !m.is_anchor());
            action.then(|| o.id.clone())
        });
        let Some(workflow_id) = asked else { return };
        if !self.wf.io.busy.borrow_mut().insert(node.to_string()) {
            return;
        }
        let backend = self.backend.clone();
        let (w, n) = (workflow_id.clone(), node.to_string());
        let key = node.to_string();
        self.run(
            async move { backend.workflow_node_outputs(&w, &n) },
            move |app, result| app.workflows_outputs_arrived(&workflow_id, &key, result),
        );
    }

    fn workflows_outputs_arrived(
        self: &Rc<Self>,
        workflow_id: &str,
        node: &str,
        result: CmdResult<Vec<OutputSpec>>,
    ) {
        self.wf.io.busy.borrow_mut().remove(node);
        if self.wf.open.borrow().as_ref().map(|o| o.id.as_str()) != Some(workflow_id) {
            return;
        }
        // An error leaves what the manifest declares: the node may not be saved yet.
        if let Ok(specs) = result {
            self.wf
                .io
                .outputs
                .borrow_mut()
                .insert(node.to_string(), specs);
            self.workflows_fill_inspector(false);
        }
    }

    /// The workflow changed: nothing fetched for the old one is shown any more.
    pub(super) fn workflows_io_forget(&self) {
        self.wf.io.outputs.borrow_mut().clear();
        self.wf.io.busy.borrow_mut().clear();
        self.wf.io.copied.borrow_mut().clear();
        self.wf.io.form_for.borrow_mut().clear();
    }

    /// Copy beside an output: its last value goes to the clipboard whole.
    fn workflows_copy_output(self: &Rc<Self>, key: &str) {
        let node = self.workflows_selected();
        let value = self
            .workflows_known_outputs(&node)
            .into_iter()
            .find(|s| s.key == key)
            .and_then(|s| s.last_value);
        let Some(value) = value else { return };
        let copied = arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(value))
            .is_ok();
        *self.wf.io.copied.borrow_mut() = if copied {
            key.to_string()
        } else {
            String::new()
        };
        if !copied {
            self.workflows_error("The value could not be copied to the clipboard.");
        }
        self.workflows_fill_inspector(false);
    }

    /// The name field of the Add input form was edited: what is wrong with it, and the variable
    /// the script would read.
    fn workflows_input_name_edited(&self, name: &str) {
        let taken = {
            let selected = self.workflows_selected();
            self.wf
                .open
                .borrow()
                .as_ref()
                .and_then(|o| o.graph.node(&selected).map(|n| n.inputs.clone()))
                .unwrap_or_default()
        };
        // An empty field is not nagged about; Add says what is missing.
        let problem = if name.is_empty() {
            None
        } else {
            inputs::name_problem(name, &taken)
        };
        let variable = if name.is_empty() || problem.is_some() {
            String::new()
        } else {
            inputs::variable(name)
        };
        self.with_live(|l| {
            l.set_form_error(problem.unwrap_or_default().into());
            l.set_form_variable(variable.into());
        });
    }

    /// A node was picked in "Read from": its values are offered, asked for if not known yet.
    fn workflows_input_node_picked(self: &Rc<Self>, index: i32) {
        self.with_live(|l| {
            l.set_form_key(0);
            l.set_form_free_key(SharedString::new());
        });
        self.workflows_fill_keys();
        let source = usize::try_from(index)
            .ok()
            .and_then(|p| p.checked_sub(1))
            .and_then(|i| self.wf.io.form_nodes.borrow().get(i).cloned());
        if let Some(source) = source {
            if !self.wf.io.outputs.borrow().contains_key(&source) {
                self.workflows_outputs_fetch(&source);
            }
        }
    }

    /// Add input: stored as one undoable edit when the form passes the rules.
    fn workflows_input_add(self: &Rc<Self>) {
        let id = self.workflows_selected();
        let (name, node, key, free) = self.with_live_get(|l| {
            (
                l.get_form_name().to_string(),
                l.get_form_node(),
                l.get_form_key(),
                l.get_form_free_key().to_string(),
            )
        });
        let from = usize::try_from(node)
            .ok()
            .and_then(|p| p.checked_sub(1))
            .and_then(|i| self.wf.io.form_nodes.borrow().get(i).cloned())
            .unwrap_or_default();
        let key = if free.trim().is_empty() {
            usize::try_from(key)
                .ok()
                .and_then(|p| p.checked_sub(1))
                .and_then(|i| self.wf.io.form_keys.borrow().get(i).cloned())
                .unwrap_or_default()
        } else {
            free.trim().to_string()
        };
        let catalog = senvakara_app::catalog();
        // Checked on a copy first, so a refused input is not an empty undo step.
        let checked = match self.wf.open.borrow().as_ref() {
            Some(o) => inputs::add_input(&mut o.graph.clone(), catalog, &id, &name, &from, &key),
            None => return,
        };
        if let Err(problem) = checked {
            self.with_live(|l| l.set_form_error(problem.into()));
            return;
        }
        self.workflows_edit(|wf| {
            let _ = inputs::add_input(wf, catalog, &id, &name, &from, &key);
        });
        self.workflows_form_reset();
        self.workflows_refresh(true);
    }

    /// Remove beside an input.
    fn workflows_input_remove(self: &Rc<Self>, name: &str) {
        let id = self.workflows_selected();
        self.workflows_edit(|wf| inputs::remove_input(wf, &id, name));
        self.workflows_refresh(true);
    }

    /// "Use an input" under a setting: the Add input form starts with the name the backend
    /// expects for it.
    fn workflows_field_bind(self: &Rc<Self>, name: &str) {
        if name != SOURCE_INPUT {
            return;
        }
        self.with_live(|l| l.set_form_name(SOURCE_INPUT.into()));
        self.workflows_input_name_edited(SOURCE_INPUT);
    }

    /// "Type a path instead": the input that stood for the setting goes.
    fn workflows_field_unbind(self: &Rc<Self>, name: &str) {
        if name == SOURCE_INPUT {
            self.workflows_input_remove(name);
        }
    }

    /// Wires the callbacks of the Outputs and Inputs sections.
    pub(super) fn workflows_io_wire(self: &Rc<Self>, l: &WfLive<'_>) {
        let app = self.clone();
        l.on_copy_output(move |key| app.workflows_copy_output(&key));
        let app = self.clone();
        l.on_input_name_edited(move |name| app.workflows_input_name_edited(&name));
        let app = self.clone();
        l.on_input_node_picked(move |index| app.workflows_input_node_picked(index));
        let app = self.clone();
        l.on_input_add(move || app.workflows_input_add());
        let app = self.clone();
        l.on_input_remove(move |name| app.workflows_input_remove(&name));
        let app = self.clone();
        l.on_field_bind(move |name| app.workflows_field_bind(&name));
        let app = self.clone();
        l.on_field_unbind(move |name| app.workflows_field_unbind(&name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(key: &str, summary: &str) -> OutputSpec {
        OutputSpec {
            key: key.into(),
            summary: summary.into(),
            last_value: None,
        }
    }

    #[test]
    fn a_value_is_offered_as_its_key_and_a_short_description() {
        assert_eq!(key_label(&spec("path", "")), "path");
        assert_eq!(
            key_label(&spec("path", "The full path of the copy.")),
            "path, The full path of the copy."
        );
        let long = key_label(&spec("path", &"w".repeat(80)));
        assert!(long.starts_with("path, "));
        assert!(long.ends_with("..."));
        assert_eq!(long.chars().count(), "path, ".len() + PICKER_SUMMARY + 3);
    }
}
