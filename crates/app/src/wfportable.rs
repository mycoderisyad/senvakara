//! Moving workflows in and out as text and adding templates (ADR-040,
//! WF-PROD-17 and WF-PROD-18). These calls take and return text: reading and
//! writing the file stays with the caller, which owns the file dialog. The
//! graph rules (no host, no secret, scripts unreviewed, new ids) live in
//! `senvakara-workflow`; this layer only loads and saves.

use crate::state::CmdResult;
use crate::workflows::{self, catalog, WorkflowView};
use crate::App;
use senvakara_core::{CoreError, ErrorCode};
use senvakara_storage::{Db, MAX_WORKFLOW_NAME_LEN};
use senvakara_workflow::{
    export_workflow, import_workflow, instantiate, templates, TemplateInfo, Workflow,
};

/// End of every exported file name.
const FILE_SUFFIX: &str = ".senvakara-workflow.json";
const MAX_FILE_STEM: usize = 60;
const IMPORTED: &str = " (imported";

/// A workflow as file text, with the name the save dialog should offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedWorkflow {
    pub suggested_file_name: String,
    pub text: String,
}

/// A file saved as a new workflow.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedWorkflow {
    pub record: WorkflowView,
    /// What to do before the first run, as short sentences.
    pub notes: Vec<String>,
}

/// A workflow after a template was added to it.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateAdded {
    pub record: WorkflowView,
    /// Ids of the nodes the template added, in the template's order.
    pub added: Vec<String>,
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

impl App {
    /// The saved workflow `workflow_id` as file text (no host, no secret).
    /// The file is read from what is saved: save pending edits first.
    pub fn workflow_export(&self, workflow_id: &str) -> CmdResult<ExportedWorkflow> {
        export_saved(&self.state.db.lock().unwrap(), workflow_id)
    }

    /// Saves the workflow in `text` as a new one and returns it with the
    /// notes for the user. Never replaces a saved workflow: a name already
    /// taken gets " (imported)" after it.
    pub fn workflow_import(&self, text: String) -> CmdResult<ImportedWorkflow> {
        import_as_new(&self.state.db.lock().unwrap(), &text)
    }

    /// The bundled templates, for the gallery.
    pub fn workflow_templates(&self) -> Vec<TemplateInfo> {
        templates(catalog())
    }

    /// Adds template `template_id` to the saved workflow `workflow_id` and
    /// saves it. `anchor` names a node to join instead of adding a machine,
    /// `origin` is where the template's top left corner goes otherwise. The
    /// workflow is read from what is saved: save pending edits first.
    pub fn workflow_template_add(
        &self,
        workflow_id: &str,
        template_id: &str,
        anchor: Option<String>,
        origin: (f32, f32),
    ) -> CmdResult<TemplateAdded> {
        add_template(
            &self.state.db.lock().unwrap(),
            workflow_id,
            template_id,
            anchor.as_deref(),
            origin,
        )
    }
}

fn export_saved(db: &Db, workflow_id: &str) -> CmdResult<ExportedWorkflow> {
    let saved = workflows::get(db, workflow_id)?;
    Ok(ExportedWorkflow {
        suggested_file_name: file_name(&saved.name),
        text: export_workflow(&saved.graph, &saved.name, catalog()),
    })
}

fn import_as_new(db: &Db, text: &str) -> CmdResult<ImportedWorkflow> {
    let imported = import_workflow(text, catalog()).map_err(|e| invalid(e.to_string()))?;
    let taken: Vec<String> = db
        .list_workflows()
        .map_err(|e| crate::state::db_err("list workflows", e))?
        .into_iter()
        .map(|r| r.name)
        .collect();
    let name = free_name(&imported.name, &taken);
    let record = workflows::save(db, None, name, &imported.workflow)?;
    Ok(ImportedWorkflow {
        record,
        notes: imported.notes,
    })
}

fn add_template(
    db: &Db,
    workflow_id: &str,
    template_id: &str,
    anchor: Option<&str>,
    origin: (f32, f32),
) -> CmdResult<TemplateAdded> {
    let saved = workflows::get(db, workflow_id)?;
    let mut graph: Workflow = saved.graph;
    let added = instantiate(template_id, &mut graph, catalog(), anchor, origin)
        .map_err(|e| invalid(e.to_string()))?;
    let record = workflows::save(db, Some(saved.id), saved.name, &graph)?;
    Ok(TemplateAdded { record, added })
}

/// A file name for a workflow: its name with letters, digits, `-` and `_`
/// kept and every other run of characters turned into one `-`, then the
/// suffix. A name Windows reserves (`con`, `nul`, ..) gets a prefix, because
/// Windows reads `con.anything` as that device.
fn file_name(name: &str) -> String {
    let mut stem = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            stem.push(c);
        } else if !stem.ends_with('-') {
            stem.push('-');
        }
    }
    let mut stem: String = stem.trim_matches('-').chars().take(MAX_FILE_STEM).collect();
    stem = stem.trim_end_matches('-').to_string();
    if stem.is_empty() {
        stem = "workflow".into();
    }
    let lower = stem.to_ascii_lowercase();
    let reserved = matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|p| {
            lower
                .strip_prefix(p)
                .is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']))
        });
    if reserved {
        stem = format!("workflow-{stem}");
    }
    format!("{stem}{FILE_SUFFIX}")
}

/// `name` when no saved workflow has it (ignoring case and edge spaces),
/// else `name (imported)`, `name (imported 2)`, .. cut to the length a name
/// may have.
fn free_name(name: &str, taken: &[String]) -> String {
    let is_taken = |candidate: &str| {
        taken
            .iter()
            .any(|t| t.trim().to_lowercase() == candidate.trim().to_lowercase())
    };
    if !is_taken(name) {
        return name.to_string();
    }
    for n in 1u32.. {
        let tail = if n == 1 {
            format!("{IMPORTED})")
        } else {
            format!("{IMPORTED} {n})")
        };
        let room = MAX_WORKFLOW_NAME_LEN.saturating_sub(tail.chars().count());
        let head: String = name.chars().take(room).collect();
        let candidate = format!("{}{tail}", head.trim_end());
        if !is_taken(&candidate) {
            return candidate;
        }
    }
    name.to_string()
}

#[cfg(test)]
mod tests;
