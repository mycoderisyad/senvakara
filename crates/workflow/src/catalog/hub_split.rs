//! Tests of the monitoring modules after ADR-057: the hub runs as its own
//! user and unit (`senvakara-hub`), the collector opens no IP socket, and
//! every change that frees or moves the intake port takes the proxy sites
//! down first.

use super::Catalog;

/// The file `name` of module `id`, as bundled.
fn file(id: &str, name: &str) -> String {
    let catalog = Catalog::bundled().unwrap();
    let module = catalog.get(id).unwrap();
    module.files.get(name).cloned().expect(name)
}

/// The lines of a unit file, without comments, line ends trimmed.
fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim_end)
        .filter(|line| !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// Where `needle` starts in `text`; the test fails when it is not there.
fn at(text: &str, needle: &str) -> usize {
    text.find(needle).expect(needle)
}

#[test]
fn the_hub_runs_as_its_own_service_with_its_units_and_settings_file() {
    let catalog = Catalog::bundled().unwrap();
    let hub = catalog.get("monitoring.hub").unwrap();
    assert!(!hub.is_monitor(), "it runs like an installing module");
    assert_eq!(hub.manifest.needs, vec![crate::Permission::Root]);
    let unit = hub
        .manifest
        .service
        .as_ref()
        .and_then(|s| s.unit.as_deref());
    assert_eq!(unit, Some("senvakara-hub"));
    for file in [
        "check.sh",
        "apply.sh",
        "health.sh",
        "remove.sh",
        "settings.bash",
        "hub.service",
        "hub.socket",
    ] {
        assert!(hub.files.contains_key(file), "{file}");
    }
    let agent = catalog.get("monitoring.agent").unwrap();
    assert_eq!(hub.manifest.os, agent.manifest.os, "the agent's systems");
}

#[test]
fn only_the_agents_user_can_open_the_hubs_socket() {
    let socket = lines(&file("monitoring.hub", "hub.socket"));
    for line in [
        "ListenStream=/run/senvakara-hub/hub.sock",
        "SocketUser=senvakara-agent",
        "SocketGroup=senvakara-agent",
        "SocketMode=0600",
        "Accept=no",
    ] {
        assert!(socket.iter().any(|l| l == line), "{line}");
    }
}

#[test]
fn the_hub_service_runs_as_its_own_user_away_from_the_collectors_data() {
    let service = lines(&file("monitoring.hub", "hub.service"));
    let has = |line: &str| service.iter().any(|l| l == line);
    for line in [
        "ExecStart=/usr/local/bin/senvakara-agent hub --config /etc/senvakara/hub.json",
        "User=senvakara-hub",
        "Group=senvakara-hub",
        "Requires=senvakara-hub.socket",
        "StandardInput=socket",
        "StandardOutput=journal",
        "StateDirectory=senvakara-hub",
        "StateDirectoryMode=0700",
        "NoNewPrivileges=yes",
        "ProtectSystem=strict",
        "CapabilityBoundingSet=",
        "IPAddressDeny=any",
        "IPAddressAllow=localhost",
    ] {
        assert!(has(line), "{line}");
    }
    // The network the settings need comes from the drop-in, not the unit.
    assert!(!has("IPAddressAllow=any"));
    let hidden = service
        .iter()
        .find(|l| l.starts_with("InaccessiblePaths="))
        .expect("InaccessiblePaths");
    for path in [
        "-/var/log",
        "-/var/lib/senvakara-agent",
        "-/run/senvakara",
        "-/run/senvakara-gate",
        "-/run/docker.sock",
    ] {
        assert!(hidden.split(' ').any(|p| p.ends_with(path)), "{path}");
    }
    assert!(!service.iter().any(|l| l.starts_with("SupplementaryGroups")));
}

#[test]
fn the_collector_opens_no_ip_socket_and_never_runs_a_hub() {
    let agent = lines(&file("monitoring.agent", "agent.service"));
    assert!(agent.iter().any(|l| l == "RestrictAddressFamilies=AF_UNIX"));
    assert!(agent.iter().any(|l| l == "IPAddressDeny=any"));
    assert!(!agent.iter().any(|l| l.starts_with("IPAddressAllow")));
    let catalog = Catalog::bundled().unwrap();
    for id in ["monitoring.agent", "monitoring.hub"] {
        for (name, text) in &catalog.get(id).unwrap().files {
            assert!(!text.contains("--hub-config"), "{id} {name}");
        }
    }
    // The hub's network drop-in belongs to the hub's unit.
    let settings = file("monitoring.hub", "settings.bash");
    assert!(settings.contains("net_dir=$units/senvakara-hub.service.d\n"));
}

#[test]
fn removing_the_agent_or_the_hub_takes_the_proxy_sites_down_before_the_port_is_free() {
    // MON-IMPL-51: a hub site left behind forwards public intake (keys
    // and tokens) to whoever binds the freed loopback port next.
    for module in ["monitoring.agent", "monitoring.hub"] {
        let remove = file(module, "remove.sh");
        let port = at(
            &remove,
            "systemctl disable --now senvakara-hub.service senvakara-hub.socket",
        );
        for site in [
            "/etc/caddy/conf.d/senvakara-hub.caddy",
            "/etc/nginx/conf.d/senvakara-hub.conf",
        ] {
            assert!(at(&remove, site) < port, "{module} removes {site} first");
        }
    }
    let agent = file("monitoring.agent", "remove.sh");
    let hub_gone = at(&agent, "systemctl disable --now senvakara-hub.service");
    let agent_gone = at(&agent, "systemctl disable --now senvakara-agent");
    assert!(
        hub_gone < agent_gone,
        "the hub stops before its socket's user"
    );
    assert!(agent.contains("for account in senvakara-hub "));
}

#[test]
fn a_hub_inside_the_agent_moves_out_with_its_sites_down_first() {
    // The agent's update drops the old drop-in after the sites are down.
    let agent = file("monitoring.agent", "apply.sh");
    let block = at(&agent, "if [ -e \"$old_hub\" ]; then");
    let site = at(&agent, "site=/etc/caddy/conf.d/senvakara-hub.caddy");
    let dropin = at(&agent, "rm -f \"$old_hub\"");
    assert!(block < site && site < dropin);
    let check = file("monitoring.agent", "check.sh");
    assert!(check.contains("senvakara-agent.service.d/senvakara-hub.conf"));

    let hub = file("monitoring.hub", "apply.sh");
    // Sites down, then the agent restarted without the hub.
    let sites = at(&hub, "  sites_down\n  rm -f \"$old_dropin\"");
    let agent_restart = at(&hub, "systemctl restart senvakara-agent");
    assert!(sites < agent_restart);
    // hub.db moves last of its files, and before the hub starts on it.
    assert!(hub.contains("for f in hub.db-wal hub.db-shm hub.db; do"));
    let moved = at(&hub, "mv -f \"$old_data/$f\" \"$hub_data/$f\"");
    let start = at(&hub, "systemctl restart senvakara-hub.service");
    assert!(agent_restart < moved && moved < start);
    // A site is written only once the hub itself holds the port.
    let holds = at(&hub, "*\"pid=$pid,\"*");
    let site = at(&hub, "put_site \"render_$proxy\"");
    assert!(start < holds && holds < site);
    // Two stores are refused before anything changes.
    let refused = at(&hub, "require_one_store\n");
    assert!(refused < at(&hub, "changed=0"));
    let check = file("monitoring.hub", "check.sh");
    assert!(check.contains("require_one_store\n"));
    assert!(check.contains("if [ -e \"$old_dropin\" ]; then"));
}

#[test]
fn the_hub_file_carries_the_agents_write_secret_hash() {
    let settings = file("monitoring.hub", "settings.bash");
    assert!(settings.contains("\"secret_sha256\": \"%s\""));
    let read = at(&settings, "secret=$(sed -n");
    let checked = at(&settings, "check-hub --config /dev/stdin");
    assert!(read < checked, "the secret is in the file the hub checks");
    let apply = file("monitoring.hub", "apply.sh");
    assert!(apply.contains("put \"$hub_conf\" 640 root:senvakara-hub"));
}
