//! The agent's configuration, a JSON file the desktop writes at install
//! (`MONITORING.md` §8).
//!
//! JSON because `serde_json` is already a dependency of the protocol, so
//! the format adds nothing to the binary, and because the desktop, not a
//! person, writes the file. Unknown keys are ignored, so a newer desktop can
//! add a key an older agent does not know. A value of the wrong type or out
//! of range refuses the start with a message that names the key.
//!
//! The file holds the SHA-256 of the per-host secret (`secret_sha256`),
//! never the secret, so reading it gives nothing to send (see
//! `senvakara_monitor_core::protocol::SecretHash`). It must not be writable
//! by group or others, because whoever can change it can replace that hash.
//!
//! ```json
//! {
//!   "roles": ["collector"],
//!   "sample_interval_secs": 15,
//!   "store_cap_mb": 256,
//!   "socket_path": "/run/senvakara/agent.sock",
//!   "data_dir": "/var/lib/senvakara-agent",
//!   "secret_sha256": "<64 hex characters>",
//!   "max_connections": 8,
//!   "max_series": 2000,
//!   "docker_gate_socket": "/run/senvakara-gate/docker.sock"
//! }
//! ```
//!
//! **No hub here** (ADR-057): the hub roles run as their own service with
//! their own file (`crate::hub::HubFile`). `roles` may name `collector`
//! only; a hub role is refused with a sentence that says where it runs, so
//! the agent can never be configured to open the intake.

use std::path::{Path, PathBuf};

use senvakara_monitor_core::protocol::{Role, SecretHash};
use serde_json::{Map, Value};

/// Where `run` and `check-config` look without `--config`.
pub const DEFAULT_CONFIG_PATH: &str = "/etc/senvakara/agent.json";

/// Where the socket is without `socket_path`, and where `query` connects
/// without `--socket` (ADR-044).
pub const DEFAULT_SOCKET_PATH: &str = "/run/senvakara/agent.sock";

pub const DEFAULT_DATA_DIR: &str = "/var/lib/senvakara-agent";

/// A configuration that passed every check.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub roles: Vec<Role>,
    pub sample_interval_secs: u32,
    pub store_cap_bytes: u64,
    pub socket_path: PathBuf,
    pub data_dir: PathBuf,
    /// Hash of the per-host secret that write requests must carry.
    pub secret: SecretHash,
    pub max_connections: usize,
    pub max_series: u32,
    /// The read-only Docker gate's socket (`docker_gate_socket`); when it
    /// is not there, containers are read without it.
    pub docker_gate: PathBuf,
}

/// Why a configuration was refused; `key` is the JSON key at fault, or the
/// file itself.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{key}: {problem}")]
pub struct ConfigError {
    pub key: String,
    pub problem: String,
}

fn refuse(key: &str, problem: impl Into<String>) -> ConfigError {
    ConfigError {
        key: key.to_string(),
        problem: problem.into(),
    }
}

impl Config {
    /// Reads and checks the file at `path`.
    ///
    /// Fails when the file cannot be read, is writable by group or others
    /// (on Unix), or holds a bad value.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        Self::parse(&read_private(path)?)
    }

    /// Checks a configuration given as JSON text.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let map = object(text, "(file)")?;
        let sample_interval_secs = integer(&map, "sample_interval_secs", 15, 5, 60)?;
        if 60 % sample_interval_secs != 0 {
            return Err(refuse(
                "sample_interval_secs",
                "must divide a minute evenly (5, 6, 10, 12, 15, 20, 30 or 60)",
            ));
        }
        Ok(Self {
            roles: roles(&map)?,
            sample_interval_secs: sample_interval_secs as u32,
            store_cap_bytes: integer(&map, "store_cap_mb", 256, 16, 65_536)? * 1024 * 1024,
            socket_path: absolute_path(&map, "socket_path", DEFAULT_SOCKET_PATH)?,
            data_dir: absolute_path(&map, "data_dir", DEFAULT_DATA_DIR)?,
            secret: secret(&map)?,
            max_connections: integer(&map, "max_connections", 8, 1, 64)? as usize,
            max_series: integer(&map, "max_series", 2_000, 100, 100_000)? as u32,
            docker_gate: absolute_path(&map, "docker_gate_socket", crate::gate::SOCKET_PATH)?,
        })
    }

    /// The store file inside the data directory.
    pub fn store_path(&self) -> PathBuf {
        self.data_dir.join("metrics.db")
    }
}

