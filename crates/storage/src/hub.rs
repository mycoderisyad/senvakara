//! Which host is the monitoring hub, and which web endpoint each of its
//! uptime checks stands for (MON-IMPL-45, 47; schema v17). The hub's
//! write secret is the agent's per-host secret, kept by `crates/app` in
//! the OS credential store; heartbeat and upload tokens are never stored.

use crate::{Db, Result, StorageError};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;

/// Longest public address of the hub's intake.
pub const MAX_HUB_URL_LEN: usize = 512;
/// Longest JSON of the hub's settings.
pub const MAX_HUB_OPTIONS_LEN: usize = 8 * 1024;
/// Longest uptime check id (`docs/API.md` §13.2).
pub const MAX_CHECK_ID_LEN: usize = 64;

/// The hub of this installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HubRecord {
    pub host_id: String,
    /// When the host was chosen, Unix ms.
    pub chosen_ms: i64,
    /// Where the intake is published, such as `https://hub.example.org`.
    pub public_url: Option<String>,
    /// The settings the hub was last set up with, as `crates/app` wrote
    /// them.
    pub options_json: Option<String>,
}

/// An uptime check of the hub and the web endpoint it stands for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HubCheckLink {
    pub check_id: String,
    pub component_id: String,
}

/// Whether `id` is a check id the hub accepts: 1 to 64 of
/// `A-Z a-z 0-9 - _`.
pub fn is_check_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_CHECK_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn checked_url(url: &str) -> Result<()> {
    let scheme_ok = url.starts_with("https://") || url.starts_with("http://");
    if !scheme_ok
        || url.len() > MAX_HUB_URL_LEN
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(StorageError::Invalid(format!(
            "the hub's public address must start with https:// or http://, hold no space and \
             have at most {MAX_HUB_URL_LEN} bytes"
        )));
    }
    Ok(())
}

impl Db {
    /// The hub, `None` while no host was chosen.
    pub fn hub_record(&self) -> Result<Option<HubRecord>> {
        Ok(self
            .conn
            .query_row(
                "SELECT host_id, chosen_ms, public_url, options_json FROM monitor_hub WHERE id=1",
                [],
                |r| {
                    Ok(HubRecord {
                        host_id: r.get(0)?,
                        chosen_ms: r.get(1)?,
                        public_url: r.get(2)?,
                        options_json: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Makes `host_id` the hub. Choosing another host forgets the public
    /// address, the settings and the check links of the previous one;
    /// choosing the same host again keeps them. Fails for an unknown host.
    pub fn save_hub(&self, host_id: &str, chosen_ms: i64) -> Result<()> {
        self.get_host(host_id)?;
        if self.hub_record()?.is_some_and(|hub| hub.host_id == host_id) {
            return Ok(());
        }
        self.conn.execute("DELETE FROM monitor_hub", [])?;
        self.conn.execute(
            "INSERT INTO monitor_hub(id, host_id, chosen_ms) VALUES(1, ?1, ?2)",
            params![host_id, chosen_ms],
        )?;
        Ok(())
    }

    fn hub_update(&self, sql: &str, value: Option<&str>) -> Result<()> {
        let n = self.conn.execute(sql, params![value])?;
        if n == 0 {
            return Err(StorageError::NotFound("the hub".into()));
        }
        Ok(())
    }

    /// Keeps where the intake is published; `None` forgets it.
    pub fn save_hub_public_url(&self, url: Option<&str>) -> Result<()> {
        if let Some(url) = url {
            checked_url(url)?;
        }
        self.hub_update("UPDATE monitor_hub SET public_url=?1 WHERE id=1", url)
    }

    /// Keeps the settings the hub was set up with.
    pub fn save_hub_options(&self, json: &str) -> Result<()> {
        if json.is_empty() || json.len() > MAX_HUB_OPTIONS_LEN {
            return Err(StorageError::Invalid(format!(
                "the hub's settings need 1 to {MAX_HUB_OPTIONS_LEN} bytes"
            )));
        }
        self.hub_update(
            "UPDATE monitor_hub SET options_json=?1 WHERE id=1",
            Some(json),
        )
    }

    /// Forgets the hub and its check links. Forgetting none is fine.
    pub fn delete_hub(&self) -> Result<()> {
        self.conn.execute("DELETE FROM monitor_hub", [])?;
        Ok(())
    }

    /// Every check link, by check id.
    pub fn hub_check_links(&self) -> Result<Vec<HubCheckLink>> {
        let mut st = self
            .conn
            .prepare("SELECT check_id, component_id FROM monitor_hub_checks ORDER BY check_id")?;
        let rows = st.query_map([], |r| {
            Ok(HubCheckLink {
                check_id: r.get(0)?,
                component_id: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Links `check_id` to the web endpoint `component_id`, replacing its
    /// link; `None` unlinks it. Fails without a hub, for a bad check id,
    /// and for a component that is not a web endpoint.
    pub fn link_hub_check(&self, check_id: &str, component_id: Option<&str>) -> Result<()> {
        if !is_check_id(check_id) {
            return Err(StorageError::Invalid(format!(
                "a check id needs 1 to {MAX_CHECK_ID_LEN} of A-Z a-z 0-9 - _"
            )));
        }
        let Some(component_id) = component_id else {
            self.conn.execute(
                "DELETE FROM monitor_hub_checks WHERE check_id=?1",
                [check_id],
            )?;
            return Ok(());
        };
        if self.hub_record()?.is_none() {
            return Err(StorageError::NotFound("the hub".into()));
        }
        let component = self.get_component(component_id)?;
        if component.kind != "web_endpoint" {
            return Err(StorageError::Invalid(
                "an uptime check can stand only for a web endpoint".into(),
            ));
        }
        self.conn.execute(
            "INSERT INTO monitor_hub_checks(check_id, component_id) VALUES(?1, ?2) \
             ON CONFLICT(check_id) DO UPDATE SET component_id=excluded.component_id",
            params![check_id, component_id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
