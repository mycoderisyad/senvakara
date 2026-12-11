//! Log and access-log files the user named for a component (MON-IMPL-40,
//! schema v16). `crates/app` checks a path with the log readers' own
//! validators before it stores it; this module checks only its kind,
//! length and characters, and how many one component has.

use crate::{Db, Result, StorageError};
use rusqlite::{params, Row};
use serde::Serialize;

/// The kinds a named file can be: read as a log, or as an access log.
pub const NAMED_FILE_KINDS: &[&str] = &["log", "access"];
/// Longest path kept, in bytes (Linux `PATH_MAX`).
pub const MAX_NAMED_PATH_LEN: usize = 4096;
/// Most files one component may name, both kinds together.
pub const MAX_NAMED_FILES: usize = 16;

/// One named file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NamedFileRecord {
    pub component_id: String,
    /// `log` or `access`.
    pub kind: String,
    pub path: String,
    pub created_at: String,
}

const SELECT: &str = "SELECT component_id, kind, path, created_at FROM monitor_named_files";

fn map_row(r: &Row<'_>) -> rusqlite::Result<NamedFileRecord> {
    Ok(NamedFileRecord {
        component_id: r.get(0)?,
        kind: r.get(1)?,
        path: r.get(2)?,
        created_at: r.get(3)?,
    })
}

fn checked(kind: &str, path: &str) -> Result<()> {
    if !NAMED_FILE_KINDS.contains(&kind) {
        return Err(StorageError::Invalid(format!("unknown file kind {kind}")));
    }
    if path.is_empty()
        || path.len() > MAX_NAMED_PATH_LEN
        || path.chars().any(char::is_control)
        || !path.starts_with('/')
    {
        return Err(StorageError::Invalid(
            "a named file is an absolute path without control characters".into(),
        ));
    }
    Ok(())
}

impl Db {
    /// The files named for `component_id`, or for every component with
    /// `None`; by component, kind and path.
    pub fn list_named_files(&self, component_id: Option<&str>) -> Result<Vec<NamedFileRecord>> {
        let order = "ORDER BY component_id, kind, path";
        let mut st = match component_id {
            Some(_) => self
                .conn
                .prepare(&format!("{SELECT} WHERE component_id=?1 {order}"))?,
            None => self.conn.prepare(&format!("{SELECT} {order}"))?,
        };
        let rows = match component_id {
            Some(id) => st.query_map([id], map_row)?,
            None => st.query_map([], map_row)?,
        };
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Names `path` as a `kind` file of `component_id`. Naming a file the
    /// component already has returns it as stored.
    pub fn add_named_file(
        &self,
        component_id: &str,
        kind: &str,
        path: &str,
    ) -> Result<NamedFileRecord> {
        checked(kind, path)?;
        self.get_component(component_id)?;
        let own = self.list_named_files(Some(component_id))?;
        if let Some(found) = own.iter().find(|f| f.kind == kind && f.path == path) {
            return Ok(found.clone());
        }
        if own.len() >= MAX_NAMED_FILES {
            return Err(StorageError::Invalid(format!(
                "a component names at most {MAX_NAMED_FILES} files"
            )));
        }
        self.conn.execute(
            "INSERT INTO monitor_named_files(component_id, kind, path) VALUES(?1, ?2, ?3)",
            params![component_id, kind, path],
        )?;
        self.list_named_files(Some(component_id))?
            .into_iter()
            .find(|f| f.kind == kind && f.path == path)
            .ok_or_else(|| StorageError::NotFound(format!("named file {path}")))
    }

    /// Forgets a named file; fails when the component did not name it.
    pub fn remove_named_file(&self, component_id: &str, kind: &str, path: &str) -> Result<()> {
        let n = self.conn.execute(
            "DELETE FROM monitor_named_files WHERE component_id=?1 AND kind=?2 AND path=?3",
            params![component_id, kind, path],
        )?;
        if n == 0 {
            return Err(StorageError::NotFound(format!("named file {path}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
