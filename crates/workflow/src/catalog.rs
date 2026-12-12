//! The bundled module catalog, embedded at build time from `modules/`
//! (see `build.rs`). Written in-house; nothing is fetched at run time.

use crate::module::{check_manifest, Category, Manifest, Module};
use std::collections::BTreeMap;

pub(crate) struct BundledModule {
    path: &'static str,
    manifest: &'static str,
    files: &'static [(&'static str, &'static str)],
}

include!(concat!(env!("OUT_DIR"), "/bundled.rs"));

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    modules: BTreeMap<String, Module>,
}

impl Catalog {
    /// Parses the bundled catalog.
    ///
    /// Fails with the module path and reason when a manifest is broken; the
    /// catalog test keeps that from ever shipping.
    pub fn bundled() -> Result<Self, String> {
        let mut catalog = Self::default();
        for b in BUNDLED {
            let manifest: Manifest =
                toml::from_str(b.manifest).map_err(|e| format!("{}: {e}", b.path))?;
            let files = b
                .files
                .iter()
                .map(|(name, text)| (name.to_string(), text.replace("\r\n", "\n")))
                .collect();
            catalog.insert(Module {
                manifest,
                path: b.path.to_string(),
                files,
            })?;
        }
        crate::source::check_catalog(&catalog)?;
        Ok(catalog)
    }

