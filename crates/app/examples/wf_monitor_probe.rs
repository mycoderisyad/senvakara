//! End-to-end check of the monitoring nodes (WF-IMPL-10) against the throw-away test host of
//! WF-SPIKE-02 (`svtest` on 127.0.0.1:2222): every probe once healthy and once failing,
//! through the same per-host batch the app uses, then a run in which a stopped monitor fails
//! its step and skips the step that uses it.
//!
//! The example starts a small web server on 127.0.0.1:18080 as `svtest` and stops it again.
//! The container checks need three containers made beforehand (no image is pulled; adminer
//! is already on the test host from WF-IMPL-08):
//!   wsl -d Ubuntu-24.04 -u root -- sh -c 'docker run -d --name sv-probe-web adminer:6.3.1 &&
//!     docker create --name sv-probe-created adminer:6.3.1 &&
//!     docker run --name sv-probe-exited --entrypoint sh adminer:6.3.1 -c "exit 3"'
//! Without the docker group every container check reads Unknown; with
//! `SV_MONITOR_DOCKER_GROUP=1` (after `usermod -aG docker svtest`) they read their states.
//! Clean up: `docker rm -f sv-probe-web sv-probe-created sv-probe-exited;
//! gpasswd -d svtest docker`.
//! Last, a host never connected checks that the live check Watch uses (ADR-034) fails with
//! `HostOffline` and opens no connection.
//!   cargo run -p senvakara-app --example wf_monitor_probe

