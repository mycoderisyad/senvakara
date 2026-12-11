//! Where a component is on its host, as checked text.
//!
//! A locator comes from a scan, is stored with the component and later
//! reaches a remote command, so it is parsed against a strict character
//! set per kind every time, and only a parsed [`Locator`] is ever put in a
//! command (quoted even then). A bare process is never located by its
//! command line, which can carry passwords and tokens: only by a listening
//! port or by its process name.

use crate::logquery::{valid_container_name, valid_unit_name};
use crate::model::{ComponentKind, ServiceKind};

/// Longest process name the kernel keeps (`TASK_COMM_LEN` minus the NUL).
pub const MAX_COMM_LEN: usize = 15;
/// Longest server name of a site: a DNS name with a port.
const MAX_SITE_LEN: usize = 253;

/// The web server a site is configured in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SiteServer {
    Nginx,
    Caddy,
}

impl SiteServer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nginx => "nginx",
            Self::Caddy => "caddy",
        }
    }
}

/// A checked locator. Its text form ([`Locator::to_text`]) is what is
/// stored.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Locator {
    /// A systemd unit, such as `nginx.service`.
    Unit(String),
    /// A Docker container by its full id: 64 lowercase hex digits. A
    /// container made again gets a new id, and the old one reads as gone.
    Container(String),
    /// A Compose project by name (`com.docker.compose.project`).
    Compose(String),
    /// A bare process by a TCP port it listens on: `port:3000`.
    Port(u16),
    /// A bare process by its name as the kernel keeps it: `comm:node`.
    Comm(String),
    /// A web server site by server name: `nginx:shop.example.com`.
    Site { server: SiteServer, name: String },
}

impl Locator {
    /// Parses the stored text of a component of `kind`. `None` when the
    /// text does not fit the kind or holds a character outside its set.
    pub fn parse(kind: ComponentKind, text: &str) -> Option<Locator> {
        match kind {
            ComponentKind::HostService(ServiceKind::SystemdUnit) => {
                valid_unit_name(text).then(|| Self::Unit(text.to_string()))
            }
            ComponentKind::HostService(ServiceKind::Container) => {
                is_full_id(text).then(|| Self::Container(text.to_string()))
            }
            ComponentKind::HostService(ServiceKind::ComposeProject) => {
                valid_container_name(text).then(|| Self::Compose(text.to_string()))
            }
            ComponentKind::HostService(ServiceKind::BareProcess) => {
                if let Some(port) = text.strip_prefix("port:") {
                    parse_port(port).map(Self::Port)
                } else {
                    let name = text.strip_prefix("comm:")?;
                    valid_comm(name).then(|| Self::Comm(name.to_string()))
                }
            }
            ComponentKind::WebServerSite => {
                let (server, name) = text.split_once(':')?;
                let server = match server {
                    "nginx" => SiteServer::Nginx,
                    "caddy" => SiteServer::Caddy,
                    _ => return None,
                };
                valid_site(name).then(|| Self::Site {
                    server,
                    name: name.to_string(),
                })
            }
            _ => None,
        }
    }

    /// The kind of component this locator is for.
    pub fn kind(&self) -> ComponentKind {
        match self {
            Self::Unit(_) => ComponentKind::HostService(ServiceKind::SystemdUnit),
            Self::Container(_) => ComponentKind::HostService(ServiceKind::Container),
            Self::Compose(_) => ComponentKind::HostService(ServiceKind::ComposeProject),
            Self::Port(_) | Self::Comm(_) => ComponentKind::HostService(ServiceKind::BareProcess),
            Self::Site { .. } => ComponentKind::WebServerSite,
        }
    }

    /// The stored text.
    pub fn to_text(&self) -> String {
        match self {
            Self::Unit(name) | Self::Container(name) | Self::Compose(name) => name.clone(),
            Self::Port(port) => format!("port:{port}"),
            Self::Comm(name) => format!("comm:{name}"),
            Self::Site { server, name } => format!("{}:{name}", server.as_str()),
        }
    }
}

