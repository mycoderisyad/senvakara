//! Apps and their components for the Monitoring section (ADR-043,
//! MON-IMPL-11, schema v11). Kinds, sources and locators are opaque text
//! here; `crates/app` checks them against `senvakara-monitor-core` before
//! anything is stored, and storage refuses names it does not know. Nothing
//! secret is stored: a locator is a unit name, a container id, a project
//! name, a port or a process name, never a command line.

use crate::{new_id, Db, Result, StorageError};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;

pub const MAX_APP_NAME_LEN: usize = 80;
pub const MAX_COMPONENT_NAME_LEN: usize = 120;
/// Long enough for a 64-digit container id or a long server name.
pub const MAX_LOCATOR_LEN: usize = 512;
/// The stored names of `senvakara_monitor_core::model::ComponentKind`.
pub const COMPONENT_KINDS: &[&str] = &[
    "service.container",
    "service.compose",
    "service.systemd",
    "service.process",
    "web_endpoint",
    "web_server_site",
    "provider_deployment",
    "managed_database",
    "repository",
    "error_project",
];
/// The stored names of `senvakara_monitor_core::model::Source`.
pub const COMPONENT_SOURCES: &[&str] = &["agentless", "agent", "hub", "provider"];

/// An app with the number of its components.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppRecord {
    pub id: String,
    pub name: String,
    pub component_count: u32,
    /// UTC, ISO 8601.
    pub created_at: String,
    pub updated_at: String,
}

/// One stored component of an app.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ComponentRecord {
    pub id: String,
    pub app_id: String,
    pub name: String,
    pub kind: String,
    pub host_id: Option<String>,
    pub locator: String,
    /// Sorted, without duplicates.
    pub sources: Vec<String>,
    pub confirmed: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// A component to add to an app.
#[derive(Debug, Clone, PartialEq)]
pub struct ComponentSave {
    pub app_id: String,
    pub name: String,
    pub kind: String,
    pub host_id: Option<String>,
    pub locator: String,
    pub sources: Vec<String>,
}

fn app_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_APP_NAME_LEN {
        return Err(StorageError::Invalid(format!(
            "an app name needs 1 to {MAX_APP_NAME_LEN} characters"
        )));
    }
    Ok(name.to_string())
}

fn checked(save: &ComponentSave) -> Result<(String, Vec<String>)> {
    let name = save.name.trim();
    if name.is_empty() || name.chars().count() > MAX_COMPONENT_NAME_LEN {
        return Err(StorageError::Invalid(format!(
            "a component name needs 1 to {MAX_COMPONENT_NAME_LEN} characters"
        )));
    }
    if !COMPONENT_KINDS.contains(&save.kind.as_str()) {
        return Err(StorageError::Invalid(format!(
            "unknown component kind {}",
            save.kind
        )));
    }
    let locator = &save.locator;
    if locator.is_empty()
        || locator.len() > MAX_LOCATOR_LEN
        || locator.chars().any(char::is_control)
    {
        return Err(StorageError::Invalid(format!(
            "a locator needs 1 to {MAX_LOCATOR_LEN} bytes and no control character"
        )));
    }
    let mut sources = save.sources.clone();
    sources.sort();
    sources.dedup();
    if sources.is_empty() {
        return Err(StorageError::Invalid("a component needs a source".into()));
    }
    if let Some(bad) = sources
        .iter()
        .find(|source| !COMPONENT_SOURCES.contains(&source.as_str()))
    {
        return Err(StorageError::Invalid(format!("unknown source {bad}")));
    }
    Ok((name.to_string(), sources))
}

const APP_SELECT: &str = "SELECT a.id, a.name, \
     (SELECT COUNT(*) FROM monitor_components c WHERE c.app_id = a.id), \
     a.created_at, a.updated_at FROM monitor_apps a";

fn app_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AppRecord> {
    Ok(AppRecord {
        id: r.get(0)?,
        name: r.get(1)?,
        component_count: r.get(2)?,
        created_at: r.get(3)?,
        updated_at: r.get(4)?,
    })
}

const COMPONENT_SELECT: &str = "SELECT id, app_id, name, kind, host_id, locator, \
     confirmed, created_at, updated_at FROM monitor_components";

