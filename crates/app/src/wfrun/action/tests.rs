use super::*;
use std::collections::BTreeMap;

fn systemd(unit: &str) -> Service {
    Service {
        kind: ServiceKind::Systemd,
        unit: Some(unit.into()),
        units: BTreeMap::new(),
        project: None,
        dir: None,
        details: Vec::new(),
    }
}

fn compose(project: &str, dir: &str) -> Service {
    Service {
        kind: ServiceKind::Compose,
        unit: None,
        units: BTreeMap::new(),
        project: Some(project.into()),
        dir: Some(dir.into()),
        details: Vec::new(),
    }
}

#[test]
fn a_unit_goes_to_the_fixed_script_as_a_separate_argument() {
    let (script, args) = service_args(&systemd("nginx"), NodeAction::Start, None).unwrap();
    assert_eq!(script, SYSTEMD_ACTION);
    assert_eq!(args, ["start", "nginx"]);
    let mut redis = systemd("redis-server");
    redis.units.insert("dnf".into(), "redis".into());
    let (_, args) = service_args(&redis, NodeAction::Restart, Some(PackageManager::Dnf)).unwrap();
    assert_eq!(args, ["restart", "redis"]);
    let (_, args) = service_args(&redis, NodeAction::Stop, Some(PackageManager::Apt)).unwrap();
    assert_eq!(args, ["stop", "redis-server"]);
    let (script, args) = service_args(
        &compose("sv-adminer", "/opt/senvakara/apps/adminer"),
        NodeAction::Stop,
        None,
    )
    .unwrap();
    assert_eq!(script, COMPOSE_ACTION);
    assert_eq!(args, ["stop", "/opt/senvakara/apps/adminer", "sv-adminer"]);
}

#[test]
fn hostile_names_are_refused_before_any_script_is_built() {
    for unit in [
        "nginx; reboot",
        "-nginx",
        "$(reboot)",
        "a b",
        "nginx\nreboot",
        "",
        "../x",
    ] {
        assert!(
            service_args(&systemd(unit), NodeAction::Start, None).is_err(),
            "{unit:?}"
        );
    }
    let mut renamed = systemd("nginx");
    renamed.units.insert("dnf".into(), "x`reboot`".into());
    assert!(service_args(&renamed, NodeAction::Start, Some(PackageManager::Dnf)).is_err());
    for (project, dir) in [
        ("sv-x; reboot", "/opt/senvakara/apps/x"),
        ("-p", "/opt/senvakara/apps/x"),
        ("sv-x", "/opt/senvakara/apps/../../etc"),
        ("sv-x", "/opt/senvakara/apps/"),
        ("sv-x", "/etc"),
        ("sv-x", "/opt/senvakara/apps/x y"),
    ] {
        assert!(
            service_args(&compose(project, dir), NodeAction::Stop, None).is_err(),
            "{project} {dir}"
        );
    }
    for action in [NodeAction::Test, NodeAction::Install] {
        assert!(service_args(&systemd("nginx"), action, None).is_err());
    }
}

#[test]
fn the_fixed_scripts_check_their_arguments_again_and_read_no_stdin() {
    for script in [SYSTEMD_ACTION, COMPOSE_ACTION] {
        assert!(script.starts_with("echo $$ > \"$1\" || exit 97\nexec </dev/null\n"));
        assert!(script.contains("case $verb in start | stop | restart) ;;"));
        // Values are only ever quoted expansions, never spliced into text.
        assert!(!script.contains("eval"));
        assert!(!script.contains("sh -c"));
    }
    assert!(SYSTEMD_ACTION.contains("*[!A-Za-z0-9:_.@-]*) echo \"bad unit name\""));
    assert!(SYSTEMD_ACTION.contains("systemctl \"$verb\" -- \"$unit\""));
    assert!(COMPOSE_ACTION.contains("case $dir in /opt/senvakara/apps/*) ;;"));
    assert!(COMPOSE_ACTION.contains("--project-name \"$project\""));
}

#[test]
fn every_bundled_service_gives_valid_arguments_for_every_action() {
    let catalog = catalog();
    for list in catalog.by_category().values() {
        for module in list {
            let Some(service) = &module.manifest.service else {
                continue;
            };
            for action in [NodeAction::Start, NodeAction::Stop, NodeAction::Restart] {
                for pkg in [None, Some(PackageManager::Apt), Some(PackageManager::Dnf)] {
                    assert!(
                        service_args(service, action, pkg).is_ok(),
                        "{} {action:?}",
                        module.manifest.id
                    );
                }
            }
        }
    }
}

#[test]
fn only_a_node_whose_module_has_what_the_action_needs_gets_a_plan() {
    let plan = |module: &str| Plan {
        steps: vec![crate::wfrun::tests::checked("n", module)],
        waits_for: vec![Vec::new()],
        incoming: vec![Vec::new()],
    };
    assert!(plan_for(plan("networking.nginx"), "n", NodeAction::Stop).is_ok());
    assert!(plan_for(plan("networking.nginx"), "n", NodeAction::Test).is_ok());
    let error = plan_for(plan("runtime.go"), "n", NodeAction::Start).unwrap_err();
    assert_eq!(error.message, "this node has no service to start or stop");
    let error = plan_for(plan("runtime.go"), "n", NodeAction::Test).unwrap_err();
    assert_eq!(error.message, "this node has no health check");
    assert!(plan_for(plan("networking.nginx"), "other", NodeAction::Start).is_err());
}
