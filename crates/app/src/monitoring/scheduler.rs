//! The one owner of the Monitoring section's timers (MON-IMPL-14).
//!
//! - Reads happen only while the section is on screen
//!   ([`Scheduler::set_visible`]) and somebody watches. Leaving the section
//!   cancels every read in flight at once (its SSH exec gets the cancel
//!   switch and the task is aborted) and ends the driver loop: nothing
//!   wakes until the section comes back.
//! - One read per host per interval: the usage script of every watched
//!   component on that host plus the host snapshot, in one exec.
//! - At most [`Budget::max_concurrent`] reads run at once; a host whose
//!   read failed waits `interval * 2^failures`, at most
//!   [`Budget::max_backoff`].
//! - A host that would need the user (a password, a passphrase, a host key
//!   to trust) is never read and never prompts: its watchers get
//!   [`LiveEvent::Skipped`] with `prompted: false`.
//! - Sinks are called with no lock held; a sink that returns false ends
//!   its watch.

mod budget;

#[cfg(test)]
mod tests;

pub(crate) use budget::backoff;
pub use budget::{Budget, MIN_INTERVAL};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use senvakara_monitor_core::procfs::Metrics;
use senvakara_monitor_core::scan::{parse_usage, usage_script, Locator};
use tokio::runtime::Handle;
use tokio::sync::{watch, Notify, Semaphore};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::live::{measure, Previous};
use super::views::{ComponentUse, LiveEvent, WatchId, WatchScope};
use crate::sink::Sink;

/// One host to read and the components on it, by component id.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HostPlan {
    pub host_id: String,
    pub components: Vec<(String, Locator)>,
}

/// Whether a host can be read without the user.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Access {
    Ready,
    /// Reading would need the user; the reason says what.
    NeedsUser(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ReadError {
    NeedsUser(String),
    Failed(String),
}

pub(crate) type ReadFuture = Pin<Box<dyn Future<Output = Result<String, ReadError>> + Send>>;

/// Where the scheduler gets its plan and its reads: SSH in the app, a
/// fake in the tests.
pub(crate) trait Collector: Send + Sync + 'static {
    fn plan(&self, scope: &WatchScope) -> Vec<HostPlan>;
    fn access(&self, host_id: &str) -> Access;
    /// Runs `script` on the host and returns its output. Must stop when
    /// `cancel` turns true. Called under the scheduler's lock: it only
    /// builds the future, which does nothing until it is polled.
    fn read(&self, host_id: &str, script: String, cancel: watch::Receiver<bool>) -> ReadFuture;
}

struct Watcher {
    scope: WatchScope,
    sink: Sink<LiveEvent>,
    hosts: HashSet<String>,
    components: HashSet<String>,
}

#[derive(Default)]
struct HostJob {
    next_due: Option<Instant>,
    failures: u32,
    task: Option<AbortHandle>,
    previous: Previous,
}

/// The newest values, kept for the summaries.
#[derive(Default)]
pub(crate) struct Latest {
    pub uses: HashMap<String, ComponentUse>,
    pub metrics: HashMap<String, Metrics>,
    /// The last skip or failure of a host, until a read works.
    pub notes: HashMap<String, String>,
}

struct Inner {
    budget: Budget,
    visible: bool,
    next_watch: u64,
    watchers: HashMap<u64, Watcher>,
    hosts: HashMap<String, HostJob>,
    driver: Option<AbortHandle>,
    cancel: watch::Sender<bool>,
    latest: Latest,
    /// Hears every host outcome, unfiltered (the alert engine).
    observer: Option<Sink<LiveEvent>>,
}

/// The delivery id of the observer; watch ids start at 1.
const OBSERVER: u64 = 0;

pub(crate) struct Scheduler {
    rt: Handle,
    collector: Arc<dyn Collector>,
    permits: Arc<Semaphore>,
    wake: Notify,
    inner: Mutex<Inner>,
    me: Weak<Scheduler>,
    /// Whether the section is on screen, for the log tails and searches
    /// that end when it leaves (MON-IMPL-17, 18).
    shown: watch::Sender<bool>,
}

type Delivery = Vec<(u64, Sink<LiveEvent>, LiveEvent)>;

