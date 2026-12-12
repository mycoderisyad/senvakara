//! The hub roles of the agent (MONITORING.md §5.2 and §7, ADR-044,
//! ADR-047): uptime checks (`hub_uptime`) and error intake (`hub_errors`)
//! with source maps (`sourcemaps.rs`, MON-IMPL-50).
//!
//! The hub is the same binary with roles switched on in its configuration.
//! Its data lives in its own SQLite file, `hub.db` beside the metrics
//! store (`store.rs`). Everything reaches the desktop through the protocol
//! on the Unix socket (`hub.*` methods, `answer.rs`); incident and issue
//! notices are appended to the agent's event log, so the desktop reads them
//! with the one cursor of `events.since`.
//!
//! No async runtime: blocking I/O on a few fixed threads with bounded
//! queues (sizes in `checks/schedule.rs`).

mod answer;
mod checks;
mod config;
mod errors;
mod heartbeat;
mod intake;
mod sourcemaps;
mod store;
mod uptime;

pub use answer::answer;
pub use config::{HubConfig, KEYS as CONFIG_KEYS};

use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use senvakara_monitor_core::protocol::{CheckSpec, Role, SecretHash};
use serde_json::Value;

use checks::Net;
use errors::NoticeGate;
use sourcemaps::MapCache;
use store::HubStore;

/// The hub's file inside the data directory.
pub const HUB_DB: &str = "hub.db";

/// Where incident and issue notices go: the agent's event log.
pub trait EventSink: Send + Sync {
    /// Appends one event at Unix second `ts`.
    fn append(&self, ts: i64, kind: &str, body: &Value);
}

impl EventSink for Mutex<crate::store::Store> {
    fn append(&self, ts: i64, kind: &str, body: &Value) {
        if let Err(error) = self.lock().unwrap().append_event(ts, kind, body) {
            log(format_args!("cannot record a {kind} event: {error}"));
        }
    }
}

/// Unix milliseconds; checks, incidents and issues are stamped with it.
pub trait MsClock: Send + Sync {
    fn now_ms(&self) -> i64;
}

/// The system's wall clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemMsClock;

impl MsClock for SystemMsClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
            })
    }
}

/// A clock that moves only when told to.
#[derive(Debug, Default)]
pub struct ManualMsClock(AtomicI64);

impl ManualMsClock {
    pub fn new(now_ms: i64) -> Self {
        Self(AtomicI64::new(now_ms))
    }

    pub fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl MsClock for ManualMsClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// The hub: its store and the state its threads share.
pub struct Hub {
    store: Mutex<HubStore>,
    net: Net,
    clock: Arc<dyn MsClock>,
    sink: Arc<dyn EventSink>,
    /// Hash of the per-host secret that write requests carry.
    secret: SecretHash,
    config: HubConfig,
    roles: Vec<Role>,
    /// Moves on with every change of the check set.
    generation: AtomicU64,
    /// When `hub.db` was last rolled up and pruned.
    last_maintained_ms: AtomicI64,
    /// When the heartbeats were last judged.
    last_judged_ms: AtomicI64,
    /// Moves on with every change of the project keys.
    keys_generation: AtomicU64,
    /// Source maps parsed recently, for symbolication.
    map_cache: Mutex<MapCache>,
    /// The throttle of `hub.issue.new` notices.
    notices: Mutex<NoticeGate>,
}

impl Hub {
    /// Opens `hub.db` in `data_dir`.
    ///
    /// Fails with a sentence when the file cannot be opened or its schema
    /// is newer than this agent.
    pub fn open(
        data_dir: &Path,
        config: HubConfig,
        roles: Vec<Role>,
        secret: SecretHash,
        sink: Arc<dyn EventSink>,
    ) -> Result<Arc<Self>, String> {
        let path = data_dir.join(HUB_DB);
        let store = HubStore::open(&path, config.store_cap_bytes)
            .map_err(|error| format!("cannot open the hub store {}: {error}", path.display()))?;
        Ok(Arc::new(Self::with_parts(
            store,
            Net::public(),
            Arc::new(SystemMsClock),
            sink,
            secret,
            config,
            roles,
        )))
    }

    fn with_parts(
        store: HubStore,
        net: Net,
        clock: Arc<dyn MsClock>,
        sink: Arc<dyn EventSink>,
        secret: SecretHash,
        config: HubConfig,
        roles: Vec<Role>,
    ) -> Self {
        Self {
            store: Mutex::new(store),
            net,
            clock,
            sink,
            secret,
            config,
            roles,
            generation: AtomicU64::new(0),
            last_maintained_ms: AtomicI64::new(i64::MIN),
            last_judged_ms: AtomicI64::new(i64::MIN),
            keys_generation: AtomicU64::new(0),
            map_cache: Mutex::new(MapCache::default()),
            notices: Mutex::new(NoticeGate::default()),
        }
    }

    /// Starts the threads of the roles that are on: the check scheduler
    /// and its workers for `hub_uptime`, and the intake listener (heartbeats
    /// and error envelopes) for either role.
    ///
    /// Fails when a thread cannot be started.
    pub fn start(self: &Arc<Self>) -> Result<(), String> {
        if self.has(Role::HubUptime) {
            checks::start(Arc::clone(self), self.config.check_workers)
                .map_err(|error| format!("cannot start the uptime checks: {error}"))?;
        }
        let address = std::net::SocketAddr::new(self.config.intake_bind, self.config.intake_port);
        intake::start(self).map_err(|error| format!("cannot listen on {address}: {error}"))?;
        Ok(())
    }

    pub(crate) fn has(&self, role: Role) -> bool {
        self.roles.contains(&role)
    }

    pub(crate) fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// The checks to schedule, without their state.
    pub(crate) fn check_specs(&self) -> Vec<CheckSpec> {
        match self.store.lock().unwrap().stored_checks() {
            Ok(checks) => checks.into_iter().map(|check| check.spec).collect(),
            Err(error) => {
                log(format_args!("cannot read the checks: {error}"));
                Vec::new()
            }
        }
    }

    /// Work the scheduler does on every tick besides running checks:
    /// judging heartbeats every minute, the roll-up and pruning every ten.
    pub(crate) fn on_tick(&self, now_ms: i64) {
        self.judge_heartbeats(now_ms);
        self.maintain(now_ms);
    }
}

/// The hub of `config` when a hub role is on, opened and started; `None`
/// for a collector only.
///
/// Fails with a sentence when `hub.db` cannot be opened or a thread cannot
/// be started.
pub fn open_for(
    config: &crate::config::Config,
    store: Arc<Mutex<crate::store::Store>>,
) -> Result<Option<Arc<Hub>>, String> {
    let roles = &config.roles;
    if !roles.contains(&Role::HubUptime) && !roles.contains(&Role::HubErrors) {
        return Ok(None);
    }
    let hub = Hub::open(
        &config.data_dir,
        config.hub.clone(),
        roles.clone(),
        config.secret.clone(),
        store,
    )?;
    hub.start()?;
    Ok(Some(hub))
}

/// One line of the agent's log (the journal on Linux).
pub(crate) fn log(message: impl std::fmt::Display) {
    #[cfg(unix)]
    crate::log(message);
    #[cfg(not(unix))]
    let _ = message;
}

#[cfg(test)]
pub(crate) mod testing;
