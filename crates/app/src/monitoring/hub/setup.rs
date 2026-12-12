//! Set up the hub (MON-IMPL-47, ADR-052): install, update and remove the
//! hub roles as an ordinary workflow run of the `monitoring.hub` module, so
//! the run shows in the run tab, asks for sudo per run and is recorded.
//!
//! - One saved workflow ("Monitoring hub on <host>"): a host anchor and the
//!   hub node, found again by its content and rewritten before each run.
//! - [`HubOptions`] mirrors the module's parameters
//!   (`crates/workflow/modules/monitoring/hub/module.toml`) and is checked
//!   here before anything is saved; the catalog checks each value again.
//! - The module needs the agent on the host (`monitoring.agent`); the run
//!   says so when it is missing. Nothing here is secret: the hub uses the
//!   agent's write secret, which the agent setup made.
//! - Starting an install makes the host the hub and keeps the settings and,
//!   for Caddy and nginx, `https://<public name>` as the public address.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::Arc;

use senvakara_adapters_ssh::Secret;
use senvakara_storage::Db;
use senvakara_workflow::{load_graph, Binding, Edge, EdgeKind, Node, Permissions, Workflow};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{chosen, forget, invalid, not_set_up};
use crate::flow::FlowEvent;
use crate::monitoring::agent::{self, AgentRun};
use crate::monitoring::connections::now_ms;
use crate::sink::Sink;
use crate::state::{db_err, CmdResult};
use crate::wfrun::{self, RunEvent, RunMode, RunRequest, WorkflowRemoveRequest};
use crate::App;

/// The module the hub is set up with.
pub(crate) const MODULE: &str = "monitoring.hub";
pub(crate) const HOST_NODE: &str = "host";
pub(crate) const HUB_NODE: &str = "hub";

/// How the intake is published (the module's `publish`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Publish {
    /// The user's own proxy or tunnel.
    #[default]
    None,
    Caddy,
    Nginx,
    /// Prints what to add to the tunnel in the Cloudflare dashboard.
    Cloudflared,
}

impl Publish {
    fn as_str(self) -> &'static str {
        match self {
            Publish::None => "none",
            Publish::Caddy => "caddy",
            Publish::Nginx => "nginx",
            Publish::Cloudflared => "cloudflared",
        }
    }
}

/// The hub's settings on its host: the parameters of `monitoring.hub`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HubOptions {
    pub uptime_checks: bool,
    pub error_intake: bool,
    /// 1024 to 65535, local only.
    pub intake_port: u16,
    pub publish: Publish,
    /// The public name, such as `hub.example.org`; needed for Caddy and
    /// nginx.
    pub domain: Option<String>,
    /// nginx only; empty: the Let's Encrypt paths of `domain`.
    pub tls_certificate: Option<String>,
    pub tls_certificate_key: Option<String>,
    /// `127.0.0.1` unless the proxy runs on another machine.
    pub intake_bind: String,
    /// With `publish` none only: the proxies on other machines, at most 16.
    pub trusted_proxies: Vec<String>,
    /// 16 to 65536.
    pub hub_store_cap_mb: u32,
    /// 1 to 4096.
    pub errors_project_quota_mb: u32,
    /// 32 to 4096.
    pub sourcemaps_cap_mb: u32,
}

impl Default for HubOptions {
    fn default() -> Self {
        Self {
            uptime_checks: true,
            error_intake: true,
            intake_port: 8790,
            publish: Publish::None,
            domain: None,
            tls_certificate: None,
            tls_certificate_key: None,
            intake_bind: "127.0.0.1".into(),
            trusted_proxies: Vec::new(),
            hub_store_cap_mb: 256,
            errors_project_quota_mb: 64,
            sourcemaps_cap_mb: 64,
        }
    }
}

fn is_hostname(name: &str) -> bool {
    let label = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    name.len() <= 253 && name.contains('.') && name.split('.').all(label)
}

fn is_host_path(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= 4096
        && !path.chars().any(char::is_control)
        && !path.split('/').any(|part| part == "..")
}

