use super::*;
use crate::{Binding, Catalog, ParamSpec};
use std::collections::BTreeMap;

const OUTPUT: &str = "\
Welcome to Ubuntu
SV_PF os ID=ubuntu
SV_PF os VERSION_ID=\"24.04\"
SV_PF disk_free_kb 5242880
SV_PF mem_total_kb 2014000
SV_PF sudo yes
SV_PF ss yes
SV_PF listen 0.0.0.0:22
SV_PF listen [::]:80
SV_PF listen 127.0.0.53%lo:53
SV_PF listen *:8443
SV_PF end
";

fn node(id: &str, module: &str) -> CheckedNode {
    CheckedNode {
        id: id.into(),
        module: module.into(),
        target: Binding::Host {
            host_id: "h1".into(),
        },
        params: BTreeMap::new(),
        needs_root: true,
        source: None,
        timeout_secs: None,
        retry: None,
        continue_on_error: false,
        inputs: BTreeMap::new(),
    }
}

/// Redis with a `port` setting it listens on and a memory floor.
fn listening_module(min_memory_mb: Option<u32>) -> Module {
    let mut module = Catalog::bundled()
        .unwrap()
        .get("database.redis")
        .unwrap()
        .clone();
    module.manifest.params.push(ParamSpec {
        name: "extra_ports".into(),
        label: "Extra ports".into(),
        kind: ParamKind::PortList,
        required: false,
        default: None,
        min: None,
        max: None,
        options: Vec::new(),
        max_len: None,
        suffix: None,
        help: None,
        executes: false,
    });
    module.manifest.listens = vec!["extra_ports".into()];
    module.manifest.min_memory_mb = min_memory_mb;
    module
}

fn codes(items: &[PreflightItem]) -> Vec<(&'static str, Level)> {
    items.iter().map(|i| (i.code, i.level)).collect()
}

#[test]
fn the_script_output_is_read_and_noise_is_ignored() {
    let facts = parse_host_facts(OUTPUT);
    assert_eq!(facts.os, Some(("ubuntu".into(), "24.04".into())));
    assert_eq!(facts.disk_free_kb, Some(5_242_880));
    assert_eq!(facts.mem_total_kb, Some(2_014_000));
    assert_eq!(facts.sudo, Some(true));
    assert!(facts.ports_checked);
    assert_eq!(
        facts.listening.iter().copied().collect::<Vec<_>>(),
        [22, 53, 80, 8443]
    );
    assert_eq!(
        parse_host_facts("garbage\nSV_PF disk_free_kb x\n"),
        PreflightFacts::default()
    );
}

#[test]
fn a_healthy_supported_host_has_nothing_to_say() {
    let catalog = Catalog::bundled().unwrap();
    let redis = catalog.get("database.redis").unwrap();
    let db = node("db", "database.redis");
    let facts = parse_host_facts(OUTPUT);
    assert!(host_items("h1", "web-1", &facts, &[(&db, redis)], true).is_empty());
}

#[test]
fn an_unsupported_or_unknown_system_blocks_the_run_and_names_the_module() {
    let catalog = Catalog::bundled().unwrap();
    let redis = catalog.get("database.redis").unwrap();
    let db = node("db", "database.redis");
    let mut facts = parse_host_facts(OUTPUT);
    facts.os = Some(("alpine".into(), "3.20".into()));
    let items = host_items("h1", "web-1", &facts, &[(&db, redis)], true);
    assert_eq!(codes(&items), [("unsupported_os", Level::Blocker)]);
    assert!(items[0].message.contains(&redis.manifest.name));
    assert!(items[0].message.contains("web-1 runs alpine 3.20"));
    assert_eq!(items[0].node_id.as_deref(), Some("db"));
    facts.os = None;
    let items = host_items("h1", "web-1", &facts, &[(&db, redis)], true);
    assert_eq!(codes(&items), [("unknown_os", Level::Blocker)]);
}

#[test]
fn a_host_without_sudo_blocks_only_a_run_that_needs_root() {
    let mut facts = parse_host_facts(OUTPUT);
    facts.sudo = Some(false);
    let items = host_items("h1", "web-1", &facts, &[], true);
    assert_eq!(codes(&items), [("sudo_missing", Level::Blocker)]);
    assert!(host_items("h1", "web-1", &facts, &[], false).is_empty());
}

#[test]
fn free_space_below_one_gib_warns_and_below_200_mib_blocks() {
    let mut facts = parse_host_facts(OUTPUT);
    let at = |facts: &PreflightFacts| codes(&host_items("h1", "web-1", facts, &[], false));
    facts.disk_free_kb = Some(1024 * 1024);
    assert!(at(&facts).is_empty());
    facts.disk_free_kb = Some(1024 * 1024 - 1);
    assert_eq!(at(&facts), [("disk_low", Level::Warning)]);
    facts.disk_free_kb = Some(200 * 1024);
    assert_eq!(at(&facts), [("disk_low", Level::Warning)]);
    facts.disk_free_kb = Some(200 * 1024 - 1);
    assert_eq!(at(&facts), [("disk_full", Level::Blocker)]);
    facts.disk_free_kb = None;
    assert_eq!(at(&facts), [("disk_unknown", Level::Info)]);
}

