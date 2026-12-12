//! Listening sockets from `ss -H -tulnp` (iproute2), one socket per line:
//!
//! ```text
//! tcp LISTEN 0 4096 0.0.0.0:22 0.0.0.0:* users:(("sshd",pid=812,fd=3))
//! udp UNCONN 0 0 127.0.0.53%lo:53 0.0.0.0:*
//! tcp LISTEN 0 511 [::]:80 [::]:*
//! tcp LISTEN 0 4096 *:9100 *:*
//! ```
//!
//! Columns: protocol, state, receive and send queues, local address and
//! port, peer, and with `-p` the owning processes. `-p` names a process
//! only when it belongs to the reading user; the socket of another user's
//! process has no process column, which the UI shows as "needs root"
//! (MON-SPIKE-03: `ss -ltnp` needed `CAP_DAC_READ_SEARCH` and
//! `CAP_SYS_PTRACE` together). A line that does not read this way is
//! counted, never guessed.

use std::collections::BTreeMap;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use super::digest::fingerprint_of;
use super::text::{plain_text, port};
use super::{Detail, EventKind, SecurityEvent, Timestamp, MAX_FIELD_BYTES};

/// Most sockets kept from one snapshot.
const MAX_LISTENERS: usize = 4096;
/// Longest interface name (Linux `IFNAMSIZ` less the NUL).
const MAX_INTERFACE_BYTES: usize = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    pub fn name(self) -> &'static str {
        match self {
            Protocol::Tcp => "tcp",
            Protocol::Udp => "udp",
        }
    }
}

/// Who can reach a listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AddressScope {
    /// Only this host: `127.0.0.0/8`, `::1`, or bound to `lo`.
    Loopback,
    /// Every address of the host: `0.0.0.0`, `::` or `*`.
    Wildcard,
    /// One address of the host that is not loopback.
    Specific,
}

impl AddressScope {
    /// Reachable from outside the host, so a new one is an event.
    pub fn is_public(self) -> bool {
        self != AddressScope::Loopback
    }
}

/// One listening socket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listener {
    pub protocol: Protocol,
    /// The address in canonical form; `*` stays `*`.
    pub address: String,
    /// The interface after `%`, as in `127.0.0.53%lo`.
    pub interface: Option<String>,
    pub port: u16,
    pub scope: AddressScope,
    /// The first owning process when the reading user may see it; `None`
    /// means another user's process (needs root).
    pub process: Option<ListenerProcess>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenerProcess {
    pub name: String,
    pub pid: u32,
}

/// The listening sockets of a host at one time.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ListenerSnapshot {
    /// Sorted by protocol, port and address, one per socket address.
    pub listeners: Vec<Listener>,
    /// Lines that did not read as a socket.
    pub unparsed: usize,
}

type Key = (Protocol, u16, String, Option<String>);

impl Listener {
    fn key(&self) -> Key {
        (
            self.protocol,
            self.port,
            self.address.clone(),
            self.interface.clone(),
        )
    }

    /// `tcp 0.0.0.0:22`, `udp [::1]:53`, `tcp 127.0.0.53%lo:53`.
    pub fn label(&self) -> String {
        let interface = self
            .interface
            .as_ref()
            .map(|i| format!("%{i}"))
            .unwrap_or_default();
        if self.address.contains(':') {
            format!(
                "{} [{}{interface}]:{}",
                self.protocol.name(),
                self.address,
                self.port
            )
        } else {
            format!(
                "{} {}{interface}:{}",
                self.protocol.name(),
                self.address,
                self.port
            )
        }
    }
}

