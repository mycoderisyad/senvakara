use super::*;
use crate::{Binding, CheckedNode};
use std::collections::BTreeMap;

use Risk::{High, Low, Medium};

/// The risk of applying and of removing every bundled module. A manifest
/// change that moves a module to another class must change this table too.
const TABLE: &[(&str, Risk, Risk)] = &[
    ("android.device", Low, Low),
    ("android.device_shell", High, High),
    ("android.install_apk", Medium, Medium),
    ("android.launch_app", Low, Medium),
    ("android.screenshot", Low, Medium),
    ("android.uninstall_package", Medium, Medium),
    ("app.adminer", Medium, Medium),
    ("app.forgejo", Medium, Medium),
    ("app.mailpit", Medium, Medium),
    ("app.meilisearch", Medium, Medium),
    ("app.monitoring", Medium, Medium),
    ("app.n8n", Medium, Medium),
    ("app.object_storage", Medium, Medium),
    ("app.umami", Medium, Medium),
    ("app.uptime_kuma", Medium, Medium),
    ("app.vaultwarden", Medium, Medium),
    ("automation.copy_files", Medium, Medium),
    ("automation.custom_script", High, High),
    ("automation.wait", Low, Low),
    ("database.mariadb", Medium, Medium),
    ("database.postgresql", Medium, Medium),
    ("database.redis", Medium, Medium),
    ("database.valkey", Medium, Medium),
    ("deployment.flutter_deploy", Medium, Medium),
    ("deployment.github_deploy", High, High),
    ("host.ssh", Low, Low),
    ("host.this_pc", Low, Low),
    ("integration.github_repo", Low, Low),
    ("monitoring.agent", Medium, Medium),
    ("monitoring.certificate", Low, Low),
    ("monitoring.container", Low, Low),
    ("monitoring.disk", Low, Low),
    ("monitoring.hub", Medium, Medium),
    ("monitoring.http", Low, Low),
    ("monitoring.memory", Low, Low),
    ("monitoring.systemd_unit", Low, Low),
    ("monitoring.tcp_port", Low, Low),
    ("networking.caddy", High, High),
    ("networking.cloudflared", High, High),
    ("networking.firewall", High, High),
    ("networking.nginx", High, High),
    ("networking.tailscale", High, High),
    ("networking.time_sync", Medium, Medium),
    ("networking.wireguard", High, High),
    ("runtime.docker", Medium, Medium),
    ("runtime.go", Medium, Medium),
    ("runtime.nodejs", Medium, Medium),
    ("runtime.python", Medium, Medium),
    ("security.fail2ban", Medium, Medium),
    ("security.ssh_hardening", High, High),
    ("security.sudo_user", Medium, Medium),
    ("security.swap_file", Medium, Medium),
    ("security.sysctl_hardening", High, High),
    ("security.system_update", Medium, Medium),
    ("security.unattended_upgrades", Medium, Medium),
];

fn catalog() -> Catalog {
    Catalog::bundled().unwrap()
}

#[test]
fn every_bundled_module_has_the_pinned_class_for_apply_and_remove() {
    let catalog = catalog();
    assert_eq!(TABLE.len(), catalog.len(), "a module is missing from TABLE");
    for &(id, apply, remove) in TABLE {
        let module = catalog.get(id).unwrap_or_else(|| panic!("{id} is gone"));
        assert_eq!(risk(module, Action::Apply).level, apply, "apply {id}");
        assert_eq!(risk(module, Action::Remove).level, remove, "remove {id}");
    }
}

#[test]
fn guarded_changes_name_the_rollback_timer() {
    let catalog = catalog();
    for id in [
        "security.ssh_hardening",
        "networking.firewall",
        "networking.tailscale",
    ] {
        let module = catalog.get(id).unwrap();
        for action in [Action::Apply, Action::Remove] {
            let note = risk(module, action);
            assert_eq!(note.level, High);
            assert_eq!(note.reasons[0], REASON_GUARD, "{id}");
        }
        let stop = risk(module, Action::Stop);
        assert!(stop.reasons.contains(&REASON_GUARD_SERVICE), "{id}");
        assert!(!risk(module, Action::Start).reasons.contains(&REASON_GUARD));
    }
}

