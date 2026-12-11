//! Log followers with saved positions, derived counters and search at the
//! source (MON-IMPL-36, `MONITORING.md` §5.1).
//!
//! The desktop names the sources of a host (`sources.put`): a unit's or
//! identifiers' journal, a container's log (through the Docker gate when it
//! is there, `container.rs`, else its journal), or a file. Each source gets
//! a thread (`worker.rs`) that reads new lines, counts errors and warnings
//! (or, for an access log, requests, 5xx share and the slowest response),
//! keeps its last lines for `logs.recent`, and drops the lines. Every
//! [`COMMIT_SECS`] seconds [`Followers::commit`] writes, in one
//! transaction, each source's position after its last counted line and the
//! counts of the lines before it, so a crash or a restart re-reads exactly
//! the lines whose counts were not written: none is lost or counted twice,
//! across a rotation too (`file.rs`).
//!
//! A built-in follower reads the SSH and sudo entries of the journal for
//! `host/security.ssh_failed_logins_5m`. It starts five minutes back at
//! every start and saves no position: the count is a window, not a sum.
//!
//! Search (`search.rs`) reads the source itself, bounded, and filters with
//! `logquery`; nothing is indexed or stored. Memory: per source under about
//! 120 KiB of kept lines (`digest.rs`), 512 KiB of child output in flight
//! and 1 MiB per file poll; at most [`MAX_SOURCES`] sources.
//!
//! Locks are taken in this order: the followers, a source, the store.

mod child;
mod container;
mod digest;
mod file;
mod journal;
mod search;
mod worker;

pub use child::{Spawn, Spawned, SystemSpawn};
pub use file::{FileId, FilePosition, LogFile, LogFiles, SystemLogFiles};
pub use search::{search, SearchError, SearchPlan};

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use senvakara_monitor_core::logline::Origin;
use senvakara_monitor_core::logquery::{
    valid_container_name, valid_identifier, valid_unit_name, JournalSelector,
};
use senvakara_monitor_core::protocol::{
    to_fixed, Derived, LogSource, LogsRecent, SourceState, SourceTarget, SourcesGetAnswer,
    SourcesPutAnswer, MAX_SOURCES,
};
use senvakara_monitor_core::rules::Value;
use senvakara_monitor_core::security::{SECURITY_IDENTIFIERS, SIGNAL_FAILED_LOGINS_5M};

use self::digest::{Counts, Digest};
use self::worker::{Saved, Shared, Target, Worker};
use crate::clock::Clock;
use crate::collector::Sample;
use crate::gate::GateConnect;
use crate::rules::Board;
use crate::store::Store;

/// Seconds between two commits of positions and counts.
pub const COMMIT_SECS: u64 = 5;

/// Key of the built-in security follower; not a valid source id.
pub const SECURITY_KEY: &str = "builtin:security";

/// Most identifiers one journald source names.
const MAX_IDENTIFIERS: usize = 8;

/// Longest file path accepted (Linux `PATH_MAX`).
const MAX_PATH_BYTES: usize = 4096;

/// Why a source request was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FollowError {
    #[error("version {offered} is older than the stored source list {stored}")]
    Older { offered: u64, stored: u64 },
    #[error("{0}")]
    Invalid(String),
    #[error("no source {0}")]
    UnknownSource(String),
    #[error("the store failed: {0}")]
    Store(String),
}

/// A running follower.
struct Handle {
    /// `None` for the built-in security follower.
    source: Option<LogSource>,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Inner {
    version: u64,
    sources: Vec<LogSource>,
    running: BTreeMap<String, Handle>,
}

/// The followers of this host.
pub struct Followers {
    inner: Mutex<Inner>,
    files: Arc<dyn LogFiles>,
    spawn: Arc<dyn Spawn>,
    clock: Arc<dyn Clock>,
    board: Arc<Board>,
    gate: Option<Arc<dyn GateConnect>>,
}

impl Followers {
    /// Starts a follower for every source saved in `store`, resuming at
    /// its saved position, and the security follower when `security`.
    pub fn start(
        store: &Store,
        files: Arc<dyn LogFiles>,
        spawn: Arc<dyn Spawn>,
        clock: Arc<dyn Clock>,
        board: Arc<Board>,
        security: bool,
    ) -> Result<Self, String> {
        Self::start_with_gate(store, files, spawn, clock, board, security, None)
    }

