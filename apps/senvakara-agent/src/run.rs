//! `senvakara-agent run`: opens the store, starts the scheduler and serves
//! the socket until the process is stopped.
//!
//! There is no signal handling: systemd stops the agent with SIGTERM, which
//! ends the process; committed samples are safe in the WAL database, the
//! buffered minute is lost, and the unit's `RuntimeDirectory` takes the
//! socket with it. Log followers resume at their last committed position,
//! so their lines are neither lost nor counted twice; their `journalctl`
//! children end with the unit's control group (systemd's default
//! `KillMode=control-group`). Container logs and the container list are
//! read through the Docker gate at `docker_gate_socket`; without it the
//! followers read containers' journals and the list says the gate is
//! absent.
//!
//! The agent runs no hub role and opens no TCP port (ADR-057): `hub.*`
//! requests are forwarded to the hub service's socket, and a thread
//! collects that service's notices into the event log every few seconds.

use crate::config::Config;

/// Runs the agent. Returns only when it cannot start or the listener fails;
/// the message says what to fix.
#[cfg(unix)]
pub fn run(config: &Config) -> Result<(), String> {
    use std::sync::{Arc, Mutex};
    use std::thread;

    use crate::clock::{Clock, SystemClock};
    use crate::collect::ContainerWatch;
    use crate::collector::Scheduler;
    use crate::follow::{Followers, SystemLogFiles, SystemSpawn};
    use crate::gate::{GateConnect, UnixGate};
    use crate::hub::{HubLink, UnixHub, HUB_SOCKET};
    use crate::rules::{Board, Rules};
    use crate::server::{self, Context};
    use crate::store::{Store, StoreOptions};
    use senvakara_monitor_core::protocol::Role;

    std::fs::create_dir_all(&config.data_dir)
        .map_err(|error| format!("cannot create {}: {error}", config.data_dir.display()))?;
    let options = StoreOptions {
        cap_bytes: config.store_cap_bytes,
        max_series: config.max_series,
        sample_interval_secs: config.sample_interval_secs,
    };
    let path = config.store_path();
    let store = Store::open(&path, options)
        .map_err(|error| format!("cannot open the store {}: {error}", path.display()))?;
    let board = Arc::new(Board::new());
    let rules = Rules::load(&store, Arc::clone(&board))
        .map_err(|error| format!("cannot read the rules from the store: {error}"))?;
    let rules = Arc::new(rules);
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let collector = config.roles.contains(&Role::Collector);
    let gate: Arc<dyn GateConnect> = Arc::new(UnixGate::new(&config.docker_gate));
    let followers = Followers::start_with_gate(
        &store,
        Arc::new(SystemLogFiles),
        Arc::new(SystemSpawn),
        Arc::clone(&clock),
        Arc::clone(&board),
        collector,
        Some(Arc::clone(&gate)),
    )
    .map_err(|error| format!("cannot start the log followers: {error}"))?;
    let followers = Arc::new(followers);
    let store = Arc::new(Mutex::new(store));
    let hub = Arc::new(HubLink::new(Box::new(UnixHub::new(HUB_SOCKET))));
    let mut ctx = Context::new(Arc::clone(&store), Arc::clone(&clock), config.roles.clone())
        .with_secret(config.secret.clone())
        .with_rules(Arc::clone(&rules))
        .with_follow(Arc::clone(&followers))
        .with_hub(Arc::clone(&hub));
    let noticed = Arc::clone(&store);
    thread::Builder::new()
        .name("hub-notices".into())
        .spawn(move || pull_notices(&hub, &noticed))
        .map_err(|error| format!("cannot start the hub notice reader: {error}"))?;
    if collector {
        let watch = Arc::new(ContainerWatch::new(Arc::clone(&clock)));
        let watching = Arc::clone(&watch);
        thread::Builder::new()
            .name("containers".into())
            .spawn(move || watching.run(gate.as_ref()))
            .map_err(|error| format!("cannot start the container watch: {error}"))?;
        ctx = ctx.with_containers(watch);
    }
    let ctx = Arc::new(ctx);
    let committed = Arc::clone(&store);
    thread::Builder::new()
        .name("follow-commit".into())
        .spawn(move || commit_follow(&followers, &committed))
        .map_err(|error| format!("cannot start the log commits: {error}"))?;
    let listener = server::bind(&config.socket_path)
        .map_err(|error| format!("cannot listen on {}: {error}", config.socket_path.display()))?;
    let scheduler = Scheduler::new(
        collectors(config.sample_interval_secs),
        config.sample_interval_secs,
    )
    .with_board(board);
    thread::Builder::new()
        .name("scheduler".into())
        .spawn(move || schedule(scheduler, &store, &rules, clock.as_ref()))
        .map_err(|error| format!("cannot start the scheduler: {error}"))?;
    crate::log(format_args!(
        "{} serving {}",
        crate::agent_name(),
        config.socket_path.display()
    ));
    server::serve(listener, ctx, config.max_connections)
        .map_err(|error| format!("the listener failed: {error}"))
}