#[test]
fn remove_stop_and_restart_say_what_happens_to_the_service() {
    let catalog = catalog();
    let redis = catalog.get("database.redis").unwrap();
    let remove = risk(redis, Action::Remove);
    assert_eq!(remove.level, Medium);
    assert!(remove.reasons.contains(&REASON_REMOVE));
    assert!(risk(redis, Action::Stop).reasons.contains(&REASON_STOP));
    assert!(risk(redis, Action::Restart)
        .reasons
        .contains(&REASON_RESTART));
    assert!(!risk(redis, Action::Start).reasons.contains(&REASON_STOP));
    let apply = risk(redis, Action::Apply);
    assert_eq!(apply.reasons, [REASON_ROOT, REASON_INSTALL]);
}

#[test]
fn custom_scripts_are_high_and_monitors_are_low_whatever_the_action() {
    let catalog = catalog();
    let script = risk(
        catalog.get("automation.custom_script").unwrap(),
        Action::Apply,
    );
    assert_eq!(script.level, High);
    assert!(script.reasons.contains(&REASON_USER_SCRIPT));
    let monitor = catalog.get("monitoring.http").unwrap();
    for action in [
        Action::Apply,
        Action::Remove,
        Action::Start,
        Action::Stop,
        Action::Restart,
    ] {
        let note = risk(monitor, action);
        assert_eq!((note.level, note.reasons), (Low, vec![REASON_READ_ONLY]));
    }
}

#[test]
fn copying_files_is_medium_because_it_writes_on_the_target() {
    let copy = catalog().get("automation.copy_files").unwrap().clone();
    for action in [Action::Apply, Action::Remove] {
        let note = risk(&copy, action);
        assert_eq!(
            (note.level, note.reasons),
            (Medium, vec![REASON_WRITES_FILES])
        );
    }
    let wait = risk(catalog().get("automation.wait").unwrap(), Action::Apply);
    assert_eq!(wait.reasons, [REASON_READ_ONLY]);
}

#[test]
fn a_manifest_risk_replaces_the_level_but_keeps_the_reasons() {
    let mut module = catalog().get("database.redis").unwrap().clone();
    module.manifest.risk = Some(High);
    let note = risk(&module, Action::Apply);
    assert_eq!(note.level, High);
    assert_eq!(note.reasons, [REASON_ROOT, REASON_INSTALL]);
    module.manifest.risk = Some(Low);
    assert_eq!(risk(&module, Action::Remove).level, Low);
    assert!(risk(&module, Action::Remove)
        .reasons
        .contains(&REASON_REMOVE));
}

#[test]
fn risk_names_match_their_json_form() {
    for level in [Low, Medium, High] {
        let json = serde_json::to_string(&level).unwrap();
        assert_eq!(json, format!("\"{}\"", level.as_str()));
        assert_eq!(serde_json::from_str::<Risk>(&json).unwrap(), level);
        assert!(level.label().ends_with("risk"));
    }
    assert!(Low < Medium && Medium < High);
}

fn step(id: &str, module: &str, needs_root: bool) -> CheckedNode {
    CheckedNode {
        id: id.into(),
        module: module.into(),
        target: Binding::Host {
            host_id: "h".into(),
        },
        params: BTreeMap::new(),
        needs_root,
        source: None,
        timeout_secs: None,
        retry: None,
        continue_on_error: false,
        inputs: BTreeMap::new(),
    }
}

#[test]
fn a_run_takes_the_highest_class_of_its_steps() {
    let catalog = catalog();
    let plan = |steps: Vec<CheckedNode>| Plan {
        waits_for: vec![Vec::new(); steps.len()],
        incoming: vec![Vec::new(); steps.len()],
        steps,
    };
    let (level, notes) = run_risk(&plan(Vec::new()), &catalog);
    assert_eq!((level, notes.len()), (Low, 0));

    let calm = plan(vec![
        step("probe", "monitoring.disk", false),
        step("db", "database.redis", true),
    ]);
    let (level, notes) = run_risk(&calm, &catalog);
    assert_eq!(level, Medium);
    assert_eq!(notes[0].level, Low);
    assert_eq!(notes[1].node_id, "db");

    let risky = plan(vec![
        step("db", "database.redis", true),
        step("ssh", "security.ssh_hardening", true),
    ]);
    let (level, notes) = run_risk(&risky, &catalog);
    assert_eq!(level, High);
    assert_eq!(notes[1].reasons[0], REASON_GUARD);
}

#[test]
fn a_step_switched_to_root_counts_as_root() {
    let catalog = catalog();
    let plan = Plan {
        steps: vec![step("shot", "android.screenshot", true)],
        waits_for: vec![Vec::new()],
        incoming: vec![Vec::new()],
    };
    let (level, notes) = run_risk(&plan, &catalog);
    assert_eq!(level, Medium);
    assert!(notes[0].reasons.contains(&REASON_ROOT));
}