    /// [`Followers::start`], reading container sources through `gate`.
    pub fn start_with_gate(
        store: &Store,
        files: Arc<dyn LogFiles>,
        spawn: Arc<dyn Spawn>,
        clock: Arc<dyn Clock>,
        board: Arc<Board>,
        security: bool,
        gate: Option<Arc<dyn GateConnect>>,
    ) -> Result<Self, String> {
        let saved = store.load_sources().map_err(|e| e.to_string())?;
        let followers = Self {
            inner: Mutex::new(Inner::default()),
            files,
            spawn,
            clock,
            board,
            gate,
        };
        let mut inner = Inner::default();
        if let Some((version, body)) = saved.set {
            if let Ok(sources) = serde_json::from_str::<Vec<LogSource>>(&body) {
                inner.version = version;
                inner.sources = sources;
            }
        }
        let positions: BTreeMap<String, Saved> = saved
            .positions
            .into_iter()
            .filter_map(|(id, json, _)| Some((id, serde_json::from_str(&json).ok()?)))
            .collect();
        // A saved source this agent cannot follow (a newer agent wrote
        // it) is skipped; `sources.get` leaves it out.
        for source in inner.sources.clone() {
            let position = positions.get(&source.id).cloned();
            if let Ok(handle) = followers.launch(Some(source.clone()), position) {
                inner.running.insert(source.id, handle);
            }
        }
        if security {
            let handle = followers.launch(None, None)?;
            inner.running.insert(SECURITY_KEY.to_string(), handle);
        }
        *followers.inner.lock().unwrap() = inner;
        Ok(followers)
    }

    /// Starts the thread of `source`, or of the security follower.
    fn launch(&self, source: Option<LogSource>, saved: Option<Saved>) -> Result<Handle, String> {
        let (target, digest, origin) = match &source {
            Some(source) => {
                let (target, digest) = plan(source).map_err(|e| e.to_string())?;
                let origin = Origin {
                    host: String::new(),
                    app: source.app.clone(),
                    component: source.component.clone(),
                };
                (target, digest, origin)
            }
            None => {
                let names = SECURITY_IDENTIFIERS.iter().map(|s| s.to_string()).collect();
                let selector = JournalSelector::Identifiers(names);
                (
                    Target::Security { selector },
                    Digest::security(),
                    Origin::default(),
                )
            }
        };
        let shared = Arc::new(Mutex::new(Shared::new(digest, saved)));
        let stop = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            target,
            origin,
            shared: Arc::clone(&shared),
            stop: Arc::clone(&stop),
            files: Arc::clone(&self.files),
            spawn: Arc::clone(&self.spawn),
            clock: Arc::clone(&self.clock),
            gate: self.gate.clone(),
        };
        let name = source.as_ref().map_or("follow-security".to_string(), |s| {
            format!("follow-{}", s.id)
        });
        let thread = std::thread::Builder::new()
            .name(name)
            .spawn(move || worker.run())
            .map_err(|e| format!("cannot start a follower: {e}"))?;
        Ok(Handle {
            source,
            shared,
            stop,
            thread: Some(thread),
        })
    }

    /// Replaces the source list. Followers of removed or changed sources
    /// stop after their counts are written; a source whose target did not
    /// change keeps its position.
    pub fn put(
        &self,
        store: &Mutex<Store>,
        version: u64,
        sources: Vec<LogSource>,
    ) -> Result<SourcesPutAnswer, FollowError> {
        check(&sources)?;
        let mut inner = self.inner.lock().unwrap();
        if version < inner.version {
            return Err(FollowError::Older {
                offered: version,
                stored: inner.version,
            });
        }
        let changed: Vec<String> = inner
            .sources
            .iter()
            .filter(|old| !sources.contains(old))
            .map(|old| old.id.clone())
            .collect();
        let mut stopped = Vec::new();
        for id in &changed {
            if let Some(handle) = inner.running.remove(id) {
                handle.stop.store(true, Ordering::SeqCst);
                stopped.push((id.clone(), handle));
            }
        }
        for (_, handle) in &mut stopped {
            if let Some(thread) = handle.thread.take() {
                let _ = thread.join();
            }
        }
        let refs: Vec<(&String, &Handle)> = stopped.iter().map(|(id, h)| (id, h)).collect();
        self.commit_handles(store, &refs)
            .map_err(FollowError::Store)?;
        let kept_position = |id: &str| -> Option<Saved> {
            let (_, handle) = stopped.iter().find(|(old, _)| old == id)?;
            let new = sources.iter().find(|s| s.id == id)?;
            let old = handle.source.as_ref()?;
            (old.target == new.target)
                .then(|| handle.shared.lock().unwrap().position.clone())
                .flatten()
        };
        let drop: Vec<String> = changed
            .iter()
            .filter(|id| kept_position(id).is_none())
            .cloned()
            .collect();
        let body =
            serde_json::to_string(&sources).map_err(|e| FollowError::Store(e.to_string()))?;
        store
            .lock()
            .unwrap()
            .save_source_set(version, &body, &drop)
            .map_err(|e| FollowError::Store(e.to_string()))?;
        for source in &sources {
            if inner.running.contains_key(&source.id) {
                continue;
            }
            let handle = self
                .launch(Some(source.clone()), kept_position(&source.id))
                .map_err(FollowError::Store)?;
            inner.running.insert(source.id.clone(), handle);
        }
        inner.version = version;
        inner.sources = sources;
        Ok(SourcesPutAnswer {
            version,
            sources: inner.sources.len() as u32,
        })
    }