#[cfg(not(unix))]
pub fn run(_config: &Config) -> Result<(), String> {
    Err(crate::UNIX_ONLY.to_string())
}

/// The collectors of this build (MON-IMPL-35): the host and the units and
/// containers of the cgroup tree, every sample interval.
#[cfg(unix)]
fn collectors(interval: u32) -> Vec<Box<dyn crate::collector::Collector>> {
    use crate::collect::{CgroupCollector, HostCollector, SystemFiles};
    vec![
        Box::new(HostCollector::new(SystemFiles, interval)),
        Box::new(CgroupCollector::new(SystemFiles, interval)),
    ]
}

/// Collects on the sample grid and evaluates the rules after each tick.
#[cfg(unix)]
fn schedule(
    mut scheduler: crate::collector::Scheduler,
    store: &std::sync::Mutex<crate::store::Store>,
    rules: &crate::rules::Rules,
    clock: &dyn crate::clock::Clock,
) {
    loop {
        let now = clock.now();
        let wait = (scheduler.next_tick(now) - now).max(1) as u64;
        std::thread::sleep(std::time::Duration::from_secs(wait));
        match scheduler.tick(clock.now(), store) {
            Ok(report) => {
                for (collector, error) in report.failures {
                    crate::log(format_args!("collector {collector}: {error}"));
                }
            }
            Err(error) => crate::log(format_args!("store: {error}")),
        }
        if let Err(error) = rules.evaluate(store, clock.now().saturating_mul(1000)) {
            crate::log(format_args!("rules: {error}"));
        }
    }
}

/// Writes the log followers' positions and counts every few seconds.
#[cfg(unix)]
fn commit_follow(
    followers: &crate::follow::Followers,
    store: &std::sync::Mutex<crate::store::Store>,
) {
    let every = std::time::Duration::from_secs(crate::follow::COMMIT_SECS);
    loop {
        std::thread::sleep(every);
        if let Err(error) = followers.commit(store) {
            crate::log(format_args!("log followers: {error}"));
        }
    }
}

/// How often the hub service is asked for new notices.
#[cfg(unix)]
const NOTICE_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// Moves the hub service's notices into the event log every few seconds.
/// A failure is logged when it first happens, not on every round.
#[cfg(unix)]
fn pull_notices(hub: &crate::hub::HubLink, store: &std::sync::Mutex<crate::store::Store>) {
    let mut last_failure = None;
    loop {
        match hub.pull(store) {
            Ok(_) => last_failure = None,
            Err(error) => {
                if last_failure.as_ref() != Some(&error) {
                    crate::log(format_args!("hub notices: {error}"));
                }
                last_failure = Some(error);
            }
        }
        std::thread::sleep(NOTICE_EVERY);
    }
}
