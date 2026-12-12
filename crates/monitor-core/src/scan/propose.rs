//! From the scan's output to proposals and to what could not be seen.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

use crate::cgroup::{classify, detect, CgroupKind, CgroupVersion};
use crate::model::{ComponentKind, ServiceKind};

use super::docker::{cgroup_containers, parse_docker, DockerView};
use super::locator::{valid_comm, Locator};
use super::ports::{parse_listeners, parse_pid_cgroups, Listener};
use super::script::SECTIONS;
use super::sections::{find, marker, split, Section};
use super::sites::{parse_caddy, parse_nginx};
use super::units::{is_base_unit, parse_fragments, parse_units, written_here};

/// One thing the scan suggests adding as a component. Nothing becomes a
/// component until the user confirms it (ADR-043).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub kind: ComponentKind,
    /// The name the user sees, such as `nginx` or `shop-web-1`.
    pub name: String,
    /// The checked text of a [`Locator`].
    pub locator: String,
    /// One sentence: why the scan proposes it.
    pub why: String,
    /// Ticked in the list from the start: not part of the base system.
    pub preselected: bool,
    /// What the user should know before adding it, if anything.
    pub note: Option<String>,
}

/// Something the scan could not see, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unseen {
    pub what: String,
    pub why: String,
}

/// What one scan of a host found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanReport {
    pub cgroup: CgroupVersion,
    /// The SSH user is root, so nothing was hidden by permissions.
    pub root: bool,
    pub proposals: Vec<Proposal>,
    pub unseen: Vec<Unseen>,
    /// False when the output stopped before its last section.
    pub complete: bool,
}

const DOCKER_GATE: &str = "name needs the Docker gate or the docker group";
const APPROXIMATE: &str = "Resource use is approximate: it is summed over the process tree.";

/// Where a listening port belongs, from the cgroup of its process.
enum PortOwner {
    Unit(String),
    Container(String),
    /// A process started from a login (pm2, nohup, screen).
    Bare {
        comm: String,
        pid: u32,
    },
    /// systemd's socket activation or Docker's port proxy: the port is
    /// shown with the service it leads to, not on its own.
    Skip,
}

fn owner_of(listener: &Listener, cgroups: &HashMap<u32, String>) -> Option<PortOwner> {
    // pid 1 holds sockets it activates; the service behind it counts.
    let owner = listener
        .owners
        .iter()
        .find(|owner| owner.pid != 1)
        .or_else(|| listener.owners.first())?;
    let Some(path) = cgroups.get(&owner.pid) else {
        return Some(PortOwner::Bare {
            comm: owner.comm.clone(),
            pid: owner.pid,
        });
    };
    Some(match classify(path) {
        CgroupKind::Service { unit } if unit == "docker.service" => PortOwner::Skip,
        CgroupKind::Service { unit } => PortOwner::Unit(unit),
        CgroupKind::Container { id } => PortOwner::Container(id),
        CgroupKind::Root => PortOwner::Skip,
        CgroupKind::Scope { unit } if unit == "init.scope" => PortOwner::Skip,
        _ => PortOwner::Bare {
            comm: owner.comm.clone(),
            pid: owner.pid,
        },
    })
}

/// Ports as text, `80, 443`.
fn port_list(ports: &[u16]) -> String {
    let mut ports = ports.to_vec();
    ports.sort_unstable();
    ports.dedup();
    let text: Vec<String> = ports.iter().map(u16::to_string).collect();
    text.join(", ")
}

fn listens(ports: Option<&Vec<u16>>) -> String {
    ports
        .filter(|ports| !ports.is_empty())
        .map(|ports| format!(" Listens on {}.", port_list(ports)))
        .unwrap_or_default()
}

