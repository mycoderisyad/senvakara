//! Prepares a data folder for checking the Workflows UI by hand or through the
//! Slint MCP server (WF-IMPL-01): registers the WF-SPIKE-02 test host from
//! `tools/spikes/ssh-exec/creds.local` and saves four workflows on it, "UI run"
//! (an idempotent marker plus a root check) and "UI stop" (a long script to
//! stop), plus "UI services" (Docker Engine and Adminer, for health and
//! Remove) and "UI secret" (a Cloudflare Tunnel node that is never run, for
//! the secret field), and "UI upstream" (Docker, Adminer and two scripts
//! joined by "uses the service of", WF-IMPL-09), and "UI monitor" (one node of
//! each monitoring kind, a script using the HTTP one, WF-IMPL-10; the
//! container check reads `sv-probe-web` from `wf_monitor_probe`), and "UI watch"
//! (the test host registered three times, two logged monitors each, WF-IMPL-11), and "UI
//! layout" (three machines and scripts piled up in a corner, joined across machines), "UI 50
//! nodes" and "UI 100 nodes" (five machines, 45 or 95 scripts), for Auto layout (WF-IMPL-12)
//! and the Phase 4 budget check (WF-IMPL-13). The host's password goes to Credential Manager
//! like any host's; delete the host in the app afterwards to remove it.
//!
//! Run: cargo run -p senvakara-app --example wf_seed -- <data folder>
//! Clean up: the same with `--remove` after the folder name, before deleting
//! the folder (removes its SSH hosts and their stored passwords).

use anyhow::{Context, Result};
use senvakara_app::workflow::{Binding, Edge, EdgeKind, Node, Permissions, Workflow};
use senvakara_app::{App, AppPaths, HostUpsert, Protocol, SshAuth};
use serde_json::json;
use std::collections::BTreeMap;

fn creds() -> Result<(String, u16, String, String)> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tools/spikes/ssh-exec/creds.local"
    );
    let text =
        std::fs::read_to_string(path).context("read creds.local (run setup-wsl.sh first)")?;
    let get = |k: &str| -> Result<String> {
        text.lines()
            .find_map(|l| l.strip_prefix(&format!("{k}=")))
            .map(|v| v.trim().to_string())
            .with_context(|| format!("creds.local: missing {k}"))
    };
    Ok((
        get("host")?,
        get("port")?.parse()?,
        get("user")?,
        get("password")?,
    ))
}

fn node(id: &str, module: &str, x: f32, y: f32) -> Node {
    Node {
        id: id.into(),
        module: module.into(),
        title: String::new(),
        x,
        y,
        params: BTreeMap::new(),
        binding: None,
        scripts: BTreeMap::new(),
        ..Default::default()
    }
}

fn script(id: &str, title: &str, y: f32, check: Option<&str>, apply: &str, root: bool) -> Node {
    let mut n = node(id, "automation.custom_script", 320.0, y);
    n.title = title.into();
    n.scripts.insert("apply.sh".into(), apply.into());
    if let Some(c) = check {
        n.scripts.insert("check.sh".into(), c.into());
    }
    if root {
        n.params.insert("as_root".into(), serde_json::json!(true));
    }
    n
}

fn mon(id: &str, module: &str, y: f32, params: serde_json::Value) -> Node {
    let mut n = node(id, module, 320.0, y);
    n.params = serde_json::from_value(params).expect("settings");
    n
}

fn on_host(host_id: &str, actions: Vec<Node>, after: &[(&str, &str)]) -> Workflow {
    let mut host = node("host", "host.ssh", 0.0, 60.0);
    host.binding = Some(Binding::Host {
        host_id: host_id.into(),
    });
    let mut wf = Workflow {
        permissions: Permissions {
            root: true,
            shell: true,
            ..Permissions::default()
        },
        ..Workflow::default()
    };
    for a in &actions {
        wf.edges.push(Edge {
            from: a.id.clone(),
            to: "host".into(),
            kind: EdgeKind::Target,
            when: Default::default(),
        });
    }
    for (a, b) in after {
        wf.edges.push(Edge {
            from: (*a).into(),
            to: (*b).into(),
            kind: EdgeKind::After,
            when: Default::default(),
        });
    }
    wf.nodes.push(host);
    wf.nodes.extend(actions);
    wf
}