impl Scheduler {
    pub(crate) fn new(rt: Handle, collector: Arc<dyn Collector>, budget: Budget) -> Arc<Self> {
        let budget = budget.clamped();
        Arc::new_cyclic(|me| Scheduler {
            rt,
            collector,
            permits: Arc::new(Semaphore::new(budget.max_concurrent)),
            wake: Notify::new(),
            inner: Mutex::new(Inner {
                budget,
                visible: false,
                next_watch: 1,
                watchers: HashMap::new(),
                hosts: HashMap::new(),
                driver: None,
                cancel: watch::channel(false).0,
                latest: Latest::default(),
                observer: None,
            }),
            me: me.clone(),
            shown: watch::channel(false).0,
        })
    }

    pub(crate) fn budget(&self) -> Budget {
        self.inner.lock().unwrap().budget
    }

    /// Sets the budget. The concurrency cap only grows while running.
    pub(crate) fn set_budget(&self, budget: Budget) -> Budget {
        let budget = budget.clamped();
        let mut inner = self.inner.lock().unwrap();
        let grow = budget
            .max_concurrent
            .saturating_sub(inner.budget.max_concurrent);
        self.permits.add_permits(grow);
        inner.budget.interval = budget.interval;
        inner.budget.max_backoff = budget.max_backoff;
        inner.budget.read_timeout = budget.read_timeout;
        inner.budget.max_concurrent = inner.budget.max_concurrent.max(budget.max_concurrent);
        inner.budget
    }

    /// The section came on screen or left it.
    pub(crate) fn set_visible(&self, visible: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.visible = visible;
        self.shown.send_replace(visible);
        if visible {
            self.ensure_driver(&mut inner);
        } else {
            stop_all(&mut inner);
        }
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.inner.lock().unwrap().visible
    }

    /// Turns false when the section leaves the screen.
    pub(crate) fn shown(&self) -> watch::Receiver<bool> {
        self.shown.subscribe()
    }

    pub(crate) fn watch(&self, scope: WatchScope, sink: Sink<LiveEvent>) -> WatchId {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.next_watch;
        inner.next_watch += 1;
        inner.watchers.insert(
            id,
            Watcher {
                scope,
                sink,
                hosts: HashSet::new(),
                components: HashSet::new(),
            },
        );
        self.ensure_driver(&mut inner);
        drop(inner);
        self.wake.notify_one();
        WatchId(id)
    }

    pub(crate) fn unwatch(&self, id: WatchId) {
        let mut inner = self.inner.lock().unwrap();
        inner.watchers.remove(&id.0);
        if inner.watchers.is_empty() {
            stop_all(&mut inner);
        }
    }

    /// Sets the sink that hears every host outcome of every read.
    pub(crate) fn set_observer(&self, sink: Sink<LiveEvent>) {
        self.inner.lock().unwrap().observer = Some(sink);
    }

    /// Reads the newest values under the lock.
    pub(crate) fn latest<T>(&self, f: impl FnOnce(&Latest) -> T) -> T {
        f(&self.inner.lock().unwrap().latest)
    }

    fn ensure_driver(&self, inner: &mut Inner) {
        if !inner.visible || inner.watchers.is_empty() {
            return;
        }
        if inner.driver.as_ref().is_some_and(|d| !d.is_finished()) {
            return;
        }
        if *inner.cancel.borrow() {
            inner.cancel = watch::channel(false).0;
        }
        let me = self.me.clone();
        let task = self.rt.spawn(async move {
            loop {
                let Some(scheduler) = me.upgrade() else {
                    return;
                };
                let Some(wait) = scheduler.tick() else { return };
                let sleep = tokio::time::sleep(wait);
                tokio::select! {
                    _ = sleep => {}
                    _ = scheduler.wake.notified() => {}
                }
            }
        });
        inner.driver = Some(task.abort_handle());
    }

