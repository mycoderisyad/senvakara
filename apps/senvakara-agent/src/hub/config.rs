//! The configuration keys of the hub roles. Read only when a hub role is
//! on; every key is optional.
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

use serde_json::{Map, Value};

use crate::config::ConfigError;

/// Every key [`HubConfig::parse`] reads; the hub file holds these and
/// `roles`, nothing else (`crate::config`).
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

    #[test]
    fn on_loopback_every_local_peer_is_accepted() {
        let config = HubConfig::default();
        assert!(config.accepts_peer(ip("127.0.0.1")));
        assert!(config.accepts_peer(ip("127.0.0.2")));
        assert!(config.is_proxy(ip("::1")));
        assert!(!config.is_proxy(ip("127.0.0.2")), "only the named ones");
    }
}