fn component_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ComponentRecord> {
    Ok(ComponentRecord {
        id: r.get(0)?,
        app_id: r.get(1)?,
        name: r.get(2)?,
        kind: r.get(3)?,
        host_id: r.get(4)?,
        locator: r.get(5)?,
        sources: Vec::new(),
        confirmed: r.get::<_, i64>(6)? != 0,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

impl Db {
    /// Every app, by name.
    pub fn list_apps(&self) -> Result<Vec<AppRecord>> {
        let mut st = self.conn.prepare(&format!(
            "{APP_SELECT} ORDER BY a.name COLLATE NOCASE, a.id"
        ))?;
        let rows = st
            .query_map([], app_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get_app(&self, id: &str) -> Result<AppRecord> {
        self.conn
            .query_row(&format!("{APP_SELECT} WHERE a.id=?1"), [id], app_row)
            .optional()?
            .ok_or_else(|| StorageError::NotFound(format!("app {id}")))
    }

    /// Creates an app with no component. Two apps may share a name.
    pub fn create_app(&self, name: &str) -> Result<AppRecord> {
        let name = app_name(name)?;
        let id = new_id("app");
        self.conn.execute(
            "INSERT INTO monitor_apps(id, name) VALUES(?1, ?2)",
            params![id, name],
        )?;
        self.get_app(&id)
    }

    /// Renames an app; its id, and so its history, stays.
    pub fn rename_app(&self, id: &str, name: &str) -> Result<AppRecord> {
        let name = app_name(name)?;
        let n = self.conn.execute(
            "UPDATE monitor_apps SET name=?2, \
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",
            params![id, name],
        )?;
        if n == 0 {
            return Err(StorageError::NotFound(format!("app {id}")));
        }
        self.get_app(id)
    }

    /// Deletes an app and, by cascade, its components and their sources.
    /// Hosts and other apps are not touched.
    pub fn delete_app(&self, id: &str) -> Result<()> {
        let n = self
            .conn
            .execute("DELETE FROM monitor_apps WHERE id=?1", [id])?;
        if n == 0 {
            return Err(StorageError::NotFound(format!("app {id}")));
        }
        Ok(())
    }

    /// The components of one app, by name.
    pub fn list_components(&self, app_id: &str) -> Result<Vec<ComponentRecord>> {
        self.get_app(app_id)?;
        self.components_where(
            "WHERE app_id=?1 ORDER BY name COLLATE NOCASE, id",
            params![app_id],
        )
    }

    /// Every component that runs on a host, by host, for the host view and
    /// to tell which proposals of a scan are already added.
    pub fn list_host_components(&self) -> Result<Vec<ComponentRecord>> {
        self.components_where(
            "WHERE host_id IS NOT NULL ORDER BY host_id, name COLLATE NOCASE, id",
            [],
        )
    }

    pub fn get_component(&self, id: &str) -> Result<ComponentRecord> {
        self.components_where("WHERE id=?1", [id])?
            .pop()
            .ok_or_else(|| StorageError::NotFound(format!("component {id}")))
    }

    fn components_where(
        &self,
        tail: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<ComponentRecord>> {
        let mut st = self.conn.prepare(&format!("{COMPONENT_SELECT} {tail}"))?;
        let mut rows = st
            .query_map(params, component_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut sources = self.conn.prepare(
            "SELECT source FROM monitor_component_sources WHERE component_id=?1 ORDER BY source",
        )?;
        for row in &mut rows {
            row.sources = sources
                .query_map([&row.id], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
        }
        Ok(rows)
    }

    /// Adds confirmed components in one transaction and returns them in
    /// the order given. A component the app already has (same kind, host
    /// and locator) is returned as stored, not added twice. Fails without
    /// adding anything when one is invalid or names a missing app or host.
    pub fn add_components(&mut self, items: &[ComponentSave]) -> Result<Vec<ComponentRecord>> {
        let mut checked_items = Vec::with_capacity(items.len());
        for item in items {
            checked_items.push(checked(item)?);
        }
        let tx = self.conn.transaction()?;
        let mut ids = Vec::with_capacity(items.len());
        for (item, (name, sources)) in items.iter().zip(&checked_items) {
            let app: i64 = tx.query_row(
                "SELECT COUNT(*) FROM monitor_apps WHERE id=?1",
                [&item.app_id],
                |r| r.get(0),
            )?;
            if app == 0 {
                return Err(StorageError::NotFound(format!("app {}", item.app_id)));
            }
            if let Some(host) = &item.host_id {
                let known: i64 =
                    tx.query_row("SELECT COUNT(*) FROM hosts WHERE id=?1", [host], |r| {
                        r.get(0)
                    })?;
                if known == 0 {
                    return Err(StorageError::NotFound(format!("host {host}")));
                }
            }
            let existing: Option<String> = tx
                .query_row(
                    "SELECT id FROM monitor_components WHERE app_id=?1 AND kind=?2 \
                     AND COALESCE(host_id, '')=COALESCE(?3, '') AND locator=?4",
                    params![item.app_id, item.kind, item.host_id, item.locator],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(id) = existing {
                ids.push(id);
                continue;
            }
            let id = new_id("comp");
            tx.execute(
                "INSERT INTO monitor_components(id, app_id, name, kind, host_id, locator, confirmed) \
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, 1)",
                params![id, item.app_id, name, item.kind, item.host_id, item.locator],
            )?;
            for source in sources {
                tx.execute(
                    "INSERT INTO monitor_component_sources(component_id, source) VALUES(?1, ?2)",
                    params![id, source],
                )?;
            }
            tx.execute(
                "UPDATE monitor_apps SET updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",
                [&item.app_id],
            )?;
            ids.push(id);
        }
        tx.commit()?;
        ids.iter().map(|id| self.get_component(id)).collect()
    }

    /// Removes one component and its sources.
    pub fn delete_component(&self, id: &str) -> Result<()> {
        let n = self
            .conn
            .execute("DELETE FROM monitor_components WHERE id=?1", [id])?;
        if n == 0 {
            return Err(StorageError::NotFound(format!("component {id}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
