//! Seed mode: a scratch data folder holding the owner's database and one
//! demo workflow, for starting the app on it. Nothing is run and no host is
//! contacted.

use std::path::Path;

use anyhow::{bail, Result};
use senvakara_app::workflow::{When, Workflow};
use senvakara_app::{App, AppPaths};

use crate::graphs::{after, graph, script, DIR};
use crate::lab::{copy_database, PREFIX};

fn with_check(
    mut n: senvakara_app::workflow::Node,
    title: &str,
    check: &str,
) -> senvakara_app::workflow::Node {
    n.title = title.into();
    if !check.is_empty() {
        n.scripts.insert("check.sh".into(), format!("{check}\n"));
    }
    n
}

/// Copies the database into `folder`, saves "Probe demo" and prints its id.
pub(crate) fn seed(folder: &Path) -> Result<()> {
    let db = AppPaths::in_dir(folder).db_path;
    if db.exists() {
        bail!("{} already contains a database", folder.display());
    }
    std::fs::create_dir_all(folder)?;
    copy_database(folder)?;
    let backend = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let app = App::start(AppPaths::in_dir(folder), backend.handle().clone())?;
    let mut hosts = app
        .hosts_list()?
        .into_iter()
        .filter(|h| h.display_name.starts_with(PREFIX) && h.ssh.is_some())
        .collect::<Vec<_>>();
    if hosts.is_empty() {
        bail!("no host named {PREFIX}* in Hosts");
    }
    let pick = hosts
        .iter()
        .position(|h| {
            let hint = format!("{} {} {}", h.os_family, h.display_name, h.capabilities);
            !hint.to_lowercase().contains("fedora")
        })
        .unwrap_or(0);
    let host = hosts.swap_remove(pick);

    let mut nodes = vec![
        with_check(
            script("prepare", &format!("mkdir -p {DIR} && sleep 3\n")),
            "Prepare folder",
            &format!("[ -d {DIR} ] && exit 0 || exit 10"),
        ),
        with_check(
            script("marker", &format!("sleep 3 && date > {DIR}/marker\n")),
            "Write marker",
            &format!("[ -f {DIR}/marker ] && exit 0 || exit 10"),
        ),
        with_check(
            script("fails", "echo about to fail >&2; exit 3\n"),
            "Always fails",
            "",
        ),
        with_check(
            script("after", "echo never reached\n"),
            "After the failure",
            "",
        ),
        with_check(
            script("unrelated", "sleep 2 && echo fine\n"),
            "Unrelated step",
            "",
        ),
        with_check(
            script("cleanup", &format!("rm -rf {DIR}\n")),
            "Clean up",
            "",
        ),
    ];
    // A row 280 units apart, the unrelated step and the failure branch below.
    let places = [
        (40.0, 100.0),
        (320.0, 100.0),
        (600.0, 100.0),
        (880.0, 100.0),
        (40.0, 280.0),
        (600.0, 280.0),
    ];
    for (n, (x, y)) in nodes.iter_mut().zip(places) {
        n.x = x;
        n.y = y;
    }
    let actions = nodes.into_iter().map(|n| (0, n)).collect();
    let mut wf: Workflow = graph(
        &[host.id.as_str()],
        actions,
        vec![
            after("prepare", "marker", When::Success),
            after("marker", "fails", When::Success),
            after("fails", "after", When::Success),
            after("fails", "cleanup", When::Failure),
        ],
    );
    if let Some(anchor) = wf.nodes.iter_mut().find(|n| n.id == "h0") {
        anchor.x = 320.0;
        anchor.y = 460.0;
    }
    let saved = app.workflow_save(None, "Probe demo".into(), &wf)?;
    println!("workflow id: {}", saved.id);
    println!("host used: {}", host.display_name);

    // A second workflow with one bundled service node, for trying the node's
    // state and its Start, Stop, Restart and Test actions.
    let mut web = super::graphs::node("web", "networking.nginx");
    web.title = "nginx web server".into();
    web.x = 320.0;
    web.y = 100.0;
    let mut services: Workflow = graph(&[host.id.as_str()], vec![(0, web)], Vec::new());
    super::graphs::grant_all(&mut services);
    if let Some(anchor) = services.nodes.iter_mut().find(|n| n.id == "h0") {
        anchor.x = 320.0;
        anchor.y = 300.0;
    }
    let saved = app.workflow_save(None, "Probe services".into(), &services)?;
    println!("services workflow id: {}", saved.id);
    drop(app);
    backend.shutdown_background();
    Ok(())
}