/// A full Docker id: 64 lowercase hex digits.
pub(super) fn is_full_id(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A TCP port written plainly: 1 to 65535, no sign, no leading zero.
fn parse_port(text: &str) -> Option<u16> {
    let plain =
        !text.is_empty() && !text.starts_with('0') && text.bytes().all(|b| b.is_ascii_digit());
    plain
        .then(|| text.parse().ok())
        .flatten()
        .filter(|port| *port > 0)
}

/// A process name: 1 to 15 bytes of letters, digits and `._+-`, not
/// starting with `-`.
pub(super) fn valid_comm(name: &str) -> bool {
    (1..=MAX_COMM_LEN).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

/// A site's server name: 1 to 253 bytes of letters, digits and `.*:_-`
/// (a wildcard, a port), not starting with `-`.
pub(super) fn valid_site(name: &str) -> bool {
    (1..=MAX_SITE_LEN).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".*:_-".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "91b3571aeb12d0d098c3e1c10db0f10828591115d6d035043154715a91b69a21";

    fn kind(service: ServiceKind) -> ComponentKind {
        ComponentKind::HostService(service)
    }

    #[test]
    fn every_locator_round_trips_through_its_text() {
        let cases = [
            (kind(ServiceKind::SystemdUnit), "nginx.service"),
            (kind(ServiceKind::SystemdUnit), "getty@tty1.service"),
            (kind(ServiceKind::Container), ID),
            (kind(ServiceKind::ComposeProject), "shop"),
            (kind(ServiceKind::BareProcess), "port:3000"),
            (kind(ServiceKind::BareProcess), "comm:node"),
            (ComponentKind::WebServerSite, "nginx:shop.example.com"),
            (ComponentKind::WebServerSite, "caddy:*.example.com:8443"),
        ];
        for (kind, text) in cases {
            let locator = Locator::parse(kind, text).unwrap();
            assert_eq!(locator.to_text(), text);
            assert_eq!(locator.kind(), kind);
        }
    }

    #[test]
    fn text_that_could_reach_a_shell_is_refused() {
        let hostile = [
            "nginx.service; rm -rf /",
            "$(id).service",
            "nginx service",
            "-x.service",
            "a'b.service",
            "nginx.service\n",
        ];
        for text in hostile {
            assert_eq!(
                Locator::parse(kind(ServiceKind::SystemdUnit), text),
                None,
                "{text}"
            );
            assert_eq!(
                Locator::parse(kind(ServiceKind::ComposeProject), text),
                None,
                "{text}"
            );
        }
        let processes = [
            "port:0",
            "port:65536",
            "port:080",
            "port:+80",
            "port:",
            "comm:",
            "comm:a b",
            "comm:averyveryverylongname",
            "comm:-x",
            "node --token=abc",
            "3000",
        ];
        for text in processes {
            assert_eq!(
                Locator::parse(kind(ServiceKind::BareProcess), text),
                None,
                "{text}"
            );
        }
        let sites = [
            "apache:x.com",
            "nginx:",
            "nginx:a b",
            "nginx:-x",
            "nginx:a;b",
            "x.com",
        ];
        for text in sites {
            assert_eq!(
                Locator::parse(ComponentKind::WebServerSite, text),
                None,
                "{text}"
            );
        }
        let short = &ID[..12];
        assert_eq!(Locator::parse(kind(ServiceKind::Container), short), None);
        let upper = ID.to_ascii_uppercase();
        assert_eq!(Locator::parse(kind(ServiceKind::Container), &upper), None);
    }

    #[test]
    fn kinds_that_are_not_on_a_host_have_no_locator_here() {
        assert_eq!(
            Locator::parse(ComponentKind::WebEndpoint, "https://x.example"),
            None
        );
        assert_eq!(
            Locator::parse(ComponentKind::Repository, "owner/name"),
            None
        );
    }
}
