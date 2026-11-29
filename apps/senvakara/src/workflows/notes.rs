//! What the Run confirmation says about each kind of step: an ordinary one, a root one, a
//! read-only check of a host, a read-only check of a GitHub repository and a deploy from one,
//! which changes something on GitHub before it touches the host. Pure wording, no Slint.

use senvakara_app::workflow::Executor;
use senvakara_app::{Catalog, Workflow};

/// How a step is described to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ordinary,
    /// Runs as root through sudo.
    Root,
    /// A monitoring node: it only reads (WF-IMPL-10).
    Monitor,
    /// A GitHub repository node: Senvakara asks GitHub from this PC (WF-IMPL-15).
    Repository,
    /// A node that takes its source from a repository node (WF-IMPL-16).
    Deploy,
}

/// The kind of step a module makes.
pub fn kind_of(catalog: &Catalog, module: &str, needs_root: bool) -> Kind {
    let Some(m) = catalog.get(module) else {
        return if needs_root {
            Kind::Root
        } else {
            Kind::Ordinary
        };
    };
    let from_github = m
        .manifest
        .source
        .as_deref()
        .and_then(|source| catalog.get(source))
        .is_some_and(|source| source.manifest.executor == Executor::Github);
    if m.manifest.executor == Executor::Github {
        Kind::Repository
    } else if m.is_monitor() {
        Kind::Monitor
    } else if from_github {
        Kind::Deploy
    } else if needs_root {
        Kind::Root
    } else {
        Kind::Ordinary
    }
}

/// The confirmation line of a step.
pub fn step_line(title: &str, machine: &str, kind: Kind) -> String {
    match kind {
        Kind::Ordinary => format!("{title} on {machine}"),
        Kind::Root => format!("{title} on {machine}, as root"),
        Kind::Monitor => format!("{title} on {machine}, read-only check"),
        Kind::Repository => format!("{title}: asks GitHub from this PC, changes nothing"),
        Kind::Deploy => format!("{title} on {machine}, builds the repository's code as root"),
    }
}

/// The line that names the change a deploy makes on GitHub, so it is seen before confirming.
pub fn deploy_key_line(title: &str, repo: Option<&str>) -> String {
    let repo = repo.filter(|r| !r.is_empty()).unwrap_or("the repository");
    format!("{title} adds a read-only deploy key to {repo} on GitHub, unless it is already there")
}

/// The repository (`owner/name`) of the node `source`, as typed.
pub fn repo_of(wf: &Workflow, source: &str) -> Option<String> {
    wf.node(source)
        .and_then(|n| n.params.get("repo"))
        .and_then(|v| v.as_str())
        .map(|r| r.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::edit::add_node;

    #[test]
    fn each_module_is_described_by_what_its_step_does() {
        let catalog = senvakara_app::catalog();
        let kind = |module: &str, root| kind_of(catalog, module, root);
        assert_eq!(kind("integration.github_repo", false), Kind::Repository);
        assert_eq!(kind("deployment.github_deploy", true), Kind::Deploy);
        assert_eq!(kind("automation.custom_script", true), Kind::Root);
        assert_eq!(kind("automation.custom_script", false), Kind::Ordinary);
        assert_eq!(kind("not.a_module", false), Kind::Ordinary);
        assert_eq!(kind("monitoring.systemd_unit", false), Kind::Monitor);
    }

    #[test]
    fn a_repository_step_reads_as_a_read_only_check_from_this_pc() {
        assert_eq!(
            step_line("shop-api", "This PC", Kind::Repository),
            "shop-api: asks GitHub from this PC, changes nothing"
        );
        assert_eq!(
            step_line("Node exporter", "Fedora", Kind::Monitor),
            "Node exporter on Fedora, read-only check"
        );
        assert_eq!(
            step_line("Docker", "Fedora", Kind::Root),
            "Docker on Fedora, as root"
        );
        assert_eq!(
            step_line("Docker", "Fedora", Kind::Ordinary),
            "Docker on Fedora"
        );
    }

    #[test]
    fn a_deploy_names_the_key_it_adds_on_github_and_the_root_build() {
        assert_eq!(
            step_line("Deploy shop", "Fedora", Kind::Deploy),
            "Deploy shop on Fedora, builds the repository's code as root"
        );
        assert_eq!(
            deploy_key_line("Deploy shop", Some("octo-org/shop-api")),
            "Deploy shop adds a read-only deploy key to octo-org/shop-api on GitHub, unless it is already there"
        );
        assert!(deploy_key_line("Deploy shop", None).contains("to the repository on GitHub"));
    }

    #[test]
    fn the_repository_is_read_from_the_source_node() {
        let mut wf = Workflow::default();
        let id = add_node(&mut wf, "integration.github_repo", 0.0, 0.0);
        assert_eq!(repo_of(&wf, &id), None);
        wf.nodes[0]
            .params
            .insert("repo".into(), serde_json::json!(" octo-org/shop-api "));
        assert_eq!(repo_of(&wf, &id).as_deref(), Some("octo-org/shop-api"));
        assert_eq!(repo_of(&wf, "gone"), None);
    }
}