/// What is wrong with `options`, as a sentence, or `None` when they are
/// fine.
pub(crate) fn problem(options: &HubOptions) -> Option<String> {
    let o = options;
    if !o.uptime_checks && !o.error_intake {
        return Some("Turn on uptime checks, error intake or both".into());
    }
    if o.intake_port < 1024 {
        return Some("The intake port must be 1024 to 65535".into());
    }
    let domain = o.domain.as_deref().map(str::trim).filter(|d| !d.is_empty());
    if let Some(domain) = domain {
        if !is_hostname(domain) {
            return Some(format!(
                "{domain} is not a host name such as hub.example.org"
            ));
        }
    }
    if matches!(o.publish, Publish::Caddy | Publish::Nginx) && domain.is_none() {
        return Some("Caddy and nginx need the public name the intake is published at".into());
    }
    for path in [&o.tls_certificate, &o.tls_certificate_key]
        .into_iter()
        .flatten()
        .filter(|p| !p.trim().is_empty())
    {
        if o.publish != Publish::Nginx {
            return Some("A certificate is given only when nginx publishes the intake".into());
        }
        if !is_host_path(path.trim()) {
            return Some(format!("{path} is not an absolute path on the host"));
        }
    }
    let Ok(bind) = o.intake_bind.trim().parse::<IpAddr>() else {
        return Some("The intake address must be an IP address, such as 127.0.0.1".into());
    };
    if bind.is_unspecified() || bind.is_multicast() || bind == IpAddr::from([255, 255, 255, 255]) {
        return Some("The intake address must be one address of this host, not 0.0.0.0".into());
    }
    if o.trusted_proxies.len() > 16 {
        return Some("Name at most 16 proxies".into());
    }
    let mut remote_proxy = false;
    for proxy in &o.trusted_proxies {
        let Ok(address) = proxy.trim().parse::<IpAddr>() else {
            return Some(format!("{proxy} is not an IP address"));
        };
        remote_proxy |= !address.is_loopback();
    }
    if !o.trusted_proxies.is_empty() && o.publish != Publish::None {
        return Some("Proxies on other machines are named only with Publish through none".into());
    }
    if !bind.is_loopback() && !remote_proxy {
        return Some(
            "An intake address off loopback needs the proxy on the other machine named".into(),
        );
    }
    if !(16..=65_536).contains(&o.hub_store_cap_mb) {
        return Some("The hub store cap must be 16 to 65536 MiB".into());
    }
    if !(1..=4096).contains(&o.errors_project_quota_mb) {
        return Some("The quota per error project must be 1 to 4096 MiB".into());
    }
    if !(32..=4096).contains(&o.sourcemaps_cap_mb) {
        return Some("The source maps cap must be 32 to 4096 MiB".into());
    }
    None
}

