//! The host scan, the usage read of found components and stored
//! locators.

use senvakara_monitor_core::model::{ComponentKind, ServiceKind};
use senvakara_monitor_core::scan::{
    parse_scan, parse_usage, usage_script, Locator, SiteServer, MAX_COMM_LEN,
};

use super::mutate::{debug_len, fixture, linear, run, text, Inputs};

/// The usage fixture's targets, as `scan/tests/usage.rs` names them.
fn targets() -> Vec<Locator> {
    vec![
        Locator::Unit("ssh.service".into()),
        Locator::Unit("nope.service".into()),
        Locator::Compose("shop".into()),
        Locator::Container(
            "41a654d73be2dcfea3cd60207c04b841b18835a531b1260f93a308864ceee590".into(),
        ),
        Locator::Port(22),
        Locator::Comm("haveged".into()),
        Locator::Port(9),
        Locator::Site {
            server: SiteServer::Nginx,
            name: "shop.example.com".into(),
        },
    ]
}

#[test]
fn hostile_scan_output_gives_a_bounded_report() {
    let files: Vec<Vec<u8>> = [
        "ubuntu-24.04-root.txt",
        "ubuntu-24.04-unprivileged.txt",
        "ubuntu-24.04-containers.txt",
        "hand-written-v1-caddy-bare.txt",
    ]
    .iter()
    .map(|name| fixture(&format!("scan/{name}")))
    .collect();
    let seeds: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0601, &seeds, 600);
    run("scan/parse_scan", &inputs, linear, |input| {
        debug_len(&parse_scan(&text(input)))
    });
}

#[test]
fn hostile_usage_output_gives_one_bounded_read_per_target() {
    let files: Vec<Vec<u8>> = [
        "usage-ubuntu-24.04-first.txt",
        "usage-ubuntu-24.04-second.txt",
        "usage-ubuntu-24.04-unprivileged.txt",
    ]
    .iter()
    .map(|name| fixture(&format!("scan/{name}")))
    .collect();
    let seeds: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0602, &seeds, 400).with([
        b"@@USE 1\n@@C 18446744073709551616\n@@F cpu.stat\nusage_usec 1\n".to_vec(),
        b"@@USE 1\n@@C 7\n@@C 7\n@@P 1\n@@P 1\n".repeat(10_000),
        b"@@C -1\n@@MEMBER \n@@F \n@@P \n@@GONE\n".repeat(10_000),
    ]);
    let targets = targets();
    let script = usage_script(&targets);
    assert!(!script.is_empty());
    run("scan/parse_usage", &inputs, linear, |input| {
        let read = parse_usage(&text(input), &targets);
        assert_eq!(read.targets.len(), targets.len(), "one read per target");
        let none = parse_usage(&text(input), &[]);
        assert!(none.targets.is_empty());
        debug_len(&read) + debug_len(&none)
    });
}

#[test]
fn stored_locators_parse_back_or_not_at_all() {
    let kinds = [
        ComponentKind::HostService(ServiceKind::SystemdUnit),
        ComponentKind::HostService(ServiceKind::Container),
        ComponentKind::HostService(ServiceKind::ComposeProject),
        ComponentKind::HostService(ServiceKind::BareProcess),
        ComponentKind::WebServerSite,
        ComponentKind::WebEndpoint,
    ];
    let texts: Vec<Vec<u8>> = targets()
        .iter()
        .map(|locator| locator.to_text().into_bytes())
        .chain([
            b"port:65535".to_vec(),
            b"comm:node".to_vec(),
            b"caddy:a.example".to_vec(),
        ])
        .collect();
    let seeds: Vec<&[u8]> = texts.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0603, &seeds, 3000);
    run("scan/Locator::parse", &inputs, linear, |input| {
        let input = text(input);
        let mut size = 0;
        for kind in kinds {
            if let Some(locator) = Locator::parse(kind, &input) {
                assert_eq!(locator.kind(), kind);
                assert_eq!(
                    locator.to_text(),
                    input,
                    "a parsed locator reads back as stored"
                );
                if let Locator::Comm(comm) = &locator {
                    assert!(comm.len() <= MAX_COMM_LEN);
                }
                size += debug_len(&locator);
            }
        }
        size
    });
}