    /// One pass of the driver: starts the reads that are due and returns
    /// how long to sleep, or `None` when the driver should end.
    fn tick(&self) -> Option<Duration> {
        let scopes: Vec<(u64, WatchScope)> = {
            let mut inner = self.inner.lock().unwrap();
            if !inner.visible || inner.watchers.is_empty() {
                inner.driver = None;
                return None;
            }
            inner
                .watchers
                .iter()
                .map(|(id, w)| (*id, w.scope.clone()))
                .collect()
        };
        // The plan reads the database: no lock held.
        let mut plans: BTreeMap<String, Vec<(String, Locator)>> = BTreeMap::new();
        let mut covered: Vec<(u64, HashSet<String>, HashSet<String>)> = Vec::new();
        for (id, scope) in &scopes {
            let mut hosts = HashSet::new();
            let mut components = HashSet::new();
            for plan in self.collector.plan(scope) {
                let entry = plans.entry(plan.host_id.clone()).or_default();
                for (component, locator) in plan.components {
                    components.insert(component.clone());
                    if !entry.iter().any(|(seen, _)| *seen == component) {
                        entry.push((component, locator));
                    }
                }
                hosts.insert(plan.host_id);
            }
            covered.push((*id, hosts, components));
        }
        let now = Instant::now();
        let due: Vec<String> = {
            let mut inner = self.inner.lock().unwrap();
            for (id, hosts, components) in covered {
                if let Some(w) = inner.watchers.get_mut(&id) {
                    w.hosts = hosts;
                    w.components = components;
                }
            }
            // A host nobody watches any more is dropped, its read too.
            inner.hosts.retain(|host, job| {
                let keep = plans.contains_key(host);
                if !keep {
                    if let Some(task) = job.task.take() {
                        task.abort();
                    }
                }
                keep
            });
            plans
                .keys()
                .filter(|host| {
                    let job = inner.hosts.entry((*host).clone()).or_default();
                    job.task.is_none() && job.next_due.is_none_or(|due| due <= now)
                })
                .cloned()
                .collect()
        };
        // The access check may read a key file: no lock held.
        let access: Vec<(String, Access)> = due
            .into_iter()
            .map(|host| {
                let access = self.collector.access(&host);
                (host, access)
            })
            .collect();
        let mut delivery: Delivery = Vec::new();
        let wait = {
            let mut inner = self.inner.lock().unwrap();
            if !inner.visible {
                return None;
            }
            let interval = inner.budget.interval;
            for (host, access) in access {
                match access {
                    Access::Ready => {
                        let components = plans.remove(&host).unwrap_or_default();
                        self.start(&mut inner, host, components);
                    }
                    Access::NeedsUser(reason) => {
                        if let Some(job) = inner.hosts.get_mut(&host) {
                            job.next_due = Some(now + interval);
                        }
                        skipped(&mut inner, &host, reason, &mut delivery);
                    }
                }
            }
            let next = inner
                .hosts
                .values()
                .filter(|job| job.task.is_none())
                .filter_map(|job| job.next_due)
                .min()
                .map_or(interval, |due| due.saturating_duration_since(now));
            next.clamp(Duration::from_millis(10), interval)
        };
        self.deliver(delivery);
        Some(wait)
    }