#[test]
fn a_module_wanting_more_memory_than_the_host_has_warns() {
    let facts = parse_host_facts(OUTPUT); // 1966 MiB
    let db = node("db", "database.redis");
    let small = listening_module(Some(1024));
    assert!(host_items("h1", "web-1", &facts, &[(&db, &small)], true).is_empty());
    let big = listening_module(Some(4096));
    let items = host_items("h1", "web-1", &facts, &[(&db, &big)], true);
    assert_eq!(codes(&items), [("memory_low", Level::Warning)]);
    assert!(
        items[0].message.contains("4096 MiB"),
        "{}",
        items[0].message
    );
    let mut unknown = facts.clone();
    unknown.mem_total_kb = None;
    let items = host_items("h1", "web-1", &unknown, &[(&db, &big)], true);
    assert_eq!(codes(&items), [("memory_unknown", Level::Info)]);
}

#[test]
fn a_port_the_module_listens_on_that_is_taken_warns_by_number() {
    let facts = parse_host_facts(OUTPUT);
    let module = listening_module(None);
    let mut db = node("db", "database.redis");
    db.params.insert(
        "extra_ports".into(),
        ParamValue::Text("80/tcp 8443 53/udp 9000".into()),
    );
    assert_eq!(listen_ports(&db, &module), [80, 8443, 9000]);
    let items = host_items("h1", "web-1", &facts, &[(&db, &module)], true);
    assert_eq!(
        codes(&items),
        [
            ("port_in_use", Level::Warning),
            ("port_in_use", Level::Warning)
        ]
    );
    assert!(items[0]
        .message
        .starts_with("Port 80 is already in use on web-1"));
    assert!(items[1].message.starts_with("Port 8443 "));

    let mut no_ss = facts.clone();
    no_ss.ports_checked = false;
    let items = host_items("h1", "web-1", &no_ss, &[(&db, &module)], true);
    assert_eq!(codes(&items), [("ports_unchecked", Level::Info)]);
}

#[test]
fn a_report_sorts_blockers_first_and_can_run_only_without_them() {
    let item = |level, code| PreflightItem {
        host_id: None,
        node_id: None,
        level,
        code,
        message: String::new(),
    };
    let report = PreflightReport::new(vec![
        item(Level::Info, "a"),
        item(Level::Blocker, "b"),
        item(Level::Warning, "c"),
    ]);
    assert_eq!(
        report.items.iter().map(|i| i.code).collect::<Vec<_>>(),
        ["b", "c", "a"]
    );
    assert!(!report.can_run);
    assert!(PreflightReport::new(vec![item(Level::Warning, "w")]).can_run);
    assert_eq!(Level::Blocker.as_str(), "blocker");
}

#[test]
fn validation_problems_become_blockers_written_as_sentences() {
    let items = problem_items(&[Problem {
        node: Some("db".into()),
        message: "connect this node to the host or device it runs on".into(),
    }]);
    assert_eq!(codes(&items), [("invalid", Level::Blocker)]);
    assert_eq!(
        items[0].message,
        "Connect this node to the host or device it runs on."
    );
}

#[test]
fn the_manifest_fields_are_checked() {
    let mut m = listening_module(Some(512)).manifest;
    assert!(check_manifest(&m).is_ok());
    m.min_memory_mb = Some(0);
    assert!(check_manifest(&m).is_err());
    m.min_memory_mb = None;
    m.listens = vec!["extra_ports".into(), "extra_ports".into()];
    assert!(check_manifest(&m).is_err());
    m.listens = vec!["password".into()];
    assert!(check_manifest(&m).is_err());
    let toml_text = include_str!("../../modules/database/redis/module.toml");
    // Top-level keys go before the first `[[params]]` table.
    let text = format!("min_memory_mb = 256\nrisk = \"high\"\n{toml_text}");
    let parsed: Manifest = toml::from_str(&text).unwrap();
    assert_eq!(parsed.risk, Some(crate::Risk::High));
    assert_eq!(parsed.min_memory_mb, Some(256));
}

#[test]
fn the_script_is_read_only_and_never_uses_sudo() {
    assert!(!PREFLIGHT_SCRIPT.contains("sudo -"));
    for word in ["rm ", "mv ", "tee ", ">/etc", "> /"] {
        assert!(!PREFLIGHT_SCRIPT.contains(word), "{word}");
    }
    assert!(PREFLIGHT_SCRIPT.contains("ss -ltnH"));
}
