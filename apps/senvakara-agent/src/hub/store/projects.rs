//! Error projects and their public keys.

use rusqlite::params;
use senvakara_monitor_core::envelope::ProjectKey;
use senvakara_monitor_core::protocol::ProjectRow;

use super::{HubStore, Result};

impl HubStore {
    /// Creates a project with its first key; returns its id.
    pub(crate) fn create_project(&mut self, name: &str, key: &str, now_ms: i64) -> Result<i64> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO projects (name, created_ms) VALUES (?1, ?2)",
            params![name, now_ms],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO project_keys (public_key, project_id, created_ms) VALUES (?1, ?2, ?3)",
            params![key, id, now_ms],
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub(crate) fn project_count(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM projects", [], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Every project with its keys, oldest first.
    pub(crate) fn projects(&self) -> Result<Vec<ProjectRow>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, name, created_ms FROM projects ORDER BY id")?;
        let rows = stmt.query_map([], |row| {
            Ok(ProjectRow {
                id: row.get(0)?,
                name: row.get(1)?,
                created_ms: row.get(2)?,
                public_keys: Vec::new(),
            })
        })?;
        let mut projects = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        for project in &mut projects {
            project.public_keys = self.keys_of(project.id)?;
        }
        Ok(projects)
    }

    pub(crate) fn project(&self, id: i64) -> Result<Option<ProjectRow>> {
        Ok(self
            .projects()?
            .into_iter()
            .find(|project| project.id == id))
    }

    pub(crate) fn keys_of(&self, project_id: i64) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT public_key FROM project_keys WHERE project_id = ?1
             ORDER BY created_ms, public_key",
        )?;
        let rows = stmt.query_map([project_id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every key, for the intake listener.
    pub(crate) fn project_keys(&self) -> Result<Vec<ProjectKey>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT project_id, public_key FROM project_keys")?;
        let rows = stmt.query_map([], |row| {
            Ok(ProjectKey {
                project_id: row.get::<_, i64>(0)?.to_string(),
                public_key: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn add_key(&self, project_id: i64, key: &str, now_ms: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO project_keys (public_key, project_id, created_ms) VALUES (?1, ?2, ?3)",
            params![key, project_id, now_ms],
        )?;
        Ok(())
    }

    /// Removes a key; false when the project has no such key.
    pub(crate) fn remove_key(&self, project_id: i64, key: &str) -> Result<bool> {
        let removed = self.conn.execute(
            "DELETE FROM project_keys WHERE project_id = ?1 AND public_key = ?2",
            params![project_id, key],
        )?;
        Ok(removed > 0)
    }

    /// Deletes a project with its keys, issues and events; false when
    /// there is no such project.
    pub(crate) fn delete_project(&self, id: i64) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM events WHERE project_id = ?1", [id])?;
        let removed = tx.execute("DELETE FROM projects WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(removed > 0)
    }
}