/// The hub workflow of `host_id`.
pub(crate) fn graph(host_id: &str, options: &HubOptions) -> Workflow {
    let host = Node {
        id: HOST_NODE.into(),
        module: "host.ssh".into(),
        binding: Some(Binding::Host {
            host_id: host_id.into(),
        }),
        ..Default::default()
    };
    let text = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| json!(v))
    };
    let mut params: BTreeMap<String, Value> = [
        ("uptime_checks", json!(options.uptime_checks)),
        ("error_intake", json!(options.error_intake)),
        ("intake_port", json!(options.intake_port)),
        ("publish", json!(options.publish.as_str())),
        ("intake_bind", json!(options.intake_bind.trim())),
        ("hub_store_cap_mb", json!(options.hub_store_cap_mb)),
        (
            "errors_project_quota_mb",
            json!(options.errors_project_quota_mb),
        ),
        ("sourcemaps_cap_mb", json!(options.sourcemaps_cap_mb)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    for (name, value) in [
        ("domain", text(&options.domain)),
        ("tls_certificate", text(&options.tls_certificate)),
        ("tls_certificate_key", text(&options.tls_certificate_key)),
    ] {
        if let Some(value) = value {
            params.insert(name.into(), value);
        }
    }
    if !options.trusted_proxies.is_empty() {
        params.insert(
            "trusted_proxies".into(),
            json!(options.trusted_proxies.join(" ")),
        );
    }
    let hub = Node {
        id: HUB_NODE.into(),
        module: MODULE.into(),
        x: 280.0,
        params,
        ..Default::default()
    };
    Workflow {
        nodes: vec![host, hub],
        edges: vec![Edge {
            from: HUB_NODE.into(),
            to: HOST_NODE.into(),
            kind: EdgeKind::Target,
            when: Default::default(),
        }],
        permissions: Permissions {
            root: true,
            install: true,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The saved hub workflow of `host_id`, if there is one.
pub(crate) fn find(db: &Db, host_id: &str) -> CmdResult<Option<String>> {
    for record in db.list_workflows().map_err(|e| db_err("workflow", e))? {
        let Ok(graph) = load_graph(record.graph) else {
            continue;
        };
        let bound = graph.node(HOST_NODE).and_then(|n| n.binding.as_ref())
            == Some(&Binding::Host {
                host_id: host_id.into(),
            });
        let hub = graph.node(HUB_NODE).is_some_and(|n| n.module == MODULE);
        if bound && hub && graph.nodes.len() == 2 {
            return Ok(Some(record.id));
        }
    }
    Ok(None)
}

fn save(app: &App, host_id: &str, graph: &Workflow) -> CmdResult<String> {
    let db = app.state.db.lock().unwrap();
    let name = db
        .get_host(host_id)
        .map(|h| format!("Monitoring hub on {}", h.display_name))
        .map_err(|e| db_err("host", e))?;
    let id = find(&db, host_id)?;
    Ok(crate::workflows::save(&db, id, name, graph)?.id)
}

/// After a run: the hub's agent is asked again at the next call.
fn settled(app: &App, host_id: &str) {
    agent::forget_host(app, host_id);
    forget(app);
}

/// Makes `host_id` the hub, keeps `options` and starts the install (or
/// update) run.
pub(crate) async fn install(
    app: &Arc<App>,
    host_id: String,
    options: HubOptions,
    sudo: Option<Secret>,
    sink: Sink<RunEvent>,
) -> CmdResult<AgentRun> {
    if let Some(problem) = problem(&options) {
        return Err(invalid(problem));
    }
    let workflow_id = save(app, &host_id, &graph(&host_id, &options))?;
    {
        let db = app.state.db.lock().unwrap();
        db.save_hub(&host_id, now_ms())
            .map_err(|e| db_err("monitoring hub", e))?;
        let json = serde_json::to_string(&options).unwrap_or_default();
        db.save_hub_options(&json)
            .map_err(|e| db_err("monitoring hub", e))?;
        let domain = options.domain.as_deref().map(str::trim);
        let published = matches!(options.publish, Publish::Caddy | Publish::Nginx);
        if let (true, Some(domain)) = (published, domain) {
            let url = format!("https://{}", domain.to_ascii_lowercase());
            db.save_hub_public_url(Some(&url))
                .map_err(|e| db_err("monitoring hub", e))?;
        }
    }
    forget(app);
    let request = RunRequest {
        workflow_id: workflow_id.clone(),
        mode: RunMode::Full,
        sudo,
        sudo_by_host: HashMap::new(),
        serials: HashMap::new(),
        max_parallel_hosts: None,
    };
    let weak = Arc::downgrade(app);
    let host = host_id.clone();
    let run_sink: Sink<RunEvent> = Arc::new(move |event: RunEvent| {
        if let (RunEvent::Done { .. }, Some(app)) = (&event, weak.upgrade()) {
            settled(&app, &host);
        }
        sink(event)
    });
    let run_id = wfrun::workflow_execute(app, request, run_sink).await?;
    Ok(AgentRun {
        host_id,
        workflow_id,
        node_id: HUB_NODE.into(),
        run_id,
    })
}

/// Starts the Remove of the hub roles on the hub's host. The hub's data
/// stays on the host; the host stays chosen until the user forgets it.
pub(crate) async fn remove(
    app: &Arc<App>,
    sudo: Option<Secret>,
    sink: Sink<FlowEvent>,
) -> CmdResult<AgentRun> {
    let record = chosen(app)?.ok_or_else(not_set_up)?;
    let options = record
        .options_json
        .as_deref()
        .and_then(|json| serde_json::from_str::<HubOptions>(json).ok())
        .filter(|o| problem(o).is_none())
        .unwrap_or_default();
    let host_id = record.host_id;
    let workflow_id = save(app, &host_id, &graph(&host_id, &options))?;
    let weak = Arc::downgrade(app);
    let host = host_id.clone();
    let wrapped: Sink<FlowEvent> = Arc::new(move |event: FlowEvent| {
        if let (FlowEvent::Done { .. }, Some(app)) = (&event, weak.upgrade()) {
            settled(&app, &host);
        }
        sink(event)
    });
    let run_id = wfrun::workflow_remove(
        app,
        WorkflowRemoveRequest {
            workflow_id: workflow_id.clone(),
            node_id: HUB_NODE.into(),
            sudo,
        },
        wrapped,
    )
    .await?;
    Ok(AgentRun {
        host_id,
        workflow_id,
        node_id: HUB_NODE.into(),
        run_id,
    })
}

impl App {
    /// Makes `host_id` the hub and installs or updates the hub roles on it
    /// as a workflow run; events go to `sink`. The host's agent must be
    /// installed first (`monitoring_agent_install`).
    pub async fn monitoring_hub_install(
        self: &Arc<Self>,
        host_id: String,
        options: HubOptions,
        sudo: Option<Secret>,
        sink: Sink<RunEvent>,
    ) -> CmdResult<AgentRun> {
        let app = self.clone();
        self.run(async move { install(&app, host_id, options, sudo, sink).await })
            .await
    }

    /// Turns the hub roles off on the hub's host (its data stays there; the
    /// run's last line says where).
    pub async fn monitoring_hub_remove(
        self: &Arc<Self>,
        sudo: Option<Secret>,
        sink: Sink<FlowEvent>,
    ) -> CmdResult<AgentRun> {
        let app = self.clone();
        self.run(async move { remove(&app, sudo, sink).await })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_settings_are_fine_and_each_bad_one_is_named() {
        assert_eq!(problem(&HubOptions::default()), None);
        let with = |change: fn(&mut HubOptions)| {
            let mut options = HubOptions::default();
            change(&mut options);
            problem(&options)
        };
        let bad: [fn(&mut HubOptions); 12] = [
            |o| (o.uptime_checks, o.error_intake) = (false, false),
            |o| o.intake_port = 80,
            |o| o.publish = Publish::Caddy,
            |o| o.domain = Some("not a name".into()),
            |o| o.tls_certificate = Some("/etc/ssl/a.pem".into()),
            |o| {
                o.publish = Publish::Nginx;
                o.domain = Some("hub.example.org".into());
                o.tls_certificate = Some("relative.pem".into());
            },
            |o| o.intake_bind = "0.0.0.0".into(),
            |o| o.intake_bind = "192.0.2.4".into(),
            |o| o.trusted_proxies = vec!["proxy".into()],
            |o| o.hub_store_cap_mb = 8,
            |o| o.errors_project_quota_mb = 0,
            |o| o.sourcemaps_cap_mb = 16,
        ];
        for (n, change) in bad.into_iter().enumerate() {
            assert!(with(change).is_some(), "case {n}");
        }
        let remote = with(|o| {
            o.intake_bind = "192.0.2.4".into();
            o.trusted_proxies = vec!["192.0.2.9".into()];
        });
        assert_eq!(remote, None);
        let caddy = with(|o| {
            o.publish = Publish::Caddy;
            o.domain = Some("hub.example.org".into());
        });
        assert_eq!(caddy, None);
    }
}
