//! The scan and the usage read against output captured on real hosts
//! (Ubuntu 24.04 as root with host nginx and a Compose app, the same host
//! as an unprivileged user, a second Ubuntu 24.04 whose web server runs in
//! a container; names, images and ids replaced), against a host written by
//! hand from the documentation (cgroup v1, a Caddyfile, a bare process),
//! and against cut and hostile output.

use super::*;
use crate::cgroup::CgroupVersion;
use crate::model::{ComponentKind, ServiceKind};

mod usage;

const ROOT: &str = include_str!("../../tests/fixtures/scan/ubuntu-24.04-root.txt");
const UNPRIVILEGED: &str = include_str!("../../tests/fixtures/scan/ubuntu-24.04-unprivileged.txt");
const CONTAINERS: &str = include_str!("../../tests/fixtures/scan/ubuntu-24.04-containers.txt");
const HAND: &str = include_str!("../../tests/fixtures/scan/hand-written-v1-caddy-bare.txt");

fn named<'a>(report: &'a ScanReport, kind: ComponentKind, name: &str) -> &'a Proposal {
    report
        .proposals
        .iter()
        .find(|p| p.kind == kind && p.name == name)
        .unwrap_or_else(|| panic!("no {kind} named {name}"))
}

fn service(kind: ServiceKind) -> ComponentKind {
    ComponentKind::HostService(kind)
}

#[test]
fn every_proposal_has_a_locator_that_parses_for_its_kind() {
    for text in [ROOT, UNPRIVILEGED, CONTAINERS, HAND] {
        let report = parse_scan(text);
        assert!(!report.proposals.is_empty());
        for proposal in &report.proposals {
            let locator = Locator::parse(proposal.kind, &proposal.locator);
            assert!(locator.is_some(), "{proposal:?}");
            assert!(proposal.why.ends_with('.'), "{proposal:?}");
        }
    }
}

#[test]
fn a_root_scan_proposes_the_compose_app_its_containers_and_the_host_services() {
    let report = parse_scan(ROOT);
    assert!(report.complete && report.root);
    assert_eq!(report.cgroup, CgroupVersion::V2);
    assert!(report.unseen.is_empty(), "{:?}", report.unseen);

    let project = named(&report, service(ServiceKind::ComposeProject), "blog");
    assert!(project.preselected);
    assert!(project.why.contains("blog-web-1") && project.why.contains("blog-cache-1"));
    let web = named(&report, service(ServiceKind::Container), "blog-web-1");
    assert!(!web.preselected, "the project covers it");
    assert_eq!(web.locator.len(), 64);
    assert!(web.why.contains("nginx:alpine"));

    let nginx = named(&report, service(ServiceKind::SystemdUnit), "nginx");
    assert!(nginx.preselected);
    assert!(nginx.why.contains("Listens on 80."), "{}", nginx.why);
    let billing = named(&report, service(ServiceKind::SystemdUnit), "billing");
    assert!(billing.preselected && billing.why.contains("written on this host"));
    for base in ["ssh", "cron", "docker", "systemd-journald", "getty@tty1"] {
        let unit = named(&report, service(ServiceKind::SystemdUnit), base);
        assert!(!unit.preselected, "{base} is base");
    }
    let ssh = named(&report, service(ServiceKind::SystemdUnit), "ssh");
    assert!(ssh.why.contains("Listens on 22."), "{}", ssh.why);

    // Ports of units, containers and Docker's proxy are not proposed alone.
    let processes = report
        .proposals
        .iter()
        .filter(|p| p.kind == service(ServiceKind::BareProcess))
        .count();
    assert_eq!(processes, 0);
    // nginx's default site is the catch-all `_`: no site to propose.
    assert!(!report
        .proposals
        .iter()
        .any(|p| p.kind == ComponentKind::WebServerSite));
}

