//! The optional `[service]` table of a manifest (ADR-038): the long-running
//! service a module installs, so a node can be started, stopped and
//! restarted with fixed, reviewed scripts. Every name here reaches a host
//! only as a separate argument, and is checked here first.

use super::{Executor, Manifest};
use crate::facts::PackageManager;
use serde::Deserialize;
use std::collections::BTreeMap;

/// Folder every bundled Docker app lives in (modules README, "Docker apps").
pub const APPS_DIR: &str = "/opt/senvakara/apps/";
/// Words `details` may hold: the kinds of detail probe a node offers
/// (ADR-038, `crate::detail`).
pub const DETAIL_KINDS: [&str; 7] = [
    "service",
    "ports",
    "container",
    "db",
    "res",
    "fw",
    "journal",
];

/// How a service runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceKind {
    /// A systemd unit.
    Systemd,
    /// A Docker Compose project.
    Compose,
}

/// What a node of the module runs once installed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub kind: ServiceKind,
    /// The systemd unit (`kind = "systemd"`), such as `nginx` or
    /// `wg-quick@wg0`.
    #[serde(default)]
    pub unit: Option<String>,
    /// The unit under another name on a host with this package manager,
    /// such as `{ dnf = "redis" }`.
    #[serde(default)]
    pub units: BTreeMap<String, String>,
    /// The compose project name (`kind = "compose"`), the file's `name:`.
    #[serde(default)]
    pub project: Option<String>,
    /// The app's folder (`kind = "compose"`), `/opt/senvakara/apps/<name>`.
    #[serde(default)]
    pub dir: Option<String>,
    /// Detail probes the node offers (ADR-038).
    #[serde(default)]
    pub details: Vec<String>,
}

impl Service {
    /// The unit on a host with `pkg`: its own name there, else `unit`.
    pub fn unit_for(&self, pkg: Option<PackageManager>) -> Option<&str> {
        pkg.and_then(|p| self.units.get(p.as_str()))
            .or(self.unit.as_ref())
            .map(String::as_str)
    }
}

/// Whether `name` can be a systemd unit name: starts with a letter or digit
/// (never `-`, so it cannot pass for an option), then letters, digits and
/// `:_.@-`, at most 256 characters.
pub fn valid_unit(name: &str) -> bool {
    name.len() <= 256
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '.' | '@' | '-'))
}

/// Whether `name` can be a compose project name as the bundled apps use:
/// lowercase letters, digits, `_` and `-`, starting with a letter or digit,
/// at most 64 characters.
pub fn valid_project(name: &str) -> bool {
    name.len() <= 64
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
}

/// Whether `dir` is one app folder directly under [`APPS_DIR`]:
/// `/opt/senvakara/apps/<name>` with a plain name, no trailing slash.
pub fn valid_app_dir(dir: &str) -> bool {
    dir.strip_prefix(APPS_DIR).is_some_and(valid_project)
}

/// Checks the `[service]` table of `m`, if any.
pub(crate) fn check(m: &Manifest) -> Result<(), String> {
    let Some(s) = &m.service else {
        return Ok(());
    };
    let bad = |why: &str| Err(format!("module {}: [service] {why}", m.id));
    // A monitoring probe installs nothing; check_monitor refuses its [service]
    // (it has no files here to tell a probe from the agent installer).
    if m.executor != Executor::SshScript || m.user_scripts {
        return bad("belongs to bundled ssh_script modules that install something");
    }
    match s.kind {
        ServiceKind::Systemd => {
            if s.project.is_some() || s.dir.is_some() {
                return bad("of kind systemd takes no project or dir");
            }
            match &s.unit {
                Some(unit) if valid_unit(unit) => {}
                _ => return bad("needs a valid systemd unit name in unit"),
            }
            for (pkg, unit) in &s.units {
                if !matches!(pkg.as_str(), "apt" | "dnf") {
                    return bad("units may only name apt or dnf");
                }
                if !valid_unit(unit) {
                    return bad("units holds a name that is not a systemd unit");
                }
            }
        }
        ServiceKind::Compose => {
            if s.unit.is_some() || !s.units.is_empty() {
                return bad("of kind compose takes no unit or units");
            }
            if !s.project.as_deref().is_some_and(valid_project) {
                return bad("needs a project of lowercase letters, digits, _ and -");
            }
            if !s.dir.as_deref().is_some_and(valid_app_dir) {
                return bad("needs dir = \"/opt/senvakara/apps/<name>\"");
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for detail in &s.details {
        if !DETAIL_KINDS.contains(&detail.as_str()) || !seen.insert(detail) {
            return bad(&format!(
                "details holds `{detail}`, which is unknown or repeated"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