fn section<'s, 'a>(sections: &'s [(&'a str, Section<'a>)], name: &str) -> &'s [&'a str] {
    find(sections, name).map_or(&[], |section| section.lines.as_slice())
}

fn service(kind: ServiceKind) -> ComponentKind {
    ComponentKind::HostService(kind)
}

/// Parses the output of [`super::SCAN_SCRIPT`]. Never fails: what is
/// missing is reported in [`ScanReport::unseen`].
pub fn parse_scan(text: &str) -> ScanReport {
    let sections = split(text, &SECTIONS);
    let mut report = ScanReport {
        cgroup: detect(&section(&sections, "MOUNTS").join("\n")),
        root: find(&sections, "UID").is_some_and(|uid| uid.arg == "0"),
        proposals: Vec::new(),
        unseen: Vec::new(),
        complete: find(&sections, "END").is_some(),
    };
    if !report.complete {
        report.unseen.push(Unseen {
            what: "Part of the host".into(),
            why: "The scan's output stopped early (time limit or lost connection): scan again."
                .into(),
        });
    }

    // Ports first: units, containers and bare processes mention theirs.
    let listeners = parse_listeners(section(&sections, "LISTEN"));
    let cgroups = parse_pid_cgroups(section(&sections, "PIDS"));
    let mut unit_ports: HashMap<String, Vec<u16>> = HashMap::new();
    let mut container_ports: HashMap<String, Vec<u16>> = HashMap::new();
    let mut bare: BTreeMap<u32, (String, Vec<u16>)> = BTreeMap::new();
    let mut unowned: Vec<&Listener> = Vec::new();
    for listener in &listeners {
        match owner_of(listener, &cgroups) {
            Some(PortOwner::Unit(unit)) => unit_ports.entry(unit).or_default().push(listener.port),
            Some(PortOwner::Container(id)) => {
                container_ports.entry(id).or_default().push(listener.port)
            }
            Some(PortOwner::Bare { comm, pid }) if listener.tcp => bare
                .entry(pid)
                .or_insert((comm, Vec::new()))
                .1
                .push(listener.port),
            Some(_) => {}
            None if listener.tcp && !listener.is_resolver_stub() => unowned.push(listener),
            None => {}
        }
    }

    propose_docker(&mut report, &sections, &container_ports);
    propose_units(&mut report, &sections, &unit_ports);
    propose_processes(&mut report, &bare, &unowned);
    propose_sites(&mut report, &sections);
    if !report.cgroup.is_supported() {
        report.unseen.push(Unseen {
            what: "Resource use of services and containers".into(),
            why: "This host does not use cgroup v2 alone; per-service use is read from cgroup v2 \
                  only, so it shows as not supported here. Host metrics still work."
                .into(),
        });
    }
    report
}

fn propose_docker(
    report: &mut ScanReport,
    sections: &[(&str, Section)],
    ports: &HashMap<String, Vec<u16>>,
) {
    let in_cgroups = cgroup_containers(section(sections, "CGROUPS"));
    match parse_docker(section(sections, "DOCKER")) {
        DockerView::Listed(containers) => {
            let mut projects: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for container in &containers {
                if let Some(project) = &container.project {
                    projects.entry(project).or_default().push(&container.name);
                }
            }
            for (project, members) in &projects {
                report.proposals.push(Proposal {
                    kind: service(ServiceKind::ComposeProject),
                    name: project.to_string(),
                    locator: Locator::Compose(project.to_string()).to_text(),
                    why: format!(
                        "Compose project with {} running container(s): {}.",
                        members.len(),
                        members.join(", ")
                    ),
                    preselected: true,
                    note: None,
                });
            }
            for container in &containers {
                let why = match &container.project {
                    Some(project) => format!(
                        "Container of the Compose project {project}, image {}.",
                        container.image
                    ),
                    None => format!("Running container of image {}.", container.image),
                };
                report.proposals.push(Proposal {
                    kind: service(ServiceKind::Container),
                    name: container.name.clone(),
                    locator: Locator::Container(container.id.clone()).to_text(),
                    why: why + &listens(ports.get(&container.id)),
                    // A project already covers its containers.
                    preselected: container.project.is_none(),
                    note: None,
                });
            }
        }
        view => {
            for id in &in_cgroups {
                report.proposals.push(Proposal {
                    kind: service(ServiceKind::Container),
                    name: format!("container {}", &id[..12]),
                    locator: Locator::Container(id.clone()).to_text(),
                    why: format!(
                        "Running container seen in the cgroup tree.{}",
                        listens(ports.get(id))
                    ),
                    preselected: true,
                    note: Some(DOCKER_GATE.into()),
                });
            }
            let why = match view {
                DockerView::Denied => Some(
                    "The SSH user may not use Docker. That needs the docker group, which equals \
                     root, or the read-only Docker gate of the agent. Containers are proposed by id.",
                ),
                DockerView::NotRunning => {
                    Some("Docker is installed but its daemon did not answer.")
                }
                DockerView::Failed => Some("docker ps failed or its output was cut."),
                DockerView::Absent if !in_cgroups.is_empty() => Some(
                    "Containers run here but the docker command is not on the SSH user's path.",
                ),
                DockerView::Absent | DockerView::Listed(_) => None,
            };
            if let Some(why) = why {
                report.unseen.push(Unseen {
                    what: "Container names and Compose projects".into(),
                    why: why.into(),
                });
            }
        }
    }
}

fn propose_units(
    report: &mut ScanReport,
    sections: &[(&str, Section)],
    ports: &HashMap<String, Vec<u16>>,
) {
    let lines = section(sections, "UNITS");
    if lines.iter().any(|line| marker(line, "ABSENT").is_some()) {
        report.unseen.push(Unseen {
            what: "systemd services".into(),
            why: "systemctl is not on this host, so no service is proposed from systemd.".into(),
        });
        return;
    }
    let fragments = parse_fragments(section(sections, "UNITFILES"));
    for unit in parse_units(lines) {
        let fragment = fragments.get(&unit.name);
        let here = fragment.is_some_and(|path| written_here(path));
        let base = is_base_unit(&unit.name) && !here;
        let origin = match fragment {
            Some(path) if here => format!("unit file {path}, written on this host"),
            Some(path) => format!("unit file {path}, from a package"),
            None => "unit file not known".to_string(),
        };
        let lead = if base {
            "Running service of the base system"
        } else {
            "Running service"
        };
        let description = if unit.description.is_empty() {
            String::new()
        } else {
            format!(" ({})", unit.description)
        };
        report.proposals.push(Proposal {
            kind: service(ServiceKind::SystemdUnit),
            name: unit.name.trim_end_matches(".service").to_string(),
            locator: Locator::Unit(unit.name.clone()).to_text(),
            why: format!(
                "{lead}{description}; {origin}.{}",
                listens(ports.get(&unit.name))
            ),
            preselected: !base,
            note: None,
        });
    }
}

fn propose_processes(
    report: &mut ScanReport,
    bare: &BTreeMap<u32, (String, Vec<u16>)>,
    unowned: &[&Listener],
) {
    for (comm, ports) in bare.values() {
        let mut sorted = ports.clone();
        sorted.sort_unstable();
        let Some(first) = sorted.first() else {
            continue;
        };
        let name = if valid_comm(comm) {
            comm.clone()
        } else {
            format!("Port {first}")
        };
        report.proposals.push(Proposal {
            kind: service(ServiceKind::BareProcess),
            name,
            locator: Locator::Port(*first).to_text(),
            why: format!(
                "Listens on {} and was not started by systemd or Docker (pm2, nohup, screen).",
                port_list(&sorted)
            ),
            // sshd and the like on a host without systemd are not apps.
            preselected: !is_base_unit(comm),
            note: Some(APPROXIMATE.into()),
        });
    }
    let mut seen: Vec<u16> = Vec::new();
    for listener in unowned {
        if seen.contains(&listener.port) {
            continue;
        }
        seen.push(listener.port);
        report.proposals.push(Proposal {
            kind: service(ServiceKind::BareProcess),
            name: format!("Port {}", listener.port),
            locator: Locator::Port(listener.port).to_text(),
            why: format!(
                "Something listens on {}; the program behind it could not be seen.",
                listener.local
            ),
            preselected: false,
            note: Some(APPROXIMATE.into()),
        });
    }
    if !unowned.is_empty() && !report.root {
        report.unseen.push(Unseen {
            what: "The programs behind listening ports".into(),
            why: "ss names the program behind a port only for the SSH user's own programs unless \
                  it runs as root. Those ports are proposed by number, not ticked."
                .into(),
        });
    }
}

fn propose_sites(report: &mut ScanReport, sections: &[(&str, Section)]) {
    let mut nginx = parse_nginx(section(sections, "NGINX"));
    let caddy = parse_caddy(section(sections, "CADDY"));
    nginx.found.extend(caddy.found);
    nginx.unreadable.extend(caddy.unreadable);
    for site in nginx.found {
        let locator = Locator::Site {
            server: site.server,
            name: site.name.clone(),
        };
        report.proposals.push(Proposal {
            kind: ComponentKind::WebServerSite,
            name: site.name,
            locator: locator.to_text(),
            why: format!("{} site in {}.", site.server.as_str(), site.file),
            preselected: true,
            note: None,
        });
    }
    for path in nginx.unreadable {
        report.unseen.push(Unseen {
            what: format!("Web server sites in {path}"),
            why: "The SSH user may not read it.".into(),
        });
    }
}
