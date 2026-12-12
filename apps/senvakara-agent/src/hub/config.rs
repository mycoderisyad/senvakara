//! The hub file (`/etc/senvakara/hub.json`, [`HubFile`]), the only
//! configuration the hub service reads (ADR-057). The `monitoring.hub`
//! module writes it, mode 0640, `root:senvakara-hub`. It holds the hub's
//! `roles` (`hub_uptime`, `hub_errors`, at least one), `secret_sha256` (the
//! hash of the per-host secret, copied from the agent's file, so the hub
//! checks write requests itself) and the hub keys below, every one
//! optional. Any other key is refused, so a module that writes a key this
//! binary does not know finds out (`check-hub`) before the hub restarts.
//!
//! ```json
//! {
//!   "hub_store_cap_mb": 256,
//!   "hub_check_workers": 4,
//!   "intake_bind": "127.0.0.1",
//!   "intake_port": 8790,
//!   "intake_workers": 2,
//!   "intake_queue": 16,
//!   "intake_trust_forwarded_for": false,
//!   "intake_trusted_proxies": ["127.0.0.1", "::1"],
//!   "errors_project_quota_mb": 64,
//!   "sourcemaps_cap_mb": 64
//! }
//! ```
//!
//! The intake is published through the operator's reverse proxy or tunnel
//! (MON-IMPL-47), never by a public bind: `intake_bind` is loopback unless
//! the proxy runs on another machine, and then only the addresses named in
//! `intake_trusted_proxies` may connect.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};

use senvakara_monitor_core::protocol::{Role, SecretHash};
use serde_json::{Map, Value};

use crate::config::ConfigError;

/// Where `hub` and `check-hub` look without `--config`.
pub const DEFAULT_HUB_FILE: &str = "/etc/senvakara/hub.json";

/// The hub service's data directory (`StateDirectory=senvakara-hub`).
pub const HUB_DATA_DIR: &str = "/var/lib/senvakara-hub";

/// How errors name the hub file itself.
const HUB_FILE: &str = "(hub file)";

/// Every key [`HubConfig::parse`] reads; the hub file holds these,
/// `roles` and `secret_sha256`, nothing else.
pub const KEYS: [&str; 10] = [
    "hub_store_cap_mb",
    "hub_check_workers",
    "intake_bind",
    "intake_port",
    "intake_workers",
    "intake_queue",
    "intake_trust_forwarded_for",
    "intake_trusted_proxies",
    "errors_project_quota_mb",
    "sourcemaps_cap_mb",
];

/// A hub file that passed every check.
#[derive(Debug, Clone, PartialEq)]
pub struct HubFile {
    pub roles: Vec<Role>,
    /// Hash of the per-host secret that write requests must carry.
    pub secret: SecretHash,
    pub config: HubConfig,
    pub data_dir: PathBuf,
}

impl HubFile {
    /// Reads and checks the hub file at `path`.
    ///
    /// Fails when it cannot be read, is writable by group or others (on
    /// Unix), or holds a bad value or a key this binary does not know.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        Self::parse(&crate::config::read_private(path)?)
    }

    /// Checks a hub file given as JSON text.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let map = crate::config::object(text, HUB_FILE)?;
        for key in map.keys() {
            if key != "roles" && key != "secret_sha256" && !KEYS.contains(&key.as_str()) {
                return Err(ConfigError {
                    key: HUB_FILE.to_owned(),
                    problem: format!("{key} is not a hub setting this agent knows; update it"),
                });
            }
        }
        Ok(Self {
            roles: hub_roles(&map)?,
            secret: crate::config::secret(&map)?,
            config: HubConfig::parse(&map)?,
            data_dir: PathBuf::from(HUB_DATA_DIR),
        })
    }
}

