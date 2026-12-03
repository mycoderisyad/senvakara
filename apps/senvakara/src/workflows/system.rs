//! Host facts on an SSH host node (ADR-035, WF-PROD-26): the inspector's System section and the
//! card's second line, from what the backend's facts probe last found (`host_facts`, read from
//! its cache without connecting). Refresh probes the host again (`host_facts_refresh`,
//! connecting when needed; read-only, as the signed-in user). The facts also name the system in
//! Unsupported states, pick the script variant a node shows and mark palette modules.

use std::rc::Rc;

use senvakara_app::workflow::{Binding, Firewall, HostFacts, Node, SeLinux};
use slint::{ModelRc, VecModel};

use super::node_state::anchor_line;
use crate::run::when_text;
use crate::{App, WfFact};

/// The System section's rows: (label, value) for each fact the probe reported.
pub fn facts_rows(facts: &HostFacts) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    let system = match (&facts.os_pretty, facts.os()) {
        (Some(pretty), Some((id, version))) => Some(format!("{pretty} ({id} {version})")),
        (Some(pretty), None) => Some(pretty.clone()),
        (None, Some((id, version))) => Some(format!("{id} {version}")),
        (None, None) => None,
    };
    let yes_no = |v: bool| if v { "Yes" } else { "No" }.to_string();
    let entries: [(&'static str, Option<String>); 8] = [
        ("System", system),
        ("Architecture", facts.arch.clone()),
        ("Package manager", facts.pkg.map(|p| p.as_str().to_string())),
        ("Init", facts.init.clone()),
        (
            "SELinux",
            facts.selinux.map(|s| {
                match s {
                    SeLinux::Enforcing => "Enforcing",
                    SeLinux::Permissive => "Permissive",
                    SeLinux::Disabled => "Disabled",
                }
                .to_string()
            }),
        ),
        (
            "Firewall tool",
            facts.firewall.map(|f| {
                match f {
                    Firewall::Ufw => "ufw",
                    Firewall::Firewalld => "firewalld",
                    Firewall::Nftables => "nftables",
                }
                .to_string()
            }),
        ),
        ("Docker", facts.docker.map(yes_no)),
        ("Memory", facts.mem_mb.map(memory_text)),
    ];
    for (label, value) in entries {
        rows.push((label, value.unwrap_or_else(|| "Not reported".into())));
    }
    rows
}

/// "3.8 GiB" from megabytes; under a GiB in MiB.
pub fn memory_text(mb: u64) -> String {
    if mb < 1024 {
        format!("{mb} MiB")
    } else {
        format!("{:.1} GiB", mb as f64 / 1024.0)
    }
}

/// The SSH host an anchor stands for.
fn host_of(node: &Node) -> Option<&str> {
    match (node.module.as_str(), node.binding.as_ref()) {
        ("host.ssh", Some(Binding::Host { host_id })) => Some(host_id),
        _ => None,
    }
}

impl App {
    /// Reads the cached facts of every SSH host of the open workflow (no connection).
    pub(super) fn workflows_facts_load(&self) {
        let hosts: Vec<String> = match self.wf.open.borrow().as_ref() {
            Some(o) => o
                .graph
                .nodes
                .iter()
                .filter_map(|n| host_of(n).map(str::to_string))
                .collect(),
            None => Vec::new(),
        };
        for host in hosts {
            self.workflows_facts_reload(&host);
        }
    }

    /// Reads the cached facts of `host` again (no connection).
    pub(super) fn workflows_facts_reload(&self, host: &str) {
        match self.backend.host_facts(host) {
            Ok(Some(view)) => {
                self.wf.facts.borrow_mut().insert(host.to_string(), view);
            }
            Ok(None) => {
                self.wf.facts.borrow_mut().remove(host);
            }
            Err(_) => {}
        }
    }

    /// The facts of the SSH hosts of the open workflow, one entry per host anchor (`None` when
    /// it has no host chosen or was never probed), for the palette's "Not for" word.
    pub(super) fn workflows_anchor_facts(&self) -> Vec<Option<HostFacts>> {
        let open = self.wf.open.borrow();
        let Some(o) = open.as_ref() else {
            return Vec::new();
        };
        let facts = self.wf.facts.borrow();
        o.graph
            .nodes
            .iter()
            .filter(|n| n.module == "host.ssh")
            .map(|n| {
                host_of(n)
                    .and_then(|h| facts.get(h))
                    .map(|v| v.facts.clone())
            })
            .collect()
    }

