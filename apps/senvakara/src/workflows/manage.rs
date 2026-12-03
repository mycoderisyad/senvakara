//! The "More" menu of the Workflows toolbar (WF-PROD-19): Rename, Duplicate, Templates, Import,
//! Export and Delete. This file holds the menu itself, with the reason each entry cannot be
//! used, the rename dialog, Duplicate and the one-line notes; Import and Export are in
//! `transfer.rs`, the template gallery in `gallery.rs`.

use std::rc::Rc;

use slint::{Model, SharedString};

use crate::inventory::friendly;
use crate::{App, Pane, WfManageItem, WfTemplate, Workflows};

/// Longest workflow name the store accepts (`MAX_WORKFLOW_NAME_LEN` in the storage crate).
const MAX_NAME_LEN: usize = 120;

const NEEDS_OPEN: &str = "Open or create a workflow first.";
const BUSY: &str = "Wait for the import, export or copy that is running to finish.";
const RUN_ACTIVE: &str = "A run is active. Wait for it to finish, or stop it, first.";

/// What decides which entries of the menu can be used.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct MenuFacts {
    pub open: bool,
    pub run_active: bool,
    /// An import, an export or a copy is being worked on in the background.
    pub busy: bool,
}

/// One entry of the menu; `reason` is empty when it can be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub id: &'static str,
    pub label: &'static str,
    pub reason: &'static str,
    pub danger: bool,
}

/// The entries in menu order, each with the reason it cannot be used right now.
pub(super) fn menu_items(facts: &MenuFacts) -> Vec<Entry> {
    let needs_open = if facts.open { "" } else { NEEDS_OPEN };
    let wait = if facts.busy { BUSY } else { "" };
    let first = |a: &'static str, b: &'static str| if a.is_empty() { b } else { a };
    let entry = |id, label, reason, danger| Entry {
        id,
        label,
        reason,
        danger,
    };
    vec![
        entry("rename", "Rename...", needs_open, false),
        entry(
            "duplicate",
            "Duplicate workflow",
            first(needs_open, wait),
            false,
        ),
        // Templates also start a new workflow, so they need no open one.
        entry("templates", "Templates...", "", false),
        entry("import", "Import...", wait, false),
        entry("export", "Export...", first(needs_open, wait), false),
        entry(
            "delete",
            "Delete workflow",
            first(needs_open, if facts.run_active { RUN_ACTIVE } else { "" }),
            true,
        ),
    ]
}

/// Why `text` cannot be the name of a workflow whose neighbours are named `others`, or None.
pub(super) fn name_problem(text: &str, others: &[String]) -> Option<&'static str> {
    let name = text.trim();
    if name.is_empty() {
        Some("A workflow needs a name.")
    } else if name.chars().count() > MAX_NAME_LEN {
        Some("Use at most 120 characters.")
    } else if is_taken(others, name) {
        Some("Another workflow already has this name.")
    } else {
        None
    }
}

fn is_taken(taken: &[String], name: &str) -> bool {
    let name = name.trim().to_lowercase();
    taken.iter().any(|t| t.trim().to_lowercase() == name)
}

/// `name` and `tail` as one name, with `name` cut so the whole fits what the store accepts.
fn with_tail(name: &str, tail: &str) -> String {
    let room = MAX_NAME_LEN.saturating_sub(tail.chars().count());
    let head: String = name.chars().take(room).collect();
    format!("{}{tail}", head.trim_end())
}

/// The first of the numbered candidates that no workflow in `taken` has.
fn first_free(name: &str, taken: &[String], candidate: impl Fn(u32) -> String) -> String {
    (1u32..)
        .map(candidate)
        .find(|c| !is_taken(taken, c))
        .unwrap_or_else(|| name.to_string())
}

/// The name of a copy: "Web copy", then "Web copy 2", "Web copy 3", .. (the next free one).
pub(super) fn copy_name(name: &str, taken: &[String]) -> String {
    first_free(name, taken, |n| {
        with_tail(
            name,
            &if n == 1 {
                " copy".to_string()
            } else {
                format!(" copy {n}")
            },
        )
    })
}

/// The name of a workflow made from a template: the template's name, then "Name 2", "Name 3".
pub(super) fn template_name(name: &str, taken: &[String]) -> String {
    first_free(name, taken, |n| {
        with_tail(
            name,
            &if n == 1 {
                String::new()
            } else {
                format!(" {n}")
            },
        )
    })
}

impl App {
    /// Binds the models of the management UI; called once from `init_workflows`.
    pub(super) fn workflows_manage_init(&self, w: &Workflows<'_>) {
        w.set_manage_items(self.wf.manage_items.clone().into());
        w.set_templates(self.wf.templates.clone().into());
        w.set_import_notes(self.wf.import_notes.clone().into());
    }

    /// A run of any workflow is still going (its tab is open and not finished).
    fn workflows_run_active(&self) -> bool {
        self.sessions
            .borrow()
            .iter()
            .any(|pane| matches!(pane, Pane::Run(run) if run.running()))
    }