fn main() -> Result<()> {
    let dir = std::env::args()
        .nth(1)
        .context("usage: wf_seed <data folder> [--remove]")?;
    let paths = AppPaths::in_dir(&dir);
    let _instance = senvakara_app::single_instance(&paths)?;
    let backend = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let app = App::start(paths, backend.handle().clone())?;
    // Clean up: delete the folder's SSH hosts and their stored passwords. Do
    // this before deleting the folder, or the passwords stay behind.
    if std::env::args().nth(2).as_deref() == Some("--remove") {
        for host in app.hosts_list()?.into_iter().filter(|h| !h.is_local) {
            backend.block_on(app.host_delete(host.id.clone()))?;
            println!("removed host {}", host.id);
        }
        return Ok(());
    }
    let (address, port, user, password) = creds()?;
    let same = (address.clone(), user.clone(), password.clone());

    let host = app.host_create(HostUpsert {
        display_name: "WSL test host".into(),
        os_family: "linux".into(),
        protocol: Protocol::Ssh,
        address,
        port,
        username: user,
        auth: SshAuth::Password,
        group_name: None,
        tags: Vec::new(),
        startup_snippet: None,
    })?;
    let id = host.id.clone();
    // Everything on the backend runtime, as App's own methods do.
    backend.block_on(async {
        app.host_set_password(id.clone(), Some(password)).await?;
        let key = app.host_check_key(id.clone()).await?;
        // Loopback test host made by setup-wsl.sh.
        app.host_trust_key(id.clone(), key.presented).await?;
        let conn = app.state.connection(&id).await?;
        conn.exec(&["sh", "-c", "rm -f \"$HOME/.cache/sv-ui-marker\""])
            .await
            .map_err(|e| senvakara_app::CoreError::internal(e.to_string()))?;
        anyhow::Ok(())
    })?;

    let marker = "$HOME/.cache/sv-ui-marker";
    let run = on_host(
        &id,
        vec![
            script(
                "mark",
                "Make marker",
                0.0,
                Some(&format!("[ -f \"{marker}\" ] && exit 0 || exit 10\n")),
                &format!("touch \"{marker}\"\necho created as $(id -un)\n"),
                false,
            ),
            script(
                "root",
                "Root check",
                140.0,
                None,
                "test \"$(id -u)\" = 0\necho root ok\n",
                true,
            ),
        ],
        &[("mark", "root")],
    );
    let stop = on_host(
        &id,
        vec![script(
            "long",
            "Long script",
            60.0,
            None,
            "sleep 600 &\nfor i in $(seq 1 600); do echo tick $i; sleep 1; done\n",
            true,
        )],
        &[],
    );
    // Phase 3 (WF-IMPL-07/08): Docker and Adminer for health and Remove; a
    // Cloudflare Tunnel node, never run, for the secret field.
    let mut services = on_host(
        &id,
        vec![
            node("docker", "runtime.docker", 320.0, 0.0),
            node("adminer", "app.adminer", 320.0, 140.0),
        ],
        &[("docker", "adminer")],
    );
    services.permissions.install = true;
    let mut secret = on_host(
        &id,
        vec![node("tunnel", "networking.cloudflared", 320.0, 60.0)],
        &[],
    );
    secret.permissions.install = true;
    secret.permissions.network = true;
    // Phase 4 (WF-IMPL-09): Adminer uses Docker, Report uses Adminer and
    // Dashboard uses Report, so a stopped Adminer marks both scripts.
    let mut upstream = on_host(
        &id,
        vec![
            node("docker", "runtime.docker", 320.0, 0.0),
            node("adminer", "app.adminer", 320.0, 140.0),
            script("report", "Report", 280.0, None, "echo report\n", false),
            script("dash", "Dashboard", 420.0, None, "echo dashboard\n", false),
        ],
        &[],
    );
    for (from, to) in [
        ("docker", "adminer"),
        ("adminer", "report"),
        ("report", "dash"),
    ] {
        upstream.edges.push(Edge {
            from: from.into(),
            to: to.into(),
            kind: EdgeKind::DependsOn,
            when: Default::default(),
        });
    }
    upstream.permissions.install = true;
    // Phase 4 (WF-IMPL-10): one node of each monitoring kind; Report uses the HTTP check,
    // whose port nothing listens on, so it is marked.
    let mut monitor = on_host(
        &id,
        vec![
            mon(
                "unit",
                "monitoring.systemd_unit",
                0.0,
                json!({ "unit": "ssh.service" }),
            ),
            mon(
                "web",
                "monitoring.http",
                120.0,
                json!({ "url": "http://127.0.0.1:18081/" }),
            ),
            mon(
                "port",
                "monitoring.tcp_port",
                240.0,
                json!({ "port": 2222 }),
            ),
            mon("disk", "monitoring.disk", 360.0, json!({ "path": "/" })),
            mon(
                "ctr",
                "monitoring.container",
                480.0,
                json!({ "name": "sv-probe-web" }),
            ),
            script("report", "Report", 120.0, None, "echo report\n", false),
        ],
        &[],
    );
    monitor.nodes.last_mut().expect("report").x = 640.0;
    monitor.edges.push(Edge {
        from: "web".into(),
        to: "report".into(),
        kind: EdgeKind::DependsOn,
        when: Default::default(),
    });
    // Phase 4 (WF-IMPL-11): the same test host registered three times, so Watch has three
    // connections to check. Each probe first notes the time and the pid of its batch's
    // `bash -s` in /tmp/sv-watch.log: one pid per host and round means one exec.
    let mut hosts = vec![id.clone()];
    for n in 2..=3 {
        let extra = app.host_create(HostUpsert {
            display_name: format!("WSL test host {n}"),
            os_family: "linux".into(),
            protocol: Protocol::Ssh,
            address: same.0.clone(),
            port,
            username: same.1.clone(),
            auth: SshAuth::Password,
            group_name: None,
            tags: Vec::new(),
            startup_snippet: None,
        })?;
        let extra_id = extra.id.clone();
        backend.block_on(async {
            app.host_set_password(extra_id.clone(), Some(same.2.clone()))
                .await?;
            let key = app.host_check_key(extra_id.clone()).await?;
            app.host_trust_key(extra_id.clone(), key.presented).await?;
            anyhow::Ok(())
        })?;
        hosts.push(extra_id);
    }
    let catalog = senvakara_app::catalog();
    let mut watch = Workflow {
        permissions: Permissions {
            shell: true,
            ..Permissions::default()
        },
        ..Workflow::default()
    };
    for (i, host_id) in hosts.iter().enumerate() {
        let n = i + 1;
        let y = i as f32 * 300.0;
        let mut anchor = node(&format!("h{n}"), "host.ssh", 0.0, y + 60.0);
        anchor.binding = Some(Binding::Host {
            host_id: host_id.clone(),
        });
        watch.nodes.push(anchor);
        for (k, (module, params)) in [
            ("monitoring.tcp_port", json!({ "port": 2222 })),
            ("monitoring.disk", json!({ "path": "/" })),
        ]
        .into_iter()
        .enumerate()
        {
            let nid = format!("h{n}m{k}");
            let mut m = mon(&nid, module, y + k as f32 * 140.0, params);
            let body = &catalog.get(module).expect("bundled").files["health.sh"];
            m.scripts.insert(
                "health.sh".into(),
                format!(
                    "echo \"$(date +%s) h{n} {nid} $(ps -o ppid= -p $PPID | tr -d ' ')\" >> /tmp/sv-watch.log\n{body}"
                ),
            );
            watch.edges.push(Edge {
                from: nid.clone(),
                to: format!("h{n}"),
                kind: EdgeKind::Target,
                when: Default::default(),
            });
            watch.nodes.push(m);
        }
    }
    // Phase 4 (WF-IMPL-12): graphs to arrange. Cards start piled up near the corner, so Auto
    // layout has to spread them; connections cross machines.
    let scripts = |count: usize, machines: usize, seed: usize| {
        let mut wf = Workflow::default();
        for m in 0..machines {
            let mut anchor = node(
                &format!("m{m}"),
                "host.ssh",
                (m * 37 % 90) as f32,
                (m * 53 % 70) as f32,
            );
            anchor.binding = Some(Binding::Host {
                host_id: hosts[m % hosts.len()].clone(),
            });
            wf.nodes.push(anchor);
        }
        for i in 0..count {
            let sid = format!("s{i}");
            let mut s = node(
                &sid,
                "automation.custom_script",
                ((i * seed) % 160) as f32,
                ((i * 29) % 120) as f32,
            );
            s.title = format!("Step {}", i + 1);
            s.scripts.insert("apply.sh".into(), "true\n".into());
            wf.nodes.push(s);
            // Every seventh script has no machine yet.
            if i % 7 != 6 {
                wf.edges.push(Edge {
                    from: sid.clone(),
                    to: format!("m{}", i % machines),
                    kind: EdgeKind::Target,
                    when: Default::default(),
                });
            }
            for k in 1..=2 {
                if i >= k * 2 {
                    wf.edges.push(Edge {
                        from: format!("s{}", (i * 7 + k) % (i - k)),
                        to: sid.clone(),
                        kind: if k == 2 {
                            EdgeKind::DependsOn
                        } else {
                            EdgeKind::After
                        },
                        when: Default::default(),
                    });
                }
            }
        }
        wf
    };
    let layout = scripts(11, 3, 53);
    let fifty = scripts(45, 5, 47);
    let hundred = scripts(95, 5, 41);
    let a = app.workflow_save(None, "UI run".into(), &run)?;
    let b = app.workflow_save(None, "UI stop".into(), &stop)?;
    let c = app.workflow_save(None, "UI services".into(), &services)?;
    let d = app.workflow_save(None, "UI secret".into(), &secret)?;
    let e = app.workflow_save(None, "UI upstream".into(), &upstream)?;
    let f = app.workflow_save(None, "UI monitor".into(), &monitor)?;
    let g = app.workflow_save(None, "UI watch".into(), &watch)?;
    let h = app.workflow_save(None, "UI layout".into(), &layout)?;
    let f50 = app.workflow_save(None, "UI 50 nodes".into(), &fifty)?;
    let k = app.workflow_save(None, "UI 100 nodes".into(), &hundred)?;
    println!(
        "host {id}\nworkflow UI run {}\nworkflow UI stop {}\nworkflow UI services {}\nworkflow UI secret {}\nworkflow UI upstream {}\nworkflow UI monitor {}\nworkflow UI watch {}\nworkflow UI layout {}\nworkflow UI 50 nodes {}\nworkflow UI 100 nodes {}",
        a.id, b.id, c.id, d.id, e.id, f.id, g.id, h.id, f50.id, k.id
    );
    Ok(())
}