    /// Adds one module after checking its manifest. Ids must be unique.
    pub fn insert(&mut self, module: Module) -> Result<(), String> {
        check_manifest(&module.manifest, &module.files)?;
        let id = module.manifest.id.clone();
        if self.modules.contains_key(&id) {
            return Err(format!("module {id} is defined twice"));
        }
        self.modules.insert(id, module);
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&Module> {
        self.modules.get(id)
    }

    pub fn len(&self) -> usize {
        self.modules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.modules.is_empty()
    }

    /// Modules grouped for the palette: by category, then by name.
    pub fn by_category(&self) -> BTreeMap<Category, Vec<&Module>> {
        let mut out: BTreeMap<Category, Vec<&Module>> = BTreeMap::new();
        for m in self.modules.values() {
            out.entry(m.manifest.category).or_default().push(m);
        }
        for list in out.values_mut() {
            list.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::Executor;

    #[test]
    fn the_bundled_catalog_loads() {
        let catalog = Catalog::bundled().expect("bundled catalog");
        assert!(catalog.len() >= 10, "only {} modules", catalog.len());
        for id in [
            "host.ssh",
            "host.this_pc",
            "android.device",
            "automation.custom_script",
        ] {
            assert!(catalog.get(id).is_some(), "{id} missing");
        }
        // Every module sits in the folder its id names.
        for m in catalog.modules.values() {
            let (category, name) = m.manifest.id.split_once('.').unwrap();
            assert_eq!(m.path, format!("{category}/{name}"), "{}", m.manifest.id);
        }
    }

    #[test]
    fn script_files_are_checked() {
        let manifest = |executor| Manifest {
            id: "automation.example".into(),
            name: "Example".into(),
            category: Category::Automation,
            summary: "Example".into(),
            version: 1,
            executor,
            binds: None,
            os: Vec::new(),
            needs: Vec::new(),
            root_switch: None,
            user_scripts: false,
            timeout_secs: 60,
            params: Vec::new(),
            docs_url: None,
            guard: None,
            source: None,
            min_memory_mb: None,
            listens: Vec::new(),
            risk: None,
            service: None,
            icon: None,
            outputs: Vec::new(),
        };
        let module = |executor, files: &[(&str, &str)]| Module {
            manifest: manifest(executor),
            path: "automation/example".into(),
            files: files
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        };
        let mut c = Catalog::default();
        assert!(c.insert(module(Executor::SshScript, &[])).is_err());
        assert!(c
            .insert(module(
                Executor::SshScript,
                &[("apply.sh", ""), ("run.sh", "")]
            ))
            .is_err());
        assert!(c
            .insert(module(Executor::Adb, &[("apply.sh", "")]))
            .is_err());
        c.insert(module(
            Executor::SshScript,
            &[("apply.sh", ""), ("check.sh", "")],
        ))
        .unwrap();
        assert!(c
            .insert(module(Executor::SshScript, &[("apply.sh", "")]))
            .is_err());
    }

    #[test]
    fn server_modules_name_their_systems_and_risky_ones_are_guarded() {
        let catalog = Catalog::bundled().unwrap();
        for m in catalog.modules.values() {
            let category = m.manifest.category;
            if !matches!(category, Category::Security | Category::Networking) {
                continue;
            }
            let id = &m.manifest.id;
            // Debian and Ubuntu first; a module ported to the RHEL family (ADR-035)
            // adds only dnf-family systems after them.
            assert_eq!(m.manifest.os[..2], ["debian>=12", "ubuntu>=22.04"], "{id}");
            for extra in &m.manifest.os[2..] {
                let (os_id, _) = extra.split_once(">=").unwrap_or((extra.as_str(), ""));
                assert!(
                    crate::DNF_FAMILY.contains(&os_id),
                    "{id} lists {extra}, which is not a dnf-family system"
                );
            }
            assert!(m.files.contains_key("check.sh"), "{id} has no check");
            assert!(
                m.manifest.needs.contains(&crate::Permission::Root),
                "{id} runs as root"
            );
            assert!(m.manifest.docs_url.is_some(), "{id} names its docs");
        }
        for id in ["security.ssh_hardening", "networking.firewall"] {
            let m = catalog.get(id).unwrap();
            assert!(m.manifest.guard.is_some(), "{id} is guarded");
            assert!(m.files.contains_key("rollback.sh"), "{id} rolls back");
        }
        let ssh = catalog.get("security.ssh_hardening").unwrap();
        // Ported to the RHEL family (ADR-035): the Debian pair still comes first.
        let systems = ssh.manifest.os_text();
        assert!(
            systems.starts_with("Debian 12+, Ubuntu 22.04+"),
            "{systems}"
        );
        assert!(systems.contains("Fedora"), "{systems}");
        assert_eq!(
            ssh.manifest.guard.as_ref().unwrap().port_param.as_deref(),
            Some("port")
        );
    }

    #[test]
    fn guards_need_their_rollback_and_permissions() {
        let base = || {
            let mut m = catalog_module("networking.example");
            m.manifest.guard = Some(crate::Guard {
                rollback_secs: 180,
                apply_secs: 120,
                port_param: None,
            });
            m
        };
        let mut c = Catalog::default();
        let mut no_rollback = base();
        no_rollback.files.remove("rollback.sh");
        assert!(c.insert(no_rollback).is_err());
        let mut no_network = base();
        no_network.manifest.needs = vec![crate::Permission::Root];
        assert!(c.insert(no_network).is_err());
        let mut too_long = base();
        too_long.manifest.guard.as_mut().unwrap().rollback_secs = 3600;
        assert!(c.insert(too_long).is_err());
        let mut bad_port = base();
        bad_port.manifest.guard.as_mut().unwrap().port_param = Some("missing".into());
        assert!(c.insert(bad_port).is_err());
        let mut stray = catalog_module("networking.stray");
        stray.manifest.guard = None;
        assert!(c.insert(stray).is_err(), "rollback.sh without a guard");
        c.insert(base()).unwrap();
    }

    #[test]
    fn a_guarded_apply_must_end_well_inside_the_rollback_window() {
        let guarded = |apply_secs: u32| {
            let mut m = catalog_module("networking.window");
            m.manifest.guard = Some(crate::Guard {
                rollback_secs: 180,
                apply_secs,
                port_param: None,
            });
            Catalog::default().insert(m)
        };
        // The window keeps GUARD_CONFIRM_SECS for the check and the sign-in.
        guarded(180 - crate::GUARD_CONFIRM_SECS).unwrap();
        for bad in [0, 180 - crate::GUARD_CONFIRM_SECS + 1, 180, 600] {
            let error = guarded(bad).unwrap_err();
            assert!(error.contains("apply_secs must be 1 to 120"), "{error}");
        }
        // Every bundled guarded module meets the rule, with room to spare.
        let catalog = Catalog::bundled().unwrap();
        for id in [
            "networking.firewall",
            "networking.tailscale",
            "security.ssh_hardening",
        ] {
            let guard = catalog.get(id).unwrap().manifest.guard.clone().unwrap();
            assert!(guard.apply_secs <= guard.max_apply_secs(), "{id}");
        }
    }

    #[test]
    fn prepare_scripts_belong_to_guarded_modules_and_install_what_apply_needs() {
        let mut plain = catalog_module("networking.plain");
        plain.files.remove("rollback.sh");
        plain.files.insert("prepare.sh".into(), String::new());
        let error = Catalog::default().insert(plain).unwrap_err();
        assert!(
            error.contains("prepare.sh belongs to a guarded module"),
            "{error}"
        );
        let catalog = Catalog::bundled().unwrap();
        // The package installs moved out of the guarded applies (ADR-031).
        for (id, files) in [
            ("networking.firewall", &["prepare.sh", "prepare.dnf.sh"][..]),
            ("networking.tailscale", &["prepare.sh"][..]),
        ] {
            let m = catalog.get(id).unwrap();
            for file in files {
                assert!(m.files.contains_key(*file), "{id} {file}");
            }
            for (file, text) in m.files.iter().filter(|(f, _)| f.starts_with("apply")) {
                for install in ["apt-get", "dnf -y", "curl "] {
                    let code = text.lines().filter(|l| !l.trim_start().starts_with('#'));
                    let found = code.filter(|l| !l.trim_start().starts_with("echo"));
                    assert!(
                        !found.into_iter().any(|l| l.contains(install)),
                        "{id} {file} still runs {install} under the guard"
                    );
                }
            }
        }
    }

    #[test]
    fn a_script_that_runs_a_setting_as_code_needs_the_setting_flagged() {
        let mut m = catalog_module("networking.hook");
        m.files.remove("rollback.sh");
        m.files
            .insert("apply.sh".into(), "bash -c \"$SV_HOOK\"\n".into());
        m.manifest.params = vec![crate::ParamSpec {
            name: "hook".into(),
            label: "Hook".into(),
            kind: crate::ParamKind::Text,
            required: false,
            default: None,
            min: None,
            max: None,
            options: Vec::new(),
            max_len: None,
            suffix: None,
            help: None,
            executes: false,
        }];
        let error = Catalog::default().insert(m.clone()).unwrap_err();
        assert!(error.contains("needs executes = true"), "{error}");
        m.manifest.params[0].executes = true;
        Catalog::default().insert(m.clone()).unwrap();
        m.manifest.params[0].kind = crate::ParamKind::Bool;
        assert!(Catalog::default().insert(m).is_err());
        // The bundled settings that run as commands, and only those.
        let catalog = Catalog::bundled().unwrap();
        let mut flagged: Vec<String> = Vec::new();
        for list in catalog.by_category().values() {
            for module in list {
                for p in module.manifest.params.iter().filter(|p| p.executes) {
                    flagged.push(format!("{}.{}", module.manifest.id, p.name));
                }
            }
        }
        flagged.sort();
        assert_eq!(
            flagged,
            [
                "android.device_shell.command",
                "deployment.github_deploy.command"
            ]
        );
    }

    #[test]
    fn engine_names_cannot_be_parameters() {
        let mut m = catalog_module("networking.example");
        m.files.remove("rollback.sh");
        m.manifest.params = vec![crate::ParamSpec {
            name: "session_user".into(),
            label: "User".into(),
            kind: crate::ParamKind::Text,
            required: false,
            default: None,
            min: None,
            max: None,
            options: Vec::new(),
            max_len: None,
            suffix: None,
            help: None,
            executes: false,
        }];
        assert!(Catalog::default().insert(m).is_err());
    }

    #[test]
    fn monitoring_modules_only_report() {
        let catalog = Catalog::bundled().unwrap();
        let monitors: Vec<&str> = catalog.by_category()[&Category::Monitoring]
            .iter()
            .map(|m| m.manifest.id.as_str())
            .collect();
        for id in [
            "monitoring.systemd_unit",
            "monitoring.http",
            "monitoring.tcp_port",
            "monitoring.disk",
            "monitoring.container",
        ] {
            assert!(monitors.contains(&id), "{id} missing");
            let m = catalog.get(id).unwrap();
            assert!(m.is_monitor() && m.has_health(), "{id}");
            assert!(m.manifest.needs.is_empty(), "{id} asks for nothing");
            assert_eq!(m.manifest.os, ["debian>=12", "ubuntu>=22.04"], "{id}");
        }

        let monitor = |files: &[&str]| {
            let mut m = catalog_module("monitoring.example");
            m.manifest.category = Category::Monitoring;
            m.manifest.needs.clear();
            m.files = files
                .iter()
                .map(|f| (f.to_string(), String::new()))
                .collect();
            m
        };
        let mut c = Catalog::default();
        assert!(c.insert(monitor(&["health.sh", "apply.sh"])).is_err());
        assert!(c.insert(monitor(&[])).is_err(), "health.sh is required");
        let mut root = monitor(&["health.sh"]);
        root.manifest.needs = vec![crate::Permission::Root];
        assert!(c.insert(root).is_err(), "no sudo");
        let mut secret = monitor(&["health.sh"]);
        secret.manifest.params = vec![crate::ParamSpec {
            name: "token".into(),
            label: "Token".into(),
            kind: crate::ParamKind::Secret,
            required: false,
            default: None,
            min: None,
            max: None,
            options: Vec::new(),
            max_len: None,
            suffix: None,
            help: None,
            executes: false,
        }];
        assert!(c.insert(secret).is_err(), "no secrets");
        c.insert(monitor(&["health.sh", "notes.txt"])).unwrap();
    }

    #[test]
    fn the_agent_is_the_monitoring_module_that_installs() {
        let catalog = Catalog::bundled().unwrap();
        let agent = catalog.get("monitoring.agent").unwrap();
        assert!(!agent.is_monitor(), "it runs like an installing module");
        assert!(agent.manifest.needs.contains(&crate::Permission::Root));
        let unit = agent
            .manifest
            .service
            .as_ref()
            .and_then(|s| s.unit.as_deref());
        assert_eq!(unit, Some("senvakara-agent"));

        let all = ["check.sh", "apply.sh", "health.sh", "remove.sh"];
        let root = vec![crate::Permission::Root];
        let like_agent = |id: &str, files: &[&str], needs: &[crate::Permission]| {
            let mut m = agent.clone();
            m.manifest.id = id.into();
            m.manifest.needs = needs.to_vec();
            m.files = files
                .iter()
                .map(|f| (f.to_string(), String::new()))
                .collect();
            m
        };
        let mut c = Catalog::default();
        let no_remove = like_agent("monitoring.a", &all[..3], &root);
        assert!(c.insert(no_remove).is_err(), "remove.sh is required");
        let no_root = like_agent("monitoring.b", &all, &[]);
        assert!(c.insert(no_root).is_err(), "it runs as root");
        let mut no_service = like_agent("monitoring.c", &all, &root);
        no_service.manifest.service = None;
        assert!(c.insert(no_service).is_err(), "it names its service");
        let mut probe = like_agent("monitoring.d", &["health.sh"], &[]);
        assert!(c.insert(probe.clone()).is_err(), "a probe has no [service]");
        probe.manifest.service = None;
        c.insert(probe).unwrap();
        c.insert(like_agent("monitoring.e", &all, &root)).unwrap();
    }

    #[test]
    fn the_hub_installs_on_the_agents_service_with_its_settings_file() {
        let catalog = Catalog::bundled().unwrap();
        let hub = catalog.get("monitoring.hub").unwrap();
        assert!(!hub.is_monitor(), "it runs like an installing module");
        assert_eq!(hub.manifest.needs, vec![crate::Permission::Root]);
        let unit = hub
            .manifest
            .service
            .as_ref()
            .and_then(|s| s.unit.as_deref());
        assert_eq!(unit, Some("senvakara-agent"));
        for file in [
            "check.sh",
            "apply.sh",
            "health.sh",
            "remove.sh",
            "settings.bash",
        ] {
            assert!(hub.files.contains_key(file), "{file}");
        }
        let agent = catalog.get("monitoring.agent").unwrap();
        assert_eq!(hub.manifest.os, agent.manifest.os, "the agent's systems");
    }

    #[test]
    fn removing_the_agent_or_the_hub_takes_the_proxy_sites_down_before_the_port_is_free() {
        // MON-IMPL-51: a hub site left behind forwards public intake (keys
        // and tokens) to whoever binds the freed loopback port next.
        let catalog = Catalog::bundled().unwrap();
        for (module, frees_port) in [
            (
                "monitoring.agent",
                "systemctl disable --now senvakara-agent",
            ),
            ("monitoring.hub", "systemctl restart senvakara-agent"),
        ] {
            let remove = &catalog.get(module).unwrap().files["remove.sh"];
            let port = remove.find(frees_port).expect(frees_port);
            for site in [
                "/etc/caddy/conf.d/senvakara-hub.caddy",
                "/etc/nginx/conf.d/senvakara-hub.conf",
            ] {
                let gone = remove.find(site).unwrap_or(usize::MAX);
                assert!(gone < port, "{module} removes {site} first");
            }
        }
    }

    #[test]
    fn os_release_gives_id_and_version() {
        let text = "PRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nNAME=\"Ubuntu\"\n\
                    VERSION_ID=\"24.04\"\nID=ubuntu\nID_LIKE=debian\n";
        assert_eq!(
            crate::parse_os_release(text),
            Some(("ubuntu".into(), "24.04".into()))
        );
        assert_eq!(crate::parse_os_release("ID=debian\n"), None);
    }

    #[test]
    fn dnf_family_systems_parse_with_a_minimum_version() {
        let mut m = catalog_module("networking.example").manifest;
        m.os = [
            "fedora>=40",
            "rocky>=9",
            "almalinux>=9",
            "rhel>=9",
            "centos>=9",
        ]
        .map(String::from)
        .to_vec();
        for entry in &m.os {
            assert!(crate::module::parse_os(entry).is_some(), "{entry}");
        }
        assert!(m.supports_os("fedora", "41"));
        assert!(!m.supports_os("fedora", "39"));
        assert!(m.supports_os("rocky", "9.4"));
        assert!(m.supports_os("almalinux", "9.5"));
        assert!(m.supports_os("rhel", "10.0"));
        assert!(!m.supports_os("rocky", "8.10"));
        assert!(!m.supports_os("debian", "12"));
        assert_eq!(
            m.os_text(),
            "Fedora 40+, Rocky 9+, Almalinux 9+, Rhel 9+, Centos 9+"
        );
    }

    #[test]
    fn a_module_naming_a_dnf_system_needs_dnf_variants_of_its_debian_scripts() {
        let catalog = Catalog::bundled().unwrap();
        for list in catalog.by_category().values() {
            for m in list {
                let missing = crate::missing_dnf_variants(&m.manifest.os, &m.files);
                assert!(missing.is_empty(), "{}: {missing:?}", m.manifest.id);
            }
        }
        let mut m = catalog_module("networking.example");
        m.files.remove("rollback.sh");
        m.files
            .insert("apply.sh".into(), "apt-get -y install nginx\n".into());
        m.manifest.os = vec!["debian>=12".into(), "rocky>=9".into()];
        let mut c = Catalog::default();
        let error = c.insert(m.clone()).unwrap_err();
        assert!(error.contains("there is no apply.dnf.sh"), "{error}");
        m.files
            .insert("apply.dnf.sh".into(), "dnf -y install nginx\n".into());
        c.insert(m).unwrap();
    }

    /// A guarded ssh_script module with every file it needs.
    fn catalog_module(id: &str) -> Module {
        let manifest = Manifest {
            id: id.into(),
            name: "Example".into(),
            category: Category::Networking,
            summary: "Example".into(),
            version: 1,
            executor: Executor::SshScript,
            binds: None,
            os: Vec::new(),
            needs: vec![crate::Permission::Root, crate::Permission::Network],
            root_switch: None,
            user_scripts: false,
            timeout_secs: 60,
            params: Vec::new(),
            docs_url: None,
            guard: None,
            source: None,
            min_memory_mb: None,
            listens: Vec::new(),
            risk: None,
            service: None,
            icon: None,
            outputs: Vec::new(),
        };
        Module {
            manifest,
            path: id.replace('.', "/"),
            files: ["check.sh", "apply.sh", "rollback.sh"]
                .iter()
                .map(|f| (f.to_string(), String::new()))
                .collect(),
        }
    }
}