use anyhow::{bail, ensure, Context, Result};
use senvakara_app::workflow::{Binding, Edge, EdgeKind, HealthState, Node, Permissions, Workflow};
use senvakara_app::{
    App, AppPaths, FlowEvent, HostUpsert, Protocol, Sink, SshAuth, WorkflowRunRequest,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

const WWW: &str = "/tmp/sv-monitor-www";
const NO_CURL: &str = "/tmp/sv-monitor-nocurl";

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

fn node(id: &str, module: &str, params: Value) -> Node {
    Node {
        id: id.into(),
        module: module.into(),
        title: id.into(),
        x: 0.0,
        y: 0.0,
        params: serde_json::from_value(params).unwrap_or_default(),
        binding: None,
        scripts: Default::default(),
        ..Default::default()
    }
}

/// The bundled HTTP probe with curl out of reach, so it takes the wget path.
fn without_curl(mut n: Node) -> Node {
    let body = senvakara_app::catalog()
        .get("monitoring.http")
        .and_then(|m| m.files.get("health.sh"))
        .cloned()
        .unwrap_or_default();
    n.scripts
        .insert("health.sh".into(), format!("export PATH={NO_CURL}\n{body}"));
    n
}

fn on_host(host_id: &str, nodes: Vec<Node>, uses: &[(&str, &str)]) -> Workflow {
    let mut host = node("host", "host.ssh", json!({}));
    host.binding = Some(Binding::Host {
        host_id: host_id.into(),
    });
    let mut wf = Workflow {
        permissions: Permissions {
            shell: true,
            ..Permissions::default()
        },
        ..Workflow::default()
    };
    for n in &nodes {
        wf.edges.push(Edge {
            from: n.id.clone(),
            to: "host".into(),
            kind: EdgeKind::Target,
            when: Default::default(),
        });
    }
    for (from, to) in uses {
        wf.edges.push(Edge {
            from: (*from).into(),
            to: (*to).into(),
            kind: EdgeKind::DependsOn,
            when: Default::default(),
        });
    }
    wf.nodes.push(host);
    wf.nodes.extend(nodes);
    wf
}

fn script(id: &str) -> Node {
    let mut n = node(id, "automation.custom_script", json!({}));
    n.scripts
        .insert("apply.sh".into(), format!("echo {id} ran\n"));
    n
}

fn main() -> Result<()> {
    let (address, port, user, password) = creds()?;
    let docker_group = std::env::var("SV_MONITOR_DOCKER_GROUP").as_deref() == Ok("1");
    let dir = std::env::temp_dir().join(format!("senvakara-monprobe-{}", std::process::id()));
    let backend = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let app = App::start(AppPaths::in_dir(&dir), backend.handle().clone())?;
    let host = app.host_create(HostUpsert {
        display_name: "Monitor probe".into(),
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
    let result = backend.block_on(checks(&app, &id, password, docker_group));
    // Stop the web server and remove the test host and its stored password either way.
    backend.block_on(async {
        if let Ok(conn) = app.state.connection(&id).await {
            let stop = format!("pkill -f '[h]ttp.server 18080' ; rm -rf {WWW} {NO_CURL}");
            let _ = conn.exec(&["sh", "-c", &stop]).await;
        }
        let _ = app.host_delete(id.clone()).await;
    });
    let _ = std::fs::remove_dir_all(&dir);
    match &result {
        Ok(()) => println!("ALL CHECKS PASSED"),
        Err(e) => println!("FAILED: {e:#}"),
    }
    result
}

async fn checks(app: &Arc<App>, id: &str, password: String, docker_group: bool) -> Result<()> {
    app.host_set_password(id.into(), Some(password)).await?;
    let key = app.host_check_key(id.into()).await?;
    app.host_trust_key(id.into(), key.presented).await?;
    let conn = app.state.connection(id).await?;
    let setup = format!(
        "mkdir -p {WWW} {NO_CURL} && echo '<p>sv-monitor-ok</p>' > {WWW}/index.html && \
         for f in /usr/bin/*; do [ \"${{f##*/}}\" = curl ] || ln -sf \"$f\" {NO_CURL}/; done && \
         (setsid nohup python3 -m http.server 18080 --bind 127.0.0.1 --directory {WWW} \
           >/dev/null 2>&1 </dev/null &) && sleep 1 && echo ready"
    );
    let out = conn.exec(&["sh", "-c", &setup]).await?;
    ensure!(
        out.stdout_str().contains("ready"),
        "setup: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    use HealthState::{Degraded, Running, Stopped, Unknown};
    let ok_url = "http://127.0.0.1:18080/";
    let ctr = |want| if docker_group { want } else { Unknown };
    let cases: Vec<(Node, HealthState)> = vec![
        (
            node(
                "unit_ok",
                "monitoring.systemd_unit",
                json!({ "unit": "ssh.service" }),
            ),
            Running,
        ),
        (
            node(
                "unit_missing",
                "monitoring.systemd_unit",
                json!({ "unit": "sv-no-such.service" }),
            ),
            Stopped,
        ),
        (
            node(
                "http_ok",
                "monitoring.http",
                json!({ "url": ok_url, "contains": "sv-monitor-ok" }),
            ),
            Running,
        ),
        (
            node(
                "http_404",
                "monitoring.http",
                json!({ "url": "http://127.0.0.1:18080/missing.html" }),
            ),
            Degraded,
        ),
        (
            node(
                "http_text",
                "monitoring.http",
                json!({ "url": ok_url, "contains": "not on the page" }),
            ),
            Degraded,
        ),
        (
            node(
                "http_down",
                "monitoring.http",
                json!({ "url": "http://127.0.0.1:18081/" }),
            ),
            Stopped,
        ),
        (
            node(
                "http_tls",
                "monitoring.http",
                json!({ "url": "https://127.0.0.1:18080/" }),
            ),
            Stopped,
        ),
        (
            without_curl(node(
                "wget_ok",
                "monitoring.http",
                json!({ "url": ok_url, "contains": "sv-monitor-ok" }),
            )),
            Running,
        ),
        (
            without_curl(node(
                "wget_404",
                "monitoring.http",
                json!({ "url": "http://127.0.0.1:18080/missing.html" }),
            )),
            Degraded,
        ),
        (
            without_curl(node(
                "wget_down",
                "monitoring.http",
                json!({ "url": "http://127.0.0.1:18081/" }),
            )),
            Stopped,
        ),
        (
            node("tcp_ok", "monitoring.tcp_port", json!({ "port": 18080 })),
            Running,
        ),
        (
            node(
                "tcp_refused",
                "monitoring.tcp_port",
                json!({ "port": 18081 }),
            ),
            Stopped,
        ),
        (
            node(
                "tcp_silent",
                "monitoring.tcp_port",
                json!({ "host": "10.255.255.1", "port": 80, "timeout": 2 }),
            ),
            Stopped,
        ),
        (
            node(
                "disk_ok",
                "monitoring.disk",
                json!({ "path": "/", "max_percent": 99 }),
            ),
            Running,
        ),
        (
            node(
                "disk_over",
                "monitoring.disk",
                json!({ "path": "/", "max_percent": 1 }),
            ),
            Degraded,
        ),
        (
            node(
                "disk_missing",
                "monitoring.disk",
                json!({ "path": "/no/such/path" }),
            ),
            Unknown,
        ),
        (
            node(
                "ctr_ok",
                "monitoring.container",
                json!({ "name": "sv-probe-web" }),
            ),
            ctr(Running),
        ),
        (
            node(
                "ctr_created",
                "monitoring.container",
                json!({ "name": "sv-probe-created" }),
            ),
            ctr(Stopped),
        ),
        (
            node(
                "ctr_exited",
                "monitoring.container",
                json!({ "name": "sv-probe-exited" }),
            ),
            ctr(Stopped),
        ),
        (
            node(
                "ctr_missing",
                "monitoring.container",
                json!({ "name": "sv-probe-none" }),
            ),
            ctr(Stopped),
        ),
    ];
    let want: HashMap<String, HealthState> =
        cases.iter().map(|(n, s)| (n.id.clone(), *s)).collect();
    let wf = on_host(id, cases.into_iter().map(|(n, _)| n).collect(), &[]);
    let wf_id = app.workflow_save(None, "Monitor probe".into(), &wf)?.id;

    println!("== 1. every probe in one batch, as the signed-in user");
    let started = Instant::now();
    let health = app.workflow_health(wf_id, id.into()).await?;
    println!(
        "  {} results in {:.1} s",
        health.len(),
        started.elapsed().as_secs_f64()
    );
    let mut wrong = Vec::new();
    for (node, h) in &health {
        let expected = want.get(node).copied();
        let mark = if expected == Some(h.state) {
            "ok "
        } else {
            "BAD"
        };
        println!("  {mark} {node}: {} — {}", h.state.label(), h.detail);
        if expected != Some(h.state) {
            wrong.push(node.clone());
        }
    }
    ensure!(
        health.len() == want.len(),
        "{} of {} probes answered",
        health.len(),
        want.len()
    );
    ensure!(wrong.is_empty(), "unexpected states: {wrong:?}");

    println!("== 2. a run: a stopped monitor fails and skips what uses it");
    let wf = on_host(
        id,
        vec![
            node("gate_down", "monitoring.tcp_port", json!({ "port": 18081 })),
            script("after_down"),
            node("gate_up", "monitoring.tcp_port", json!({ "port": 18080 })),
            script("after_up"),
        ],
        &[("gate_down", "after_down"), ("gate_up", "after_up")],
    );
    let run_id = app.workflow_save(None, "Monitor run".into(), &wf)?.id;
    let steps = run(app, &run_id).await?;
    let status = |n: &str| steps.get(n).cloned().unwrap_or_default();
    ensure!(
        status("gate_down").0 == "failed" && status("gate_down").1.starts_with("stopped:"),
        "{:?}",
        status("gate_down")
    );
    ensure!(
        status("after_down").0 == "skipped",
        "{:?}",
        status("after_down")
    );
    ensure!(
        status("gate_up").0 == "succeeded" && status("gate_up").1.starts_with("Running:"),
        "{:?}",
        status("gate_up")
    );
    ensure!(
        status("after_up").0 == "succeeded",
        "{:?}",
        status("after_up")
    );

    println!("== 3. Watch's check never connects a host (ADR-034)");
    let creds = creds()?;
    let offline = app.host_create(HostUpsert {
        display_name: "Monitor probe, never connected".into(),
        os_family: "linux".into(),
        protocol: Protocol::Ssh,
        address: creds.0,
        port: creds.1,
        username: creds.2,
        auth: SshAuth::Password,
        group_name: None,
        tags: Vec::new(),
        startup_snippet: None,
    })?;
    let off_id = offline.id.clone();
    let result = async {
        app.host_set_password(off_id.clone(), Some(creds.3)).await?;
        let wf = on_host(
            &off_id,
            vec![node("tcp", "monitoring.tcp_port", json!({ "port": 2222 }))],
            &[],
        );
        let wf_id = app.workflow_save(None, "Monitor offline".into(), &wf)?.id;
        let live = app.workflow_health_live(wf_id, off_id.clone()).await;
        println!("  live check: {live:?}");
        ensure!(
            matches!(&live, Err(e) if e.code == senvakara_app::ErrorCode::HostOffline),
            "expected HostOffline"
        );
        ensure!(
            !app.state.is_connected(&off_id),
            "the check opened a connection"
        );
        anyhow::Ok(())
    }
    .await;
    let _ = app.host_delete(off_id).await;
    result
}

/// Runs a workflow without sudo; returns each step's last (status, detail) by title.
async fn run(app: &Arc<App>, wf_id: &str) -> Result<HashMap<String, (String, String)>> {
    let (tx, rx) = mpsc::channel();
    let sink: Sink<FlowEvent> = Arc::new(move |e| tx.send(e).is_ok());
    app.workflow_run(
        WorkflowRunRequest {
            workflow_id: wf_id.into(),
            sudo: None,
            serials: HashMap::new(),
        },
        sink,
    )
    .await?;
    let started = Instant::now();
    let mut steps = HashMap::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(FlowEvent::Step {
                name,
                status,
                detail,
                ..
            }) => {
                println!(
                    "  step {name}: {status} {}",
                    detail.clone().unwrap_or_default()
                );
                steps.insert(name, (status, detail.unwrap_or_default()));
            }
            Ok(FlowEvent::Log { text }) => println!("    {text}"),
            Ok(FlowEvent::Done { status, message }) => {
                println!("  done: {status} ({message})");
                return Ok(steps);
            }
            Err(mpsc::RecvTimeoutError::Timeout)
                if started.elapsed() > Duration::from_secs(300) =>
            {
                bail!("run did not finish in 5 min")
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(e) => bail!("events ended: {e}"),
        }
    }
}