/// The text of a configuration file that only root may change.
pub(crate) fn read_private(path: &Path) -> Result<String, ConfigError> {
    let file = path.display().to_string();
    let text = std::fs::read_to_string(path)
        .map_err(|error| refuse(&file, format!("cannot be read ({error})")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .map_err(|error| refuse(&file, format!("cannot be read ({error})")))?
            .permissions()
            .mode();
        if mode & 0o022 != 0 {
            return Err(refuse(
                &file,
                format!(
                    "other users can change this file (mode {:o}); make it 0640",
                    mode & 0o777
                ),
            ));
        }
    }
    Ok(text)
}

pub(crate) fn object(text: &str, name: &str) -> Result<Map<String, Value>, ConfigError> {
    let value: Value = serde_json::from_str(text)
        .map_err(|error| refuse(name, format!("is not valid JSON ({error})")))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(refuse(name, "must hold one JSON object")),
    }
}

fn integer(
    map: &Map<String, Value>,
    key: &str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, ConfigError> {
    let Some(value) = map.get(key) else {
        return Ok(default);
    };
    match value.as_u64() {
        Some(n) if (min..=max).contains(&n) => Ok(n),
        Some(n) => Err(refuse(key, format!("{n} is outside {min} to {max}"))),
        None => Err(refuse(
            key,
            format!("must be a whole number from {min} to {max}"),
        )),
    }
}

fn roles(map: &Map<String, Value>) -> Result<Vec<Role>, ConfigError> {
    let Some(value) = map.get("roles") else {
        return Ok(vec![Role::Collector]);
    };
    let Some(items) = value.as_array().filter(|items| !items.is_empty()) else {
        return Err(refuse("roles", "must be a non-empty list of role names"));
    };
    let mut roles = Vec::new();
    for item in items {
        let role = item.as_str().and_then(Role::from_name).ok_or_else(|| {
            refuse(
                "roles",
                format!("{item} is not collector, hub_uptime or hub_errors"),
            )
        })?;
        if role != Role::Collector {
            return Err(refuse(
                "roles",
                format!(
                    "{} runs in the hub's own service (monitoring.hub), not in the agent",
                    role.name()
                ),
            ));
        }
        if roles.contains(&role) {
            return Err(refuse("roles", format!("{} is listed twice", role.name())));
        }
        roles.push(role);
    }
    Ok(roles)
}

fn absolute_path(
    map: &Map<String, Value>,
    key: &str,
    default: &str,
) -> Result<PathBuf, ConfigError> {
    let Some(value) = map.get(key) else {
        return Ok(PathBuf::from(default));
    };
    match value.as_str() {
        Some(text) if text.starts_with('/') && !text.contains('\0') => Ok(PathBuf::from(text)),
        _ => Err(refuse(
            key,
            "must be an absolute path such as /run/senvakara/agent.sock",
        )),
    }
}

pub(crate) fn secret(map: &Map<String, Value>) -> Result<SecretHash, ConfigError> {
    let key = "secret_sha256";
    match map.get(key) {
        None => Err(refuse(key, "is missing; the install writes it")),
        Some(value) => value
            .as_str()
            .and_then(SecretHash::from_hex)
            .ok_or_else(|| refuse(key, "must be 64 hexadecimal characters")),
    }
}

#[cfg(test)]
mod tests;