    /// The source list and how each follower is doing; the security
    /// follower comes last under [`SECURITY_KEY`].
    pub fn get(&self) -> SourcesGetAnswer {
        let inner = self.inner.lock().unwrap();
        let mut sources: Vec<_> = inner
            .sources
            .iter()
            .filter_map(|s| {
                let handle = inner.running.get(&s.id)?;
                Some(handle.shared.lock().unwrap().status(&s.id))
            })
            .collect();
        if let Some(handle) = inner.running.get(SECURITY_KEY) {
            sources.push(handle.shared.lock().unwrap().status(SECURITY_KEY));
        }
        SourcesGetAnswer {
            version: inner.version,
            sources,
        }
    }

    /// The last lines and error excerpts of a source.
    pub fn recent(&self, id: &str) -> Result<LogsRecent, FollowError> {
        let inner = self.inner.lock().unwrap();
        let handle = inner
            .running
            .get(id)
            .filter(|handle| handle.source.is_some())
            .ok_or_else(|| FollowError::UnknownSource(id.to_string()))?;
        let recent = handle.shared.lock().unwrap().digest.recent();
        Ok(recent)
    }

    /// The configured sources.
    pub fn sources(&self) -> Vec<LogSource> {
        self.inner.lock().unwrap().sources.clone()
    }

    pub(crate) fn files(&self) -> &dyn LogFiles {
        self.files.as_ref()
    }

    pub(crate) fn spawner(&self) -> &dyn Spawn {
        self.spawn.as_ref()
    }

    pub(crate) fn gate(&self) -> Option<&dyn GateConnect> {
        self.gate.as_deref()
    }

    /// Writes every follower's new position and counts, and its gauges.
    pub fn commit(&self, store: &Mutex<Store>) -> Result<(), String> {
        let inner = self.inner.lock().unwrap();
        let handles: Vec<(&String, &Handle)> = inner.running.iter().collect();
        self.commit_handles(store, &handles)
    }

    /// Stops every follower and writes what they read last.
    pub fn stop(&self, store: &Mutex<Store>) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        for handle in inner.running.values() {
            handle.stop.store(true, Ordering::SeqCst);
        }
        for handle in inner.running.values_mut() {
            if let Some(thread) = handle.thread.take() {
                let _ = thread.join();
            }
        }
        let handles: Vec<(&String, &Handle)> = inner.running.iter().collect();
        self.commit_handles(store, &handles)?;
        inner.running.clear();
        Ok(())
    }

    /// Stops every follower and writes nothing, as a crash would.
    #[cfg(test)]
    fn abandon(&self) {
        let mut inner = self.inner.lock().unwrap();
        for handle in inner.running.values() {
            handle.stop.store(true, Ordering::SeqCst);
        }
        for handle in inner.running.values_mut() {
            if let Some(thread) = handle.thread.take() {
                let _ = thread.join();
            }
        }
        inner.running.clear();
    }

    fn commit_handles(
        &self,
        store: &Mutex<Store>,
        handles: &[(&String, &Handle)],
    ) -> Result<(), String> {
        let now = self.clock.now();
        let mut counts = Vec::new();
        let mut gauges = Vec::new();
        let mut positions = Vec::new();
        let mut taken = Vec::new();
        for (key, handle) in handles {
            let mut shared = handle.shared.lock().unwrap();
            let got = shared.digest.take_counts();
            match &handle.source {
                None => {
                    if let Some(failed) = shared.digest.failed_logins(now) {
                        gauges.push(Sample::new(
                            Derived::FailedLogins5m.of_host(),
                            failed as i64,
                        ));
                        self.post(SIGNAL_FAILED_LOGINS_5M, "host", now, failed as f64);
                    }
                }
                Some(source) => {
                    let id = &source.id;
                    if let Some((percent, slowest)) = shared.digest.access_gauges(now) {
                        let derived = Derived::AccessServerErrorPercent;
                        if let Some(value) = to_fixed(percent, derived.unit().scale) {
                            gauges.push(Sample::new(derived.of_source(id), value));
                        }
                        self.post(derived.as_str(), &format!("source:{id}"), now, percent);
                        let derived = Derived::AccessSlowestMs;
                        let slowest = slowest.and_then(|ms| to_fixed(ms / 1000.0, 1000));
                        if let Some(value) = slowest {
                            gauges.push(Sample::new(derived.of_source(id), value));
                        }
                    }
                    // Zero counts too, so a followed source has a point
                    // in every interval; a missing one has none.
                    let following = shared.state == SourceState::Following;
                    let wanted: &[(Derived, u64)] = if !following && got == Counts::default() {
                        &[]
                    } else if is_access(source) {
                        &[(Derived::AccessRequests, got.requests)]
                    } else {
                        &[
                            (Derived::LogErrors, got.errors),
                            (Derived::LogWarnings, got.warnings),
                        ]
                    };
                    for (derived, count) in wanted {
                        let count = i64::try_from(*count).unwrap_or(i64::MAX);
                        counts.push(Sample::new(derived.of_source(id), count));
                    }
                }
            }
            let mut moved = false;
            if shared.position_dirty {
                if let Some(json) = shared
                    .position
                    .as_ref()
                    .and_then(|p| serde_json::to_string(p).ok())
                {
                    positions.push(((*key).clone(), json));
                    shared.position_dirty = false;
                    moved = true;
                }
            }
            taken.push((Arc::clone(&handle.shared), got, moved));
        }
        let result = store
            .lock()
            .unwrap()
            .commit_follow(now, &positions, counts, gauges);
        for (shared, got, moved) in taken {
            let mut shared = shared.lock().unwrap();
            match &result {
                Ok(_) if moved => shared.saved_at = Some(now),
                Ok(_) => {}
                Err(_) => {
                    shared.digest.restore_counts(got);
                    shared.position_dirty |= moved;
                }
            }
        }
        result.map(|_| ()).map_err(|e| e.to_string())
    }

    fn post(&self, signal: &str, subject: &str, now: i64, value: f64) {
        self.board.post(
            signal,
            subject,
            now.saturating_mul(1000),
            Value::Number(value),
        );
    }
}