    /// The second line of an SSH host card when its facts are known.
    pub(super) fn workflows_anchor_line(&self, node: &Node) -> Option<String> {
        let host = host_of(node)?;
        anchor_line(&self.wf.facts.borrow().get(host)?.facts)
    }

    /// The package manager of the host node `id` runs on, when its facts are known.
    pub(super) fn workflows_pkg_of(
        &self,
        host: Option<&str>,
    ) -> Option<senvakara_app::workflow::PackageManager> {
        self.wf.facts.borrow().get(host?)?.facts.pkg
    }

    /// Fills the System section for the selected SSH host node.
    pub(super) fn workflows_fill_system(&self, node: &Node) {
        let Some(host) = host_of(node).map(str::to_string) else {
            self.with_view(|v| v.set_system_shown(false));
            return;
        };
        let busy = self.wf.facts_busy.borrow().contains(&host);
        let error = self
            .wf
            .facts_errors
            .borrow()
            .get(&host)
            .cloned()
            .unwrap_or_default();
        let view = self.wf.facts.borrow().get(&host).cloned();
        let (rows, state): (Vec<WfFact>, String) = match view {
            Some(view) => (
                facts_rows(&view.facts)
                    .into_iter()
                    .map(|(label, value)| WfFact {
                        label: label.into(),
                        value: value.into(),
                    })
                    .collect(),
                format!(
                    "Checked {}. Read-only, as the signed-in user.",
                    when_text(&view.probed_at)
                ),
            ),
            None => (
                Vec::new(),
                "Not checked yet. Refresh reads the system of this host (it connects when needed; read-only, no sudo).".into(),
            ),
        };
        self.with_view(|v| {
            v.set_system_shown(true);
            v.set_system_busy(busy);
            v.set_system_rows(ModelRc::new(VecModel::from(rows)));
            v.set_system_state(if error.is_empty() { state } else { error }.into());
        });
    }

    /// Refresh in the System section: probe the selected host's facts now.
    pub(super) fn workflows_facts_refresh(self: &Rc<Self>) {
        let selected = self.workflows_selected();
        let host = {
            let open = self.wf.open.borrow();
            open.as_ref()
                .and_then(|o| o.graph.node(&selected))
                .and_then(host_of)
                .map(str::to_string)
        };
        let Some(host) = host else { return };
        if !self.wf.facts_busy.borrow_mut().insert(host.clone()) {
            return;
        }
        self.wf.facts_errors.borrow_mut().remove(&host);
        self.workflows_fill_inspector(false);
        let backend = self.backend.clone();
        let asked = host.clone();
        self.run(
            async move { backend.host_facts_refresh(asked).await },
            move |app, result| {
                app.wf.facts_busy.borrow_mut().remove(&host);
                match result {
                    Ok(view) => {
                        app.wf.facts.borrow_mut().insert(host.clone(), view);
                        // Unsupported and the script variants follow the system.
                        app.workflows_health_check(host, false);
                    }
                    Err(error) => {
                        let text = format!(
                            "The system could not be read: {}",
                            crate::inventory::friendly(&error)
                        );
                        app.wf.facts_errors.borrow_mut().insert(host, text);
                    }
                }
                app.workflows_palette();
                app.workflows_refresh(true);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use senvakara_app::workflow::PackageManager;

    #[test]
    fn the_system_section_lists_every_fact_and_says_what_was_not_reported() {
        let facts = HostFacts {
            os_id: Some("fedora".into()),
            os_version: Some("41".into()),
            os_pretty: Some("Fedora Linux 41".into()),
            arch: Some("x86_64".into()),
            pkg: Some(PackageManager::Dnf),
            init: Some("systemd".into()),
            selinux: Some(SeLinux::Enforcing),
            firewall: Some(Firewall::Firewalld),
            docker: Some(false),
            mem_mb: Some(3_891),
            ..HostFacts::default()
        };
        let rows = facts_rows(&facts);
        let find = |label: &str| rows.iter().find(|(l, _)| *l == label).unwrap().1.clone();
        assert_eq!(find("System"), "Fedora Linux 41 (fedora 41)");
        assert_eq!(find("Package manager"), "dnf");
        assert_eq!(find("SELinux"), "Enforcing");
        assert_eq!(find("Firewall tool"), "firewalld");
        assert_eq!(find("Docker"), "No");
        assert_eq!(find("Memory"), "3.8 GiB");
        let empty = facts_rows(&HostFacts::default());
        assert_eq!(empty.len(), 8);
        assert!(empty.iter().all(|(_, v)| v == "Not reported"));
        assert_eq!(memory_text(512), "512 MiB");
    }
}