#[test]
fn without_docker_access_containers_are_proposed_by_id_and_the_gap_is_said() {
    let report = parse_scan(UNPRIVILEGED);
    assert!(report.complete && !report.root);
    let containers: Vec<&Proposal> = report
        .proposals
        .iter()
        .filter(|p| p.kind == service(ServiceKind::Container))
        .collect();
    assert_eq!(containers.len(), 2, "never dropped");
    for container in containers {
        assert!(container.name.starts_with("container "));
        assert_eq!(
            container.note.as_deref(),
            Some("name needs the Docker gate or the docker group")
        );
        assert!(container.preselected);
    }
    assert!(!report
        .proposals
        .iter()
        .any(|p| p.kind == service(ServiceKind::ComposeProject)));
    let what: Vec<&str> = report.unseen.iter().map(|u| u.what.as_str()).collect();
    assert!(
        what.contains(&"Container names and Compose projects"),
        "{what:?}"
    );
    assert!(
        what.contains(&"The programs behind listening ports"),
        "{what:?}"
    );
    // Ports whose program is hidden are offered by number, not ticked; the
    // resolver stub on 127.0.0.53 is left out.
    let ports: Vec<&str> = report
        .proposals
        .iter()
        .filter(|p| p.kind == service(ServiceKind::BareProcess))
        .map(|p| p.locator.as_str())
        .collect();
    assert_eq!(ports, ["port:8081", "port:80", "port:22"]);
    assert!(report
        .proposals
        .iter()
        .filter(|p| p.kind == service(ServiceKind::BareProcess))
        .all(|p| !p.preselected));
    // Units are still listed: systemctl needs no privilege.
    named(&report, service(ServiceKind::SystemdUnit), "nginx");
}

#[test]
fn a_web_server_in_a_container_gives_its_ports_to_the_container() {
    let report = parse_scan(CONTAINERS);
    let project = named(&report, service(ServiceKind::ComposeProject), "shop");
    assert!(project
        .why
        .starts_with("Compose project with 6 running container(s)"));
    let web = named(&report, service(ServiceKind::Container), "shop-web-1");
    assert!(web.why.contains("Listens on 80, 443."), "{}", web.why);
    assert!(!report
        .proposals
        .iter()
        .any(|p| p.kind == service(ServiceKind::BareProcess)));
    assert_eq!(
        report
            .proposals
            .iter()
            .filter(|p| p.kind == service(ServiceKind::Container))
            .count(),
        6
    );
}

#[test]
fn a_cgroup_v1_host_with_caddy_and_a_bare_process_is_read_and_its_limits_said() {
    let report = parse_scan(HAND);
    assert_eq!(report.cgroup, CgroupVersion::V1);
    let node = named(&report, service(ServiceKind::BareProcess), "node");
    assert_eq!(node.locator, "port:3000");
    assert!(node.preselected);
    assert!(node.why.contains("3000, 3001"), "{}", node.why);
    assert!(node.note.as_deref().unwrap().contains("approximate"));
    let sites: Vec<&str> = report
        .proposals
        .iter()
        .filter(|p| p.kind == ComponentKind::WebServerSite)
        .map(|p| p.locator.as_str())
        .collect();
    assert_eq!(
        sites,
        [
            "nginx:shop.example.com",
            "caddy:blog.example.com",
            "caddy:www.blog.example.com"
        ]
    );
    let what: Vec<&str> = report.unseen.iter().map(|u| u.what.as_str()).collect();
    assert!(what.contains(&"Resource use of services and containers"));
    assert!(what.contains(&"Web server sites in /etc/nginx/conf.d"));
    assert!(what.contains(&"systemd services"));
    assert!(
        !what.contains(&"Container names and Compose projects"),
        "no Docker here"
    );
}

#[test]
fn a_cut_scan_says_so_and_keeps_what_it_read() {
    let cut = &ROOT[..ROOT.find("@@DOCKER").unwrap()];
    let report = parse_scan(cut);
    assert!(!report.complete);
    assert!(report.unseen.iter().any(|u| u.what == "Part of the host"));
    named(&report, service(ServiceKind::SystemdUnit), "nginx");
    // Every prefix parses without a panic.
    for end in (0..ROOT.len()).step_by(97) {
        if ROOT.is_char_boundary(end) {
            let _ = parse_scan(&ROOT[..end]);
        }
    }
}

#[test]
fn hostile_lines_never_become_a_locator() {
    let text = "@@SCAN 1\n@@UID 1000\n@@UNITS\n\
        evil;rm.service loaded active running x\n\
        $(id).service loaded active running x\n\
        @@DOCKER\nzz|name with space|img|running|p|s\n@@EXIT 0\n\
        @@LISTEN\ntcp LISTEN 0 1 0.0.0.0:99999 0.0.0.0:*\n\
        @@NGINX\n@@FILE /etc/nginx/x\nserver_name $host `id` ../x a/b;\n\
        @@CADDY\n@foo {\n(snippet) {\n@@END\n";
    let report = parse_scan(text);
    assert!(report.proposals.is_empty(), "{:?}", report.proposals);
}
