//! Provider connections of the Monitoring section (ADR-046, MON-IMPL-23,
//! schema v12): which provider a pasted token is for, a name, the scope it
//! was made for and how its last check went. The token is not here, nor a
//! hash of it: `crates/app` keeps it in the OS credential store under a name
//! derived from the connection id. A provider component is linked to the
//! connection it reads through.

use crate::{new_id, Db, Result, StorageError};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

/// The providers a token can be pasted for. GitHub signs in through its
/// own device flow (ADR-032) and has no connection row.
pub const CONNECTION_PROVIDERS: &[&str] = &["vercel", "cloudflare", "supabase"];
/// The stored outcomes of a token check.
pub const CONNECTION_OUTCOMES: &[&str] =
    &["ok", "connect_again", "missing_permission", "unreachable"];
pub const MAX_CONNECTION_NAME_LEN: usize = 80;
/// Long enough for any team id, account id or project ref.
pub const MAX_CONNECTION_SCOPE_LEN: usize = 128;
pub const MAX_CONNECTION_NOTE_LEN: usize = 500;

/// A stored connection. No field holds a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConnectionRecord {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub scope: Option<String>,
    pub created_at: String,
    pub checked_at: Option<String>,
    pub outcome: Option<String>,
    pub note: Option<String>,
}

/// What a new connection stores. The caller picks the id, so the name of
/// its secret can be derived from it before the row exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionSave {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub scope: Option<String>,
    pub outcome: String,
    pub note: Option<String>,
}

/// A fresh connection id.
pub fn new_connection_id() -> String {
    new_id("conn")
}

const SELECT: &str = "SELECT id, provider, name, scope, created_at, checked_at, outcome, note \
     FROM monitor_connections";

fn map_row(r: &Row<'_>) -> rusqlite::Result<ConnectionRecord> {
    Ok(ConnectionRecord {
        id: r.get(0)?,
        provider: r.get(1)?,
        name: r.get(2)?,
        scope: r.get(3)?,
        created_at: r.get(4)?,
        checked_at: r.get(5)?,
        outcome: r.get(6)?,
        note: r.get(7)?,
    })
}

fn invalid(message: String) -> StorageError {
    StorageError::Invalid(message)
}

fn checked_outcome(outcome: &str, note: Option<&str>) -> Result<Option<String>> {
    if !CONNECTION_OUTCOMES.contains(&outcome) {
        return Err(invalid(format!("unknown connection outcome {outcome}")));
    }
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    if let Some(note) = note {
        if note.chars().count() > MAX_CONNECTION_NOTE_LEN || note.chars().any(char::is_control) {
            return Err(invalid(format!(
                "a connection note has at most {MAX_CONNECTION_NOTE_LEN} characters and no control character"
            )));
        }
    }
    Ok(note.map(str::to_string))
}

impl ConnectionSave {
    fn validated(&self) -> Result<(String, Option<String>, Option<String>)> {
        if !self.id.starts_with("conn-") || self.id.len() > 64 {
            return Err(invalid(
                "a connection id comes from new_connection_id".into(),
            ));
        }
        if !CONNECTION_PROVIDERS.contains(&self.provider.as_str()) {
            return Err(invalid(format!("unknown provider {}", self.provider)));
        }
        let name = self.name.trim();
        if name.is_empty()
            || name.chars().count() > MAX_CONNECTION_NAME_LEN
            || name.chars().any(char::is_control)
        {
            return Err(invalid(format!(
                "a connection name needs 1 to {MAX_CONNECTION_NAME_LEN} characters"
            )));
        }
        let scope = self
            .scope
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(scope) = scope {
            let plain = scope
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if scope.len() > MAX_CONNECTION_SCOPE_LEN || !plain {
                return Err(invalid(
                    "a team, account or project id has only letters, digits, - and _".into(),
                ));
            }
        }
        let note = checked_outcome(&self.outcome, self.note.as_deref())?;
        Ok((name.to_string(), scope.map(str::to_string), note))
    }
}

impl Db {
    /// Every connection, by provider and name.
    pub fn list_connections(&self) -> Result<Vec<ConnectionRecord>> {
        let mut st = self.conn.prepare(&format!(
            "{SELECT} ORDER BY provider, name COLLATE NOCASE, id"
        ))?;
        let rows = st
            .query_map([], map_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get_connection(&self, id: &str) -> Result<ConnectionRecord> {
        self.conn
            .query_row(&format!("{SELECT} WHERE id=?1"), [id], map_row)
            .optional()?
            .ok_or_else(|| StorageError::NotFound(format!("connection {id}")))
    }

    /// Stores a connection whose token was checked and saved.
    pub fn add_connection(&self, save: &ConnectionSave) -> Result<ConnectionRecord> {
        let (name, scope, note) = save.validated()?;
        self.conn.execute(
            "INSERT INTO monitor_connections(id, provider, name, scope, checked_at, outcome, note) \
             VALUES(?1, ?2, ?3, ?4, strftime('%Y-%m-%dT%H:%M:%fZ','now'), ?5, ?6)",
            params![save.id, save.provider, name, scope, save.outcome, note],
        )?;
        self.get_connection(&save.id)
    }

    /// Records the outcome of a check of the connection's token.
    pub fn set_connection_outcome(
        &self,
        id: &str,
        outcome: &str,
        note: Option<&str>,
    ) -> Result<ConnectionRecord> {
        let note = checked_outcome(outcome, note)?;
        let n = self.conn.execute(
            "UPDATE monitor_connections SET outcome=?2, note=?3, \
             checked_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",
            params![id, outcome, note],
        )?;
        if n == 0 {
            return Err(StorageError::NotFound(format!("connection {id}")));
        }
        self.get_connection(id)
    }

    /// Deletes a connection and its links; the components stay.
    pub fn delete_connection(&self, id: &str) -> Result<()> {
        let n = self
            .conn
            .execute("DELETE FROM monitor_connections WHERE id=?1", [id])?;
        if n == 0 {
            return Err(StorageError::NotFound(format!("connection {id}")));
        }
        Ok(())
    }

    /// Links a component to the connection it reads through, replacing an
    /// earlier link.
    pub fn link_component(&self, component_id: &str, connection_id: &str) -> Result<()> {
        self.get_connection(connection_id)?;
        self.get_component(component_id)?;
        self.conn.execute(
            "INSERT INTO monitor_component_connections(component_id, connection_id) \
             VALUES(?1, ?2) ON CONFLICT(component_id) DO UPDATE SET connection_id=?2",
            params![component_id, connection_id],
        )?;
        Ok(())
    }

    /// The connection a component reads through, if it has one.
    pub fn component_connection(&self, component_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT connection_id FROM monitor_component_connections WHERE component_id=?1",
                [component_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The components linked to a connection.
    pub fn connection_components(&self, connection_id: &str) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "SELECT component_id FROM monitor_component_connections \
             WHERE connection_id=?1 ORDER BY component_id",
        )?;
        let rows = st
            .query_map([connection_id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests;
