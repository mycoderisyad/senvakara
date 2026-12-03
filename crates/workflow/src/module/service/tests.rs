use super::*;
use crate::module::Module;
use crate::Catalog;

fn manifest(service: &str) -> Result<Manifest, String> {
    let text = format!(
        r#"
id = "networking.example"
name = "Example"
category = "networking"
summary = "Example"
version = 1
executor = "ssh_script"
needs = ["root"]

[service]
{service}
"#
    );
    let m: Manifest = toml::from_str(&text).map_err(|e| e.to_string())?;
    check(&m)?;
    Ok(m)
}

#[test]
fn a_systemd_service_names_a_unit_and_may_rename_it_per_package_manager() {
    let m = manifest(
        "kind = \"systemd\"\nunit = \"redis-server\"\nunits = { dnf = \"redis\" }\ndetails = [\"service\", \"ports\"]",
    )
    .unwrap();
    let s = m.service.unwrap();
    assert_eq!(s.kind, ServiceKind::Systemd);
    assert_eq!(s.unit_for(None), Some("redis-server"));
    assert_eq!(s.unit_for(Some(PackageManager::Apt)), Some("redis-server"));
    assert_eq!(s.unit_for(Some(PackageManager::Dnf)), Some("redis"));
    assert!(manifest("kind = \"systemd\"\nunit = \"wg-quick@wg0\"").is_ok());
}

#[test]
fn a_compose_service_names_its_project_and_app_folder() {
    let m = manifest(
        "kind = \"compose\"\nproject = \"sv-adminer\"\ndir = \"/opt/senvakara/apps/adminer\"",
    )
    .unwrap();
    let s = m.service.unwrap();
    assert_eq!(s.project.as_deref(), Some("sv-adminer"));
    assert_eq!(s.unit_for(None), None);
}

#[test]
fn hostile_or_incomplete_service_tables_are_refused() {
    for bad in [
        "kind = \"systemd\"",
        "kind = \"systemd\"\nunit = \"-nginx\"",
        "kind = \"systemd\"\nunit = \"nginx; reboot\"",
        "kind = \"systemd\"\nunit = \"nginx\\nreboot\"",
        "kind = \"systemd\"\nunit = \"$(reboot)\"",
        "kind = \"systemd\"\nunit = \"../../etc/passwd\"",
        "kind = \"systemd\"\nunit = \"nginx\"\nunits = { apk = \"nginx\" }",
        "kind = \"systemd\"\nunit = \"nginx\"\nunits = { dnf = \"ngi nx\" }",
        "kind = \"systemd\"\nunit = \"nginx\"\nproject = \"sv-x\"",
        "kind = \"compose\"\nproject = \"sv-x\"",
        "kind = \"compose\"\nproject = \"Sv X\"\ndir = \"/opt/senvakara/apps/x\"",
        "kind = \"compose\"\nproject = \"-p\"\ndir = \"/opt/senvakara/apps/x\"",
        "kind = \"compose\"\nproject = \"sv-x\"\ndir = \"/opt/senvakara/apps/../../etc\"",
        "kind = \"compose\"\nproject = \"sv-x\"\ndir = \"/opt/senvakara/apps/x/\"",
        "kind = \"compose\"\nproject = \"sv-x\"\ndir = \"/srv/x\"",
        "kind = \"compose\"\nproject = \"sv-x\"\ndir = \"/opt/senvakara/apps/x\"\nunit = \"docker\"",
        "kind = \"systemd\"\nunit = \"nginx\"\ndetails = [\"service\", \"service\"]",
        "kind = \"systemd\"\nunit = \"nginx\"\ndetails = [\"shell\"]",
        "kind = \"systemd\"\nunit = \"nginx\"\ncommand = \"reboot\"",
        "kind = \"launchd\"\nunit = \"nginx\"",
    ] {
        assert!(manifest(bad).is_err(), "{bad}");
    }
}

#[test]
fn only_bundled_installing_modules_carry_a_service() {
    let mut m = manifest("kind = \"systemd\"\nunit = \"nginx\"").unwrap();
    m.user_scripts = true;
    assert!(check(&m).is_err());
    m.user_scripts = false;
    m.category = crate::module::Category::Monitoring;
    assert!(check(&m).is_err());
    m.category = crate::module::Category::Networking;
    m.executor = Executor::Adb;
    assert!(check(&m).is_err());
}

#[test]
fn unit_names_reject_anything_a_shell_or_systemctl_could_misread() {
    for good in [
        "nginx",
        "nginx.service",
        "wg-quick@wg0",
        "postgresql@16-main",
        "a:b_c",
    ] {
        assert!(valid_unit(good), "{good}");
    }
    let long = "a".repeat(257);
    for bad in ["", "-x", ".x", "a b", "a/b", "a\\x2d", "a\nb", "a;b", &long] {
        assert!(!valid_unit(bad), "{bad:?}");
    }
}

#[test]
fn every_bundled_service_table_is_valid_and_matches_its_scripts() {
    let catalog = Catalog::bundled().unwrap();
    let mut count = 0;
    for list in catalog.by_category().values() {
        for module in list {
            let Some(service) = &module.manifest.service else {
                continue;
            };
            count += 1;
            check(&module.manifest).unwrap();
            // fail2ban ships no health.sh; every other service reports it.
            if module.manifest.id == "security.fail2ban" {
                assert_eq!(service.unit.as_deref(), Some("fail2ban"));
                assert!(module.files["apply.sh"].contains("systemctl restart fail2ban"));
                continue;
            }
            assert!(
                module.has_health(),
                "{} reports its health",
                module.manifest.id
            );
            let health = &module.files["health.sh"];
            assert!(
                health.contains("SV_HEALTH absent"),
                "{}",
                module.manifest.id
            );
            match service.kind {
                ServiceKind::Systemd => systemd_matches(module, service),
                ServiceKind::Compose => compose_matches(module, service),
            }
        }
    }
    assert!(count >= 20, "only {count} modules have a [service]");
}

/// The unit is the one its health check asks systemd about.
fn systemd_matches(module: &Module, service: &Service) {
    let unit = service.unit.as_deref().unwrap();
    let health = &module.files["health.sh"];
    let named = health.contains(&format!("is-active {unit}"))
        || health.contains(&format!("is-active --quiet {unit}"))
        || health.contains(&format!("cat {unit}"));
    assert!(
        named,
        "{}: health.sh never asks about {unit}",
        module.manifest.id
    );
}

/// The project is the compose file's `name:` and the folder the one
/// `apply.sh` writes it to.
fn compose_matches(module: &Module, service: &Service) {
    let id = &module.manifest.id;
    let project = service.project.as_deref().unwrap();
    let dir = service.dir.as_deref().unwrap();
    let compose = &module.files["compose.yml"];
    assert!(
        compose
            .lines()
            .any(|l| l.trim() == format!("name: {project}")),
        "{id}: compose.yml is not named {project}"
    );
    assert!(
        module.files["apply.sh"].contains(&format!("dir={dir}\n")),
        "{id}: apply.sh does not use {dir}"
    );
    let (_, name) = id.split_once('.').unwrap();
    assert_eq!(project, format!("sv-{name}"), "{id}");
    assert_eq!(dir, format!("{APPS_DIR}{name}"), "{id}");
}
