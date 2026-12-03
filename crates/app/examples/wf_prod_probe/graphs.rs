//! Workflow graphs the probe builds: custom-script nodes whose scripts touch
//! only [`DIR`] on a host, one SSH anchor per host.

use senvakara_app::workflow::{Binding, Edge, EdgeKind, Node, Permissions, When, Workflow};

/// The only folder on a host the scripts may touch.
pub(crate) const DIR: &str = "/tmp/sv-prod-probe";

pub(crate) fn node(id: &str, module: &str) -> Node {
    Node {
        id: id.into(),
        module: module.into(),
        title: id.into(),
        ..Default::default()
    }
}

/// A custom-script node that runs `apply` as the signed-in user.
pub(crate) fn script(id: &str, apply: &str) -> Node {
    let mut n = node(id, "automation.custom_script");
    n.scripts.insert("apply.sh".into(), apply.into());
    n
}

/// A script that leaves a file named `id` in the probe folder.
pub(crate) fn mark(id: &str) -> Node {
    script(id, &format!("mkdir -p {DIR} && echo {id} > {DIR}/{id}\n"))
}

fn edge(from: &str, to: &str, kind: EdgeKind, when: When) -> Edge {
    Edge {
        from: from.into(),
        to: to.into(),
        kind,
        when,
    }
}

/// `from` runs before `to` when `from` ended as `when` says.
pub(crate) fn after(from: &str, to: &str, when: When) -> Edge {
    edge(from, to, EdgeKind::After, when)
}

/// A workflow with one SSH anchor per host (`h0`, `h1`, ...); each action
/// runs on the host whose index comes first, in the order given.
pub(crate) fn graph(hosts: &[&str], actions: Vec<(usize, Node)>, order: Vec<Edge>) -> Workflow {
    let mut wf = Workflow {
        permissions: Permissions {
            shell: true,
            ..Permissions::default()
        },
        ..Workflow::default()
    };
    for (i, host_id) in hosts.iter().enumerate() {
        let mut anchor = node(&format!("h{i}"), "host.ssh");
        anchor.binding = Some(Binding::Host {
            host_id: (*host_id).into(),
        });
        wf.nodes.push(anchor);
    }
    for (host, action) in actions {
        wf.edges.push(edge(
            &action.id,
            &format!("h{host}"),
            EdgeKind::Target,
            When::Success,
        ));
        wf.nodes.push(action);
    }
    wf.edges.extend(order);
    wf
}

/// Grants every permission a bundled module can ask for (root, install,
/// network), so a graph with such a module passes validation.
pub(crate) fn grant_all(wf: &mut Workflow) {
    wf.permissions = Permissions {
        root: true,
        shell: true,
        install: true,
        network: true,
    };
}