fn is_access(source: &LogSource) -> bool {
    matches!(source.target, SourceTarget::File { access: true, .. })
}

/// What a source reads and how its lines are digested.
fn plan(source: &LogSource) -> Result<(Target, Digest), FollowError> {
    let invalid = |why: String| FollowError::Invalid(format!("source {}: {why}", source.id));
    match &source.target {
        SourceTarget::Journald { unit, identifiers } => {
            let selector = match (unit, identifiers.is_empty()) {
                (Some(unit), true) if valid_unit_name(unit) => JournalSelector::Unit(unit.clone()),
                (None, false)
                    if identifiers.len() <= MAX_IDENTIFIERS
                        && identifiers.iter().all(|i| valid_identifier(i)) =>
                {
                    JournalSelector::Identifiers(identifiers.clone())
                }
                _ => {
                    return Err(invalid(format!(
                        "name one valid unit, or 1 to {MAX_IDENTIFIERS} valid identifiers"
                    )))
                }
            };
            Ok((Target::Journal { selector }, Digest::plain()))
        }
        SourceTarget::Container { name } if valid_container_name(name) => Ok((
            Target::Container {
                selector: JournalSelector::Container(name.clone()),
            },
            Digest::plain(),
        )),
        SourceTarget::Container { name } => {
            Err(invalid(format!("{name:?} is not a container name")))
        }
        SourceTarget::File { path, access } => {
            if !path_is_allowed(path) {
                return Err(invalid(format!(
                    "{path:?} must be an absolute path without `..`, outside /proc, /sys and /dev"
                )));
            }
            let digest = if *access {
                Digest::access()
            } else {
                Digest::plain()
            };
            Ok((Target::File { path: path.clone() }, digest))
        }
    }
}

/// An absolute, plain path to a log file: no `..` or empty parts, no NUL,
/// not in the kernel's file systems.
fn path_is_allowed(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= MAX_PATH_BYTES
        && !path.contains('\0')
        && path[1..]
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
        && !["/proc/", "/sys/", "/dev/"]
            .iter()
            .any(|kernel| path.starts_with(kernel))
}

/// Refuses a source list the agent should not follow.
fn check(sources: &[LogSource]) -> Result<(), FollowError> {
    if sources.len() > MAX_SOURCES {
        return Err(FollowError::Invalid(format!(
            "{} sources; an agent follows at most {MAX_SOURCES}",
            sources.len()
        )));
    }
    let mut ids = std::collections::BTreeSet::new();
    for source in sources {
        if !LogSource::id_is_valid(&source.id) {
            return Err(FollowError::Invalid(format!(
                "source id {:?} must be 1 to 64 of a-z, 0-9, - and _",
                source.id
            )));
        }
        if !ids.insert(source.id.as_str()) {
            return Err(FollowError::Invalid(format!(
                "source {} is listed twice",
                source.id
            )));
        }
        plan(source)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