/// The hub roles of the file: at least one, each once, no collector.
fn hub_roles(map: &Map<String, Value>) -> Result<Vec<Role>, ConfigError> {
    let refuse = |problem: String| ConfigError {
        key: "roles".to_owned(),
        problem,
    };
    let items = map
        .get("roles")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| refuse("must be a non-empty list of hub_uptime and hub_errors".into()))?;
    let mut roles = Vec::new();
    for item in items {
        let role = item
            .as_str()
            .and_then(Role::from_name)
            .filter(|role| *role != Role::Collector)
            .ok_or_else(|| refuse(format!("{item} is not hub_uptime or hub_errors")))?;
        if roles.contains(&role) {
            return Err(refuse(format!("{} is listed twice", role.name())));
        }
        roles.push(role);
    }
    Ok(roles)
}

/// Most addresses in `intake_trusted_proxies`.
const MAX_PROXIES: usize = 16;

/// The hub's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubConfig {
    /// `hub.db` is pruned to stay at or below this many bytes.
    pub store_cap_bytes: u64,
    /// Checks running at once.
    pub check_workers: usize,
    /// The address the intake listener binds: loopback by default.
    pub intake_bind: IpAddr,
    /// The port of the intake listener (error intake and heartbeats).
    pub intake_port: u16,
    /// Requests handled at once by the intake listener.
    pub intake_workers: usize,
    /// Accepted connections waiting for an intake worker; one more is
    /// answered 503.
    pub intake_queue: usize,
    /// Take the client address from `X-Forwarded-For` when the peer is
    /// one of [`Self::trusted_proxies`].
    pub trust_forwarded_for: bool,
    /// The reverse proxies in front of the intake. Only their
    /// `X-Forwarded-For` is read; on a bind that is not loopback they are
    /// also the only peers accepted besides loopback.
    pub trusted_proxies: Vec<IpAddr>,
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
            intake_bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            intake_port: 8790,
            intake_workers: 2,
            intake_queue: 16,
            trust_forwarded_for: false,
            trusted_proxies: default_proxies(),
            project_quota_bytes: 64 * MIB,
            sourcemaps_cap_bytes: 64 * MIB,
        }
    }
}

const MIB: u64 = 1024 * 1024;

/// A proxy on this host: it reaches the loopback listener from loopback.
fn default_proxies() -> Vec<IpAddr> {
    vec![
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ]
}

impl HubConfig {
    /// Reads the hub keys of the configuration object.
    ///
    /// Fails with the key at fault when a value has the wrong type or is
    /// out of range, and on a bind that is not loopback without a proxy
    /// address to accept.
    pub fn parse(map: &Map<String, Value>) -> Result<Self, ConfigError> {
        let intake_bind = bind_address(map)?;
        let trusted_proxies = proxies(map)?;
        if !intake_bind.is_loopback() && trusted_proxies.iter().all(IpAddr::is_loopback) {
            return Err(ConfigError {
                key: "intake_trusted_proxies".to_owned(),
                problem: format!(
                    "intake_bind {intake_bind} is not loopback; name the address of the \
                     reverse proxy that connects to it"
                ),
            });
        }
        Ok(Self {
            store_cap_bytes: number(map, "hub_store_cap_mb", 256, 16, 65_536)? * MIB,
            check_workers: number(map, "hub_check_workers", 4, 1, 16)? as usize,
            intake_bind,
            intake_port: number(map, "intake_port", 8790, 1024, 65_535)? as u16,
            intake_workers: number(map, "intake_workers", 2, 1, 8)? as usize,
            intake_queue: number(map, "intake_queue", 16, 0, 256)? as usize,
            trust_forwarded_for: flag(map, "intake_trust_forwarded_for", false)?,
            trusted_proxies,
            project_quota_bytes: number(map, "errors_project_quota_mb", 64, 1, 4096)? * MIB,
            sourcemaps_cap_bytes: number(map, "sourcemaps_cap_mb", 64, 32, 4096)? * MIB,
        })
    }