impl ListenerSnapshot {
    /// Parses the output of `ss -H -tulnp` (or without `-p`).
    pub fn parse(output: &str) -> ListenerSnapshot {
        let mut found: BTreeMap<Key, Listener> = BTreeMap::new();
        let mut unparsed = 0;
        for line in output.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with("Netid ") {
                continue;
            }
            match parse_line(line) {
                Some(listener) if found.len() < MAX_LISTENERS => {
                    found.entry(listener.key()).or_insert(listener);
                }
                _ => unparsed += 1,
            }
        }
        ListenerSnapshot {
            listeners: found.into_values().collect(),
            unparsed,
        }
    }

    /// The listeners reachable from outside the host.
    pub fn public(&self) -> impl Iterator<Item = &Listener> {
        self.listeners.iter().filter(|l| l.scope.is_public())
    }

    /// The value of [`super::SIGNAL_LISTENING_PORTS`]: a digest of the
    /// public listeners only, without processes, so a restart (new pid) or
    /// a loopback-only helper does not count as a change.
    pub fn fingerprint(&self) -> String {
        let labels: Vec<String> = self.public().map(Listener::label).collect();
        fingerprint_of(&labels.join("\n"))
    }

    /// Events from `self` (older) to `newer`: a public listener that
    /// appeared is [`EventKind::ListenerOpened`], one that went away
    /// [`EventKind::ListenerClosed`]. Loopback listeners make no event.
    pub fn diff(&self, newer: &ListenerSnapshot, time: Timestamp) -> Vec<SecurityEvent> {
        let old: BTreeMap<Key, &Listener> = self.public().map(|l| (l.key(), l)).collect();
        let new: BTreeMap<Key, &Listener> = newer.public().map(|l| (l.key(), l)).collect();
        let opened = new
            .iter()
            .filter(|(k, _)| !old.contains_key(*k))
            .map(|(_, l)| event(l, EventKind::ListenerOpened, time));
        let closed = old
            .iter()
            .filter(|(k, _)| !new.contains_key(*k))
            .map(|(_, l)| event(l, EventKind::ListenerClosed, time));
        opened.chain(closed).collect()
    }
}

fn event(listener: &Listener, kind: EventKind, time: Timestamp) -> SecurityEvent {
    let mut event = SecurityEvent::new(time, kind);
    event.address = Some(listener.address.clone());
    event.port = Some(listener.port);
    event.detail = Detail::Listener {
        protocol: listener.protocol,
        scope: listener.scope,
        process: listener.process.as_ref().map(|p| p.name.clone()),
    };
    event
}

fn parse_line(line: &str) -> Option<Listener> {
    let mut words = line.split_whitespace();
    let protocol = match words.next()? {
        "tcp" => Protocol::Tcp,
        "udp" => Protocol::Udp,
        _ => return None,
    };
    let state = words.next()?;
    if !state.bytes().all(|b| b.is_ascii_uppercase() || b == b'-') {
        return None;
    }
    for _ in 0..2 {
        let queue = words.next()?;
        if !queue.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let local = words.next()?;
    let peer = words.next()?;
    if !peer.ends_with(":*") && !peer.ends_with(":0") {
        return None;
    }
    let (host, port_token) = local.rsplit_once(':')?;
    let port = port(port_token)?;
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let (host, interface) = match host.split_once('%') {
        Some((host, interface)) => (host, Some(interface)),
        None => (host, None),
    };
    if let Some(interface) = interface {
        let ok = !interface.is_empty()
            && interface.len() <= MAX_INTERFACE_BYTES
            && interface
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'/' && b != b':');
        if !ok {
            return None;
        }
    }
    let (address, scope) = if host == "*" {
        ("*".to_string(), AddressScope::Wildcard)
    } else {
        let ip: IpAddr = host.parse().ok()?;
        (ip.to_string(), scope_of(ip, interface))
    };
    let rest: Vec<&str> = words.collect();
    let process = process(&rest.join(" "));
    Some(Listener {
        protocol,
        address,
        interface: interface.map(str::to_string),
        port,
        scope,
        process,
    })
}

fn scope_of(ip: IpAddr, interface: Option<&str>) -> AddressScope {
    let loopback = match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    };
    if loopback || interface == Some("lo") {
        AddressScope::Loopback
    } else if ip.is_unspecified() {
        AddressScope::Wildcard
    } else {
        AddressScope::Specific
    }
}