    fn workflows_manage_facts(&self) -> MenuFacts {
        MenuFacts {
            open: self.wf.open.borrow().is_some(),
            run_active: self.workflows_run_active(),
            busy: self.wf.busy.get(),
        }
    }

    /// The menu is about to open: its entries as they are right now.
    pub(super) fn workflows_manage_open(&self) {
        let rows: Vec<WfManageItem> = menu_items(&self.workflows_manage_facts())
            .into_iter()
            .map(|e| WfManageItem {
                id: e.id.into(),
                label: e.label.into(),
                reason: e.reason.into(),
                danger: e.danger,
            })
            .collect();
        self.wf.manage_items.set_vec(rows);
    }

    /// A menu entry was chosen. An entry that cannot be used is refused again here, so a screen
    /// reader or a stale pop-up cannot get around its reason.
    pub(super) fn workflows_manage(self: &Rc<Self>, id: &str) {
        let usable = menu_items(&self.workflows_manage_facts())
            .iter()
            .any(|e| e.id == id && e.reason.is_empty());
        if !usable {
            return;
        }
        self.workflows_error("");
        match id {
            "rename" => self.workflows_rename_open(),
            "duplicate" => self.workflows_copy_open(),
            "templates" => self.workflows_templates_open(),
            "import" => self.workflows_import_pick(),
            "export" => self.workflows_export(),
            "delete" => self.workflows_remove_ask(),
            _ => {}
        }
    }

    /// Opens the dialog `name` (or closes with ""), with a sentence about its last action.
    pub(super) fn workflows_dialog(&self, name: &str, error: &str) {
        self.with_view(|v| {
            v.set_dialog_error(error.into());
            v.set_dialog(name.into());
        });
    }

    pub(super) fn workflows_dialog_close(&self) {
        self.workflows_dialog("", "");
        self.with_view(|v| v.set_dialog_busy(false));
    }

    fn workflows_rename_open(&self) {
        let Some(name) = self.wf.open.borrow().as_ref().map(|o| o.name.clone()) else {
            return;
        };
        self.with_view(|v| v.set_rename_text(name.into()));
        self.workflows_dialog("rename", "");
    }

    /// The Rename dialog was confirmed.
    pub(super) fn workflows_rename_apply(self: &Rc<Self>, text: &str) {
        let Some((id, current)) = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| (o.id.clone(), o.name.clone()))
        else {
            return;
        };
        let others = self.workflows_names_except(&id);
        if let Some(problem) = name_problem(text, &others) {
            self.workflows_dialog("rename", problem);
            return;
        }
        if text.trim() != current {
            self.workflows_rename(text);
        }
        self.workflows_dialog_close();
    }

    /// The names of every saved workflow but `id`.
    fn workflows_names_except(&self, id: &str) -> Vec<String> {
        self.wf
            .list
            .borrow()
            .iter()
            .filter(|(i, _)| i != id)
            .map(|(_, n)| n.clone())
            .collect()
    }

    /// The names of every saved workflow.
    pub(super) fn workflows_names(&self) -> Vec<String> {
        self.wf
            .list
            .borrow()
            .iter()
            .map(|(_, n)| n.clone())
            .collect()
    }

    /// Saves a copy of the open workflow, as it is on the canvas, under "<name> copy" and opens
    /// it. It is a new workflow like any other (new id from the store); node ids only have to
    /// be unique inside one workflow, so they stay.
    fn workflows_copy_open(self: &Rc<Self>) {
        let Some((_, name, graph)) = self.workflows_snapshot() else {
            return;
        };
        let copy = copy_name(&name, &self.workflows_names());
        self.wf.busy.set(true);
        let backend = self.backend.clone();
        self.run(
            async move { backend.workflow_save(None, copy, &graph) },
            |app, result| {
                app.wf.busy.set(false);
                match result {
                    Ok(saved) => {
                        app.workflows_reload(Some(saved.id));
                        app.workflows_note(&format!("Saved a copy as \"{}\".", saved.name));
                    }
                    Err(error) => app.workflows_error(&friendly(&error)),
                }
            },
        );
    }

    /// The line under the toolbar that says what an export, import or copy did; "" removes it.
    pub(super) fn workflows_note(&self, text: &str) {
        let text = SharedString::from(text);
        self.with_view(|v| v.set_note(text));
    }

    /// Another workflow opened: what was said about the old one goes.
    pub(super) fn workflows_manage_forget(&self) {
        self.workflows_note("");
        self.wf.import_notes.set_vec(Vec::<SharedString>::new());
    }

    /// Fills the notes of an imported workflow, one sentence each.
    pub(super) fn workflows_import_notes(&self, notes: Vec<String>) {
        self.wf.import_notes.set_vec(
            notes
                .into_iter()
                .map(SharedString::from)
                .collect::<Vec<_>>(),
        );
    }

    pub(super) fn workflows_import_note_dismiss(&self, index: i32) {
        let model = &self.wf.import_notes;
        if index >= 0 && (index as usize) < model.row_count() {
            model.remove(index as usize);
        }
    }
}