    /// Whether a connection from `peer` may reach the intake: any peer on
    /// a loopback bind (only this host can connect), else loopback and the
    /// trusted proxies.
    pub(crate) fn accepts_peer(&self, peer: IpAddr) -> bool {
        let peer = peer.to_canonical();
        self.intake_bind.is_loopback() || peer.is_loopback() || self.is_proxy(peer)
    }

    /// Whether `address` is one of the trusted proxies.
    pub(crate) fn is_proxy(&self, address: IpAddr) -> bool {
        let address = address.to_canonical();
        self.trusted_proxies.contains(&address)
    }
}

fn bind_address(map: &Map<String, Value>) -> Result<IpAddr, ConfigError> {
    let key = "intake_bind";
    let Some(value) = map.get(key) else {
        return Ok(IpAddr::V4(Ipv4Addr::LOCALHOST));
    };
    let refuse = |problem: &str| ConfigError {
        key: key.to_owned(),
        problem: problem.to_owned(),
    };
    let address = value
        .as_str()
        .and_then(|text| text.parse::<IpAddr>().ok())
        .ok_or_else(|| refuse("must be one IP address such as 127.0.0.1"))?
        .to_canonical();
    if address.is_unspecified() || address.is_multicast() || is_broadcast(address) {
        return Err(refuse(
            "must be the address of one interface; 0.0.0.0, :: and group addresses would \
             publish the intake on every network",
        ));
    }
    Ok(address)
}

fn is_broadcast(address: IpAddr) -> bool {
    matches!(address, IpAddr::V4(v4) if v4.is_broadcast())
}

