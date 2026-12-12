//! The identity of a series and its stable text name.
//!
//! A name is `<subject>/<signal>`, for example `host/cpu.percent`,
//! `disk:sda/disk.read_rate`, `unit:nginx.service/memory.used` or
//! `container:91b3571aeb12/cpu.percent`. The agent's store uses it as a plain
//! string key, so it must not change between samples of the same thing.
//! Things that come and go by the minute are excluded instead of named:
//! MON-SPIKE-07 saw `session-N.scope` units make 54 series in 40 minutes.

use serde::{Deserialize, Serialize};
use std::fmt;

use super::{ComponentId, Signal, UnknownName};

/// Longest subject name kept; a longer one is refused, not cut, so two
/// names never collide by truncation.
pub const MAX_SUBJECT_LEN: usize = 128;

/// Length of a container id in a series name: Docker's short id.
const SHORT_ID_LEN: usize = 12;

/// What a series is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Subject {
    /// The whole host.
    Host,
    /// A block device of `/proc/diskstats`.
    Disk(String),
    /// A network interface of `/proc/net/dev`.
    Interface(String),
    /// A systemd unit (service, scope or slice).
    Unit(String),
    /// A Docker container, by the first 12 hex digits of its id.
    Container(String),
    /// A component's own series, such as a bare process or an endpoint.
    Component(ComponentId),
}

impl Subject {
    /// A block device. `None` for loop and RAM devices, which come and go
    /// with snaps and are not disks.
    pub fn disk(name: &str) -> Option<Self> {
        let pseudo = ["loop", "ram", "zram"]
            .iter()
            .any(|prefix| name.starts_with(prefix));
        if pseudo {
            return None;
        }
        clean(name).map(Self::Disk)
    }

    /// A network interface. `None` for loopback and for `veth*`, the host
    /// side of a container's link, renamed at every container start.
    pub fn interface(name: &str) -> Option<Self> {
        if name == "lo" || name.starts_with("veth") {
            return None;
        }
        clean(name).map(Self::Interface)
    }

    /// A systemd unit. A Docker scope becomes its container. `None` for
    /// units that live for one login or one command: `session-*.scope`,
    /// `run-*` (systemd-run) and `systemd-coredump@*`.
    pub fn unit(name: &str) -> Option<Self> {
        if let Some(id) = name
            .strip_prefix("docker-")
            .and_then(|rest| rest.strip_suffix(".scope"))
        {
            return Self::container(id);
        }
        let transient = (name.starts_with("session-") && name.ends_with(".scope"))
            || name.starts_with("run-")
            || name.starts_with("systemd-coredump@");
        if transient {
            return None;
        }
        clean(name).map(Self::Unit)
    }

    /// A container from its full or short id. `None` unless it is at least
    /// 12 hex digits.
    pub fn container(id: &str) -> Option<Self> {
        let hex = id.len() >= SHORT_ID_LEN && id.bytes().all(|b| b.is_ascii_hexdigit());
        hex.then(|| Self::Container(id[..SHORT_ID_LEN].to_ascii_lowercase()))
    }

    /// A component's own subject. `None` when its id holds a character that
    /// a name cannot carry.
    pub fn component(id: &ComponentId) -> Option<Self> {
        let safe = id.as_str().len() <= MAX_SUBJECT_LEN && id.as_str().bytes().all(allowed);
        safe.then(|| Self::Component(id.clone()))
    }

    /// The subject part of a series name.
    pub fn name(&self) -> String {
        match self {
            Self::Host => "host".to_string(),
            Self::Disk(name) => format!("disk:{name}"),
            Self::Interface(name) => format!("net:{name}"),
            Self::Unit(name) => format!("unit:{name}"),
            Self::Container(id) => format!("container:{id}"),
            Self::Component(id) => format!("component:{id}"),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        if text == "host" {
            return Some(Self::Host);
        }
        let (kind, name) = text.split_once(':')?;
        let exact = |subject: Option<Self>| subject.filter(|s| s.name() == text);
        match kind {
            "disk" => exact(clean(name).map(Self::Disk)),
            "net" => exact(clean(name).map(Self::Interface)),
            "unit" => exact(clean(name).map(Self::Unit)),
            "container" => exact(Self::container(name)),
            "component" => exact(ComponentId::new(name).and_then(|id| Self::component(&id))),
            _ => None,
        }
    }
}

/// Characters a subject name keeps: those systemd allows in unit names
/// (letters, digits, `:-_.\`) plus `@`.
fn allowed(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'-' | b'_' | b'.' | b'\\' | b'@')
}

/// The name with every other character replaced by `_`; `None` when empty
/// or longer than [`MAX_SUBJECT_LEN`].
fn clean(name: &str) -> Option<String> {
    if name.is_empty() || name.len() > MAX_SUBJECT_LEN {
        return None;
    }
    Some(
        name.bytes()
            .map(|b| if allowed(b) { b as char } else { '_' })
            .collect(),
    )
}