/// The first process of `users:(("name",pid=1,fd=3),...)`. A name may
/// hold spaces and quotes, so it runs to the `",pid=` that follows it.
fn process(column: &str) -> Option<ListenerProcess> {
    let rest = column.strip_prefix("users:((\"")?;
    let (name, after) = rest.split_once("\",pid=")?;
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    let pid = digits.parse().ok()?;
    let (name, _) = plain_text(name, MAX_FIELD_BYTES);
    Some(ListenerProcess { name, pid })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BEFORE: &str = include_str!("../../tests/fixtures/security/ss-before.txt");
    const AFTER: &str = include_str!("../../tests/fixtures/security/ss-after.txt");
    const ODD: &str = include_str!("../../tests/fixtures/security/ss-odd.txt");

    fn labels(snapshot: &ListenerSnapshot) -> Vec<String> {
        snapshot.public().map(Listener::label).collect()
    }

    #[test]
    fn loopback_and_public_listeners_are_told_apart() {
        let snapshot = ListenerSnapshot::parse(BEFORE);
        assert_eq!(snapshot.listeners.len(), 5);
        assert_eq!(snapshot.unparsed, 0);
        assert_eq!(labels(&snapshot), ["tcp 0.0.0.0:22", "tcp [::]:22"]);
        let nginx = snapshot.listeners.iter().find(|l| l.port == 8081);
        assert_eq!(
            nginx.and_then(|l| l.process.clone()),
            Some(ListenerProcess {
                name: "nginx".into(),
                pid: 2201
            })
        );
        let dns = snapshot.listeners.iter().find(|l| l.port == 53);
        assert_eq!(dns.map(|l| l.scope), Some(AddressScope::Loopback));
        assert_eq!(dns.and_then(|l| l.interface.as_deref()), Some("lo"));
        // Another user's socket shows no process: needs root.
        let ssh = snapshot.listeners.iter().find(|l| l.port == 22);
        assert_eq!(ssh.and_then(|l| l.process.clone()), None);
    }

    #[test]
    fn only_a_new_public_listener_is_an_event_and_changes_the_fingerprint() {
        let before = ListenerSnapshot::parse(BEFORE);
        let after = ListenerSnapshot::parse(AFTER);
        let time = Timestamp::from_unix_nanos(0);
        let events = before.diff(&after, time);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::ListenerOpened);
        assert_eq!(events[0].port, Some(9100));
        let Detail::Listener { process, scope, .. } = &events[0].detail else {
            panic!("no listener detail");
        };
        assert_eq!(process.as_deref(), Some("node_exporter"));
        assert_eq!(*scope, AddressScope::Wildcard);
        let closed = after.diff(&before, time);
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].kind, EventKind::ListenerClosed);
        // nginx restarted with a new pid and loopback ports came and went:
        // the public set is the same.
        let restarted = BEFORE.replace("pid=2201", "pid=9999");
        assert_eq!(
            before.fingerprint(),
            ListenerSnapshot::parse(&restarted).fingerprint()
        );
        assert!(before.fingerprint().starts_with("sha256:"));
    }

    #[test]
    fn unexpected_columns_are_counted_and_odd_addresses_read() {
        let snapshot = ListenerSnapshot::parse(ODD);
        assert_eq!(snapshot.unparsed, 5);
        let found: Vec<(String, AddressScope)> = snapshot
            .listeners
            .iter()
            .map(|l| (l.label(), l.scope))
            .collect();
        assert_eq!(
            found,
            [
                ("tcp 0.0.0.0:22".to_string(), AddressScope::Wildcard),
                ("tcp [fe80::1%eth0]:123".to_string(), AddressScope::Specific),
                (
                    "tcp [::ffff:127.0.0.1]:7000".to_string(),
                    AddressScope::Loopback
                ),
                ("tcp 192.0.2.20:8080".to_string(), AddressScope::Specific),
            ]
        );
        let tmux = snapshot.listeners.iter().find(|l| l.port == 8080);
        assert_eq!(
            tmux.and_then(|l| l.process.as_ref())
                .map(|p| p.name.as_str()),
            Some("tmux: server \\\"x\\\"")
        );
    }

    #[test]
    fn truncated_ss_lines_never_panic() {
        let line = "tcp   LISTEN 0 4096 [::ffff:127.0.0.1]:7000 [::]:* users:((\"a\",pid=1,fd=2))";
        for end in 0..=line.len() {
            let _ = ListenerSnapshot::parse(&line[..end]);
        }
    }
}
