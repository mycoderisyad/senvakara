//! The `App` methods for saved workspaces.

use crate::{workspaces, App, CmdResult, WorkspaceRecord, WorkspaceSave};

impl App {
    pub fn workspaces_list(&self) -> CmdResult<Vec<WorkspaceRecord>> {
        workspaces::workspaces_list(self)
    }

    pub fn workspace_save(&self, input: WorkspaceSave) -> CmdResult<WorkspaceRecord> {
        workspaces::workspace_save(self, input)
    }

    pub fn workspace_delete(&self, id: String) -> CmdResult<()> {
        workspaces::workspace_delete(self, id)
    }
}