/// The identity of one series.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SeriesKey {
    pub subject: Subject,
    pub signal: Signal,
}

impl SeriesKey {
    pub fn new(subject: Subject, signal: Signal) -> Self {
        Self { subject, signal }
    }

    /// The key of a whole-host signal.
    pub fn host(signal: Signal) -> Self {
        Self::new(Subject::Host, signal)
    }

    /// The stable text name, such as `unit:nginx.service/cpu.percent`.
    pub fn name(&self) -> String {
        format!("{}/{}", self.subject.name(), self.signal.as_str())
    }

    /// The key with that name, or `None` when the name is not one this
    /// type writes.
    pub fn parse(name: &str) -> Option<Self> {
        let (subject, signal) = name.rsplit_once('/')?;
        Some(Self::new(Subject::parse(subject)?, Signal::parse(signal)?))
    }
}

impl fmt::Display for SeriesKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

impl From<SeriesKey> for String {
    fn from(key: SeriesKey) -> Self {
        key.name()
    }
}

impl TryFrom<String> for SeriesKey {
    type Error = UnknownName;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::parse(&name).ok_or_else(|| UnknownName::of(&name))
    }
}

/// One value of one series at one moment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub key: SeriesKey,
    /// Unix time in milliseconds, given by the caller.
    pub at_ms: i64,
    pub value: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "91b3571aeb12d0d098c3e1c10db0f10828591115d6d035043154715a91b69a21";

    #[test]
    fn names_are_stable_and_round_trip() {
        let keys = [
            SeriesKey::host(Signal::CpuPercent),
            SeriesKey::new(Subject::disk("sda").unwrap(), Signal::DiskReadPerSec),
            SeriesKey::new(Subject::interface("eth0").unwrap(), Signal::NetRxPerSec),
            SeriesKey::new(
                Subject::unit("getty@tty1.service").unwrap(),
                Signal::MemoryUsed,
            ),
            SeriesKey::new(Subject::container(ID).unwrap(), Signal::Pids),
            SeriesKey::new(
                Subject::component(&ComponentId::new("c-1").unwrap()).unwrap(),
                Signal::Uptime,
            ),
        ];
        let names: Vec<String> = keys.iter().map(SeriesKey::name).collect();
        assert_eq!(
            names,
            [
                "host/cpu.percent",
                "disk:sda/disk.read_rate",
                "net:eth0/net.rx_rate",
                "unit:getty@tty1.service/memory.used",
                "container:91b3571aeb12/pids",
                "component:c-1/uptime",
            ]
        );
        for key in keys {
            assert_eq!(SeriesKey::parse(&key.name()), Some(key.clone()));
            let json = serde_json::to_string(&key).unwrap();
            assert_eq!(serde_json::from_str::<SeriesKey>(&json).unwrap(), key);
        }
    }

    #[test]
    fn units_that_live_for_one_login_or_command_have_no_series() {
        assert_eq!(Subject::unit("session-164.scope"), None);
        assert_eq!(Subject::unit("run-u42.service"), None);
        assert_eq!(Subject::unit("run-r0a1b2c3d.scope"), None);
        assert_eq!(Subject::unit("systemd-coredump@0-1-0.service"), None);
        assert!(Subject::unit("user@1000.service").is_some());
        assert!(Subject::unit("init.scope").is_some());
    }

    #[test]
    fn a_docker_scope_is_named_as_its_container() {
        let scope = format!("docker-{ID}.scope");
        assert_eq!(
            Subject::unit(&scope),
            Some(Subject::Container("91b3571aeb12".into()))
        );
        assert_eq!(
            Subject::container(&ID.to_uppercase()),
            Subject::container(ID)
        );
        assert_eq!(Subject::container("91b3571aeb1"), None, "too short");
        assert_eq!(Subject::container("zzzzzzzzzzzzzz"), None);
    }

    #[test]
    fn churning_devices_are_excluded() {
        assert_eq!(Subject::interface("lo"), None);
        assert_eq!(Subject::interface("vethd97cff8"), None);
        assert!(Subject::interface("br-3dd06f31b6fc").is_some());
        assert_eq!(Subject::disk("loop3"), None);
        assert_eq!(Subject::disk("zram0"), None);
        assert!(Subject::disk("nvme0n1p2").is_some());
    }

    #[test]
    fn hostile_names_cannot_break_the_key() {
        let odd = Subject::interface("we/ird name").unwrap();
        assert_eq!(odd.name(), "net:we_ird_name");
        assert_eq!(Subject::unit(""), None);
        assert_eq!(Subject::unit(&"a".repeat(MAX_SUBJECT_LEN + 1)), None);
        assert_eq!(Subject::component(&ComponentId::new("a/b").unwrap()), None);
        for name in [
            "",
            "/",
            "host",
            "host/",
            "x:y/cpu.percent",
            "net:a b/uptime",
        ] {
            assert_eq!(SeriesKey::parse(name), None, "{name}");
        }
        assert_eq!(SeriesKey::parse("host/cpu.percent/"), None);
    }
}
