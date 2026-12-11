//! The configuration keys of the hub roles. Read only when a hub role is
//! on; every key is optional.
//!
//! ```json
//! {
//!   "hub_store_cap_mb": 256,
//!   "hub_check_workers": 4,
//!   "intake_port": 8790,
//!   "intake_workers": 2,
//!   "intake_queue": 16,
//!   "intake_trust_forwarded_for": false,
//!   "errors_project_quota_mb": 64,
//!   "sourcemaps_cap_mb": 64
//! }
//! ```

use serde_json::{Map, Value};

use crate::config::ConfigError;

/// The hub's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubConfig {
    /// `hub.db` is pruned to stay at or below this many bytes.
    pub store_cap_bytes: u64,
    /// Checks running at once.
    pub check_workers: usize,
    /// The loopback port of the intake listener (error intake and
    /// heartbeats): `127.0.0.1:<port>`.
    pub intake_port: u16,
    /// Requests handled at once by the intake listener.
    pub intake_workers: usize,
    /// Accepted connections waiting for an intake worker; one more is
    /// answered 503.
    pub intake_queue: usize,
    /// Take the client address from the right-most `X-Forwarded-For`
    /// entry when the peer is loopback (the reverse proxy).
    pub trust_forwarded_for: bool,
    /// Bytes of stored events per error project.
    pub project_quota_bytes: u64,
    /// Bytes of stored source maps, all projects together; past it the
    /// oldest release goes first (MON-IMPL-50).
    pub sourcemaps_cap_bytes: u64,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            store_cap_bytes: 256 * MIB,
            check_workers: 4,
            intake_port: 8790,
            intake_workers: 2,
            intake_queue: 16,
            trust_forwarded_for: false,
            project_quota_bytes: 64 * MIB,
            sourcemaps_cap_bytes: 64 * MIB,
        }
    }
}

const MIB: u64 = 1024 * 1024;

impl HubConfig {
    /// Reads the hub keys of the configuration object.
    ///
    /// Fails with the key at fault when a value has the wrong type or is
    /// out of range.
    pub fn parse(map: &Map<String, Value>) -> Result<Self, ConfigError> {
        Ok(Self {
            store_cap_bytes: number(map, "hub_store_cap_mb", 256, 16, 65_536)? * MIB,
            check_workers: number(map, "hub_check_workers", 4, 1, 16)? as usize,
            intake_port: number(map, "intake_port", 8790, 1024, 65_535)? as u16,
            intake_workers: number(map, "intake_workers", 2, 1, 8)? as usize,
            intake_queue: number(map, "intake_queue", 16, 0, 256)? as usize,
            trust_forwarded_for: flag(map, "intake_trust_forwarded_for", false)?,
            project_quota_bytes: number(map, "errors_project_quota_mb", 64, 1, 4096)? * MIB,
            sourcemaps_cap_bytes: number(map, "sourcemaps_cap_mb", 64, 32, 4096)? * MIB,
        })
    }
}

fn number(
    map: &Map<String, Value>,
    key: &str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, ConfigError> {
    let Some(value) = map.get(key) else {
        return Ok(default);
    };
    value
        .as_u64()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| ConfigError {
            key: key.to_owned(),
            problem: format!("must be a whole number from {min} to {max}"),
        })
}

fn flag(map: &Map<String, Value>, key: &str, default: bool) -> Result<bool, ConfigError> {
    match map.get(key) {
        None => Ok(default),
        Some(value) => value.as_bool().ok_or_else(|| ConfigError {
            key: key.to_owned(),
            problem: "must be true or false".to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(value: Value) -> Result<HubConfig, ConfigError> {
        HubConfig::parse(value.as_object().unwrap())
    }

    #[test]
    fn missing_keys_take_the_defaults() {
        assert_eq!(parse(json!({})).unwrap(), HubConfig::default());
        let set = parse(json!({"intake_port": 9000, "intake_trust_forwarded_for": true})).unwrap();
        assert_eq!((set.intake_port, set.trust_forwarded_for), (9000, true));
    }

    #[test]
    fn a_bad_value_names_its_key() {
        for (value, key) in [
            (json!({"intake_port": 80}), "intake_port"),
            (json!({"hub_check_workers": 0}), "hub_check_workers"),
            (
                json!({"intake_trust_forwarded_for": "yes"}),
                "intake_trust_forwarded_for",
            ),
            (
                json!({"errors_project_quota_mb": -1}),
                "errors_project_quota_mb",
            ),
            (json!({"sourcemaps_cap_mb": 8}), "sourcemaps_cap_mb"),
        ] {
            assert_eq!(parse(value).unwrap_err().key, key);
        }
    }
}