    fn start(&self, inner: &mut Inner, host: String, components: Vec<(String, Locator)>) {
        let mut targets: Vec<Locator> = Vec::new();
        for (_, locator) in &components {
            if !targets.contains(locator) {
                targets.push(locator.clone());
            }
        }
        let script = usage_script(&targets);
        let cancel = inner.cancel.subscribe();
        let timeout = inner.budget.read_timeout;
        let read = self.collector.read(&host, script, cancel);
        let permits = self.permits.clone();
        let me = self.me.clone();
        let task_host = host.clone();
        let task = self.rt.spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return;
            };
            let started = Instant::now();
            let result = match tokio::time::timeout(timeout, read).await {
                Ok(result) => result,
                Err(_) => Err(ReadError::Failed("The host did not answer in time".into())),
            };
            if let Some(scheduler) = me.upgrade() {
                scheduler.finish(&task_host, &targets, &components, started, result);
            }
        });
        if let Some(job) = inner.hosts.get_mut(&host) {
            job.task = Some(task.abort_handle());
        }
    }

    fn finish(
        &self,
        host: &str,
        targets: &[Locator],
        components: &[(String, Locator)],
        started: Instant,
        result: Result<String, ReadError>,
    ) {
        let mut delivery: Delivery = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap();
            let budget = inner.budget;
            let visible = inner.visible;
            let Some(job) = inner.hosts.get_mut(host) else {
                return;
            };
            job.task = None;
            if !visible {
                return;
            }
            match result {
                Ok(text) => {
                    job.failures = 0;
                    job.next_due = Some(started + budget.interval);
                    let read = parse_usage(&text, targets);
                    let (metrics, values) = measure(&mut job.previous, &read, targets);
                    let uses: Vec<ComponentUse> = components
                        .iter()
                        .filter_map(|(component, locator)| {
                            let index = targets.iter().position(|t| t == locator)?;
                            let mut value = values.get(index)?.clone();
                            value.component_id = component.clone();
                            value.host_id = host.to_string();
                            Some(value)
                        })
                        .collect();
                    let latest = &mut inner.latest;
                    latest.notes.remove(host);
                    latest.metrics.insert(host.to_string(), metrics.clone());
                    for value in &uses {
                        latest
                            .uses
                            .insert(value.component_id.clone(), value.clone());
                    }
                    for (id, w) in &inner.watchers {
                        if !w.hosts.contains(host) {
                            continue;
                        }
                        let event = LiveEvent::Read {
                            host_id: host.to_string(),
                            metrics: metrics.clone(),
                            components: uses
                                .iter()
                                .filter(|u| w.components.contains(&u.component_id))
                                .cloned()
                                .collect(),
                        };
                        delivery.push((*id, w.sink.clone(), event));
                    }
                    if let Some(observer) = &inner.observer {
                        let event = LiveEvent::Read {
                            host_id: host.to_string(),
                            metrics,
                            components: uses,
                        };
                        delivery.push((OBSERVER, observer.clone(), event));
                    }
                }
                Err(ReadError::NeedsUser(reason)) => {
                    job.next_due = Some(Instant::now() + budget.interval);
                    skipped(&mut inner, host, reason, &mut delivery);
                }
                Err(ReadError::Failed(reason)) => {
                    job.failures = job.failures.saturating_add(1);
                    let wait = backoff(&budget, job.failures);
                    job.next_due = Some(Instant::now() + wait);
                    inner.latest.notes.insert(host.to_string(), reason.clone());
                    for (id, w) in &inner.watchers {
                        if w.hosts.contains(host) {
                            let event = LiveEvent::Failed {
                                host_id: host.to_string(),
                                reason: reason.clone(),
                                retry_in_secs: wait.as_secs(),
                            };
                            delivery.push((*id, w.sink.clone(), event));
                        }
                    }
                    if let Some(observer) = &inner.observer {
                        let event = LiveEvent::Failed {
                            host_id: host.to_string(),
                            reason,
                            retry_in_secs: wait.as_secs(),
                        };
                        delivery.push((OBSERVER, observer.clone(), event));
                    }
                }
            }
        }
        self.deliver(delivery);
        self.wake.notify_one();
    }

    /// Calls the sinks with no lock held and ends the watches whose
    /// viewer is gone.
    fn deliver(&self, delivery: Delivery) {
        let mut gone = Vec::new();
        for (id, sink, event) in delivery {
            if !sink(event) && id != OBSERVER {
                gone.push(id);
            }
        }
        for id in gone {
            self.unwatch(WatchId(id));
        }
    }
}

fn skipped(inner: &mut Inner, host: &str, reason: String, delivery: &mut Delivery) {
    inner.latest.notes.insert(host.to_string(), reason.clone());
    for (id, w) in &inner.watchers {
        if w.hosts.contains(host) {
            let event = LiveEvent::Skipped {
                host_id: host.to_string(),
                reason: reason.clone(),
                prompted: false,
            };
            delivery.push((*id, w.sink.clone(), event));
        }
    }
    if let Some(observer) = &inner.observer {
        let event = LiveEvent::Skipped {
            host_id: host.to_string(),
            reason,
            prompted: false,
        };
        delivery.push((OBSERVER, observer.clone(), event));
    }
}

/// Cancels every read in flight and ends the driver.
fn stop_all(inner: &mut Inner) {
    let _ = inner.cancel.send(true);
    for job in inner.hosts.values_mut() {
        if let Some(task) = job.task.take() {
            task.abort();
        }
        // The next read after coming back starts at once, and its rates
        // do not span the time nobody looked.
        job.next_due = None;
        job.previous = Previous::default();
    }
    if let Some(driver) = inner.driver.take() {
        driver.abort();
    }
    // Values of a section nobody looks at would only go stale.
    inner.latest = Latest::default();
}