fn proxies(map: &Map<String, Value>) -> Result<Vec<IpAddr>, ConfigError> {
    let key = "intake_trusted_proxies";
    let Some(value) = map.get(key) else {
        return Ok(default_proxies());
    };
    let refuse = |problem: String| ConfigError {
        key: key.to_owned(),
        problem,
    };
    let items = value
        .as_array()
        .filter(|items| (1..=MAX_PROXIES).contains(&items.len()))
        .ok_or_else(|| refuse(format!("must be a list of 1 to {MAX_PROXIES} IP addresses")))?;
    let mut out: Vec<IpAddr> = Vec::with_capacity(items.len());
    for item in items {
        let address = item
            .as_str()
            .and_then(|text| text.parse::<IpAddr>().ok())
            .map(|address| address.to_canonical())
            .ok_or_else(|| refuse(format!("{item} is not one IP address")))?;
        if address.is_unspecified() || address.is_multicast() {
            return Err(refuse(format!("{address} cannot be a proxy's address")));
        }
        if !out.contains(&address) {
            out.push(address);
        }
    }
    Ok(out)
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

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn missing_keys_take_the_defaults() {
        assert_eq!(parse(json!({})).unwrap(), HubConfig::default());
        let set = parse(json!({"intake_port": 9000, "intake_trust_forwarded_for": true})).unwrap();
        assert_eq!((set.intake_port, set.trust_forwarded_for), (9000, true));
        assert_eq!(set.intake_bind, ip("127.0.0.1"));
        assert_eq!(set.trusted_proxies, [ip("127.0.0.1"), ip("::1")]);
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
            (json!({"intake_bind": "localhost"}), "intake_bind"),
            (json!({"intake_bind": "10.0.0.0/8"}), "intake_bind"),
            (
                json!({"intake_trusted_proxies": []}),
                "intake_trusted_proxies",
            ),
            (
                json!({"intake_trusted_proxies": ["10.0.0.0/24"]}),
                "intake_trusted_proxies",
            ),
            (
                json!({"intake_trusted_proxies": "127.0.0.1"}),
                "intake_trusted_proxies",
            ),
        ] {
            assert_eq!(parse(value).unwrap_err().key, key);
        }
    }

    #[test]
    fn the_intake_is_never_bound_to_every_network() {
        for every in ["0.0.0.0", "::", "255.255.255.255", "224.0.0.1", "ff02::1"] {
            let error = parse(json!({"intake_bind": every})).unwrap_err();
            assert_eq!(error.key, "intake_bind", "{every}");
        }
    }

    #[test]
    fn a_bind_off_loopback_needs_the_proxy_that_connects_to_it() {
        let alone = parse(json!({"intake_bind": "10.0.0.5"})).unwrap_err();
        assert_eq!(alone.key, "intake_trusted_proxies");
        let config = parse(json!({
            "intake_bind": "10.0.0.5",
            "intake_trusted_proxies": ["10.0.0.9", "10.0.0.9"]
        }))
        .unwrap();
        assert_eq!(config.trusted_proxies, [ip("10.0.0.9")], "duplicates go");
        assert!(config.accepts_peer(ip("10.0.0.9")));
        assert!(config.accepts_peer(ip("::ffff:10.0.0.9")), "mapped form");
        assert!(config.accepts_peer(ip("127.0.0.1")));
        assert!(!config.accepts_peer(ip("10.0.0.7")));
        assert!(!config.accepts_peer(ip("203.0.113.9")));
    }

    const HASH: &str = "8f434346648f6b96df89dda901c5176b10a6d83961dd3c1ac88b59b2dc327aa4";

    #[test]
    fn a_hub_file_names_its_roles_its_secret_hash_and_hub_settings() {
        let file = HubFile::parse(&format!(
            r#"{{"roles": ["hub_uptime", "hub_errors"], "secret_sha256": "{HASH}",
                "intake_port": 9100, "hub_store_cap_mb": 64}}"#
        ))
        .unwrap();
        assert_eq!(file.roles, [Role::HubUptime, Role::HubErrors]);
        assert_eq!(file.secret.to_hex(), HASH);
        assert_eq!(file.config.intake_port, 9100);
        assert_eq!(file.config.store_cap_bytes, 64 * MIB);
        assert_eq!(file.data_dir, PathBuf::from("/var/lib/senvakara-hub"));
    }

    #[test]
    fn a_hub_file_holds_hub_settings_only() {
        let refused = |extra: &str| {
            HubFile::parse(&format!(
                r#"{{"roles": ["hub_errors"], "secret_sha256": "{HASH}"{extra}}}"#
            ))
            .unwrap_err()
            .key
        };
        for (extra, key) in [
            (r#", "socket_path": "/tmp/x.sock""#, "(hub file)"),
            (r#", "data_dir": "/srv/hub""#, "(hub file)"),
            (r#", "docker_gate_socket": "/run/x.sock""#, "(hub file)"),
            (r#", "intake_added_later": 1"#, "(hub file)"),
            (r#", "intake_bind": "0.0.0.0""#, "intake_bind"),
        ] {
            assert_eq!(refused(extra), key, "{extra}");
        }
        for roles in [
            r#"[]"#,
            r#"["collector"]"#,
            r#""hub_uptime""#,
            r#"["hub_errors", "hub_errors"]"#,
        ] {
            let text = format!(r#"{{"roles": {roles}, "secret_sha256": "{HASH}"}}"#);
            assert_eq!(HubFile::parse(&text).unwrap_err().key, "roles", "{roles}");
        }
        let no_secret = HubFile::parse(r#"{"roles": ["hub_errors"]}"#).unwrap_err();
        assert_eq!(no_secret.key, "secret_sha256");
        assert_eq!(HubFile::parse("[]").unwrap_err().key, "(hub file)");
    }

    #[test]
    fn a_missing_hub_file_names_the_file() {
        let path = std::env::temp_dir().join("senvakara-no-such-hub-file.json");
        let error = HubFile::load(&path).unwrap_err();
        assert_eq!(error.key, path.display().to_string());
    }

    #[test]
    fn on_loopback_every_local_peer_is_accepted() {
        let config = HubConfig::default();
        assert!(config.accepts_peer(ip("127.0.0.1")));
        assert!(config.accepts_peer(ip("127.0.0.2")));
        assert!(config.is_proxy(ip("::1")));
        assert!(!config.is_proxy(ip("127.0.0.2")), "only the named ones");
    }
}