/// The gallery's rows from the backend's template list.
pub(super) fn template_rows(infos: &[senvakara_app::workflow::TemplateInfo]) -> Vec<WfTemplate> {
    infos
        .iter()
        .map(|t| WfTemplate {
            id: t.id.as_str().into(),
            name: t.name.as_str().into(),
            summary: t.summary.as_str().into(),
            category: t.category.as_str().into(),
            size: if t.nodes == 1 {
                "1 node".into()
            } else {
                format!("{} nodes", t.nodes).into()
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason_of(items: &[Entry], id: &str) -> &'static str {
        items.iter().find(|e| e.id == id).unwrap().reason
    }

    #[test]
    fn the_menu_lists_six_entries_in_order() {
        let ids: Vec<&str> = menu_items(&MenuFacts {
            open: true,
            ..MenuFacts::default()
        })
        .iter()
        .map(|e| e.id)
        .collect();
        assert_eq!(
            ids,
            [
                "rename",
                "duplicate",
                "templates",
                "import",
                "export",
                "delete"
            ]
        );
    }

    #[test]
    fn with_a_workflow_open_every_entry_can_be_used() {
        let items = menu_items(&MenuFacts {
            open: true,
            ..MenuFacts::default()
        });
        assert!(items.iter().all(|e| e.reason.is_empty()));
        assert!(items.last().unwrap().danger);
    }

    #[test]
    fn without_a_workflow_only_templates_and_import_work_and_the_rest_say_why() {
        let items = menu_items(&MenuFacts::default());
        for id in ["rename", "duplicate", "export", "delete"] {
            assert_eq!(reason_of(&items, id), NEEDS_OPEN, "{id}");
        }
        assert_eq!(reason_of(&items, "templates"), "");
        assert_eq!(reason_of(&items, "import"), "");
    }

    #[test]
    fn an_active_run_blocks_only_delete() {
        let items = menu_items(&MenuFacts {
            open: true,
            run_active: true,
            busy: false,
        });
        assert_eq!(reason_of(&items, "delete"), RUN_ACTIVE);
        assert_eq!(items.iter().filter(|e| !e.reason.is_empty()).count(), 1);
    }

    #[test]
    fn a_transfer_in_progress_blocks_the_entries_that_would_start_another() {
        let items = menu_items(&MenuFacts {
            open: true,
            busy: true,
            ..MenuFacts::default()
        });
        for id in ["duplicate", "import", "export"] {
            assert_eq!(reason_of(&items, id), BUSY, "{id}");
        }
        assert_eq!(reason_of(&items, "rename"), "");
    }

    #[test]
    fn names_must_be_new_not_empty_and_not_too_long() {
        let others = vec!["Web".to_string(), "Db".to_string()];
        assert_eq!(
            name_problem("  ", &others),
            Some("A workflow needs a name.")
        );
        assert_eq!(
            name_problem(" web ", &others),
            Some("Another workflow already has this name.")
        );
        assert_eq!(
            name_problem(&"n".repeat(121), &others),
            Some("Use at most 120 characters.")
        );
        assert_eq!(name_problem(&"n".repeat(120), &others), None);
        assert_eq!(name_problem("Mail", &others), None);
    }

    #[test]
    fn a_copy_takes_the_next_free_name() {
        let mut taken = vec!["Web".to_string()];
        assert_eq!(copy_name("Web", &taken), "Web copy");
        taken.push("web COPY".to_string());
        assert_eq!(copy_name("Web", &taken), "Web copy 2");
        taken.push("Web copy 2".to_string());
        assert_eq!(copy_name("Web", &taken), "Web copy 3");
        assert_eq!(copy_name("Web copy", &taken), "Web copy copy");
    }

    #[test]
    fn a_long_name_is_cut_so_the_copy_still_fits() {
        let name = "w".repeat(120);
        let copy = copy_name(&name, std::slice::from_ref(&name));
        assert_eq!(copy.chars().count(), 120);
        assert!(copy.ends_with(" copy"));
        let again = copy_name(&name, &[name.clone(), copy.clone()]);
        assert_ne!(again, copy);
        assert!(again.ends_with(" copy 2"));
        assert_eq!(again.chars().count(), 120);
    }

    #[test]
    fn a_workflow_from_a_template_is_named_after_it_and_numbered_when_taken() {
        assert_eq!(template_name("Docker host", &[]), "Docker host");
        let taken = vec!["docker host".to_string()];
        assert_eq!(template_name("Docker host", &taken), "Docker host 2");
        let taken = vec!["Docker host".to_string(), "Docker host 2".to_string()];
        assert_eq!(template_name("Docker host", &taken), "Docker host 3");
    }
}
