//! Background polling (MON-IMPL-32, ADR-045): the second mode of the
//! scheduler, beside "section visible".
//!
//! - It runs only while the window is hidden, "keep in tray" is on and at
//!   least one app has its background switch on; showing the window, a
//!   setting that turns it off, and Quit stop it at once.
//! - It reads only the apps with the switch on, every
//!   `background_secs` (60 s by default, never under 30 s), with the
//!   budget and back-off of the visible mode.
//! - It reads only what an enabled rule needs: a component without an
//!   enabled rule on a host signal is left out, and so is a host without
//!   such a component and without an enabled host rule.
//! - A host that would need the user (no trusted host key, a host key
//!   that changed, a password or passphrase not saved, a security key) is
//!   skipped with no prompt, through the scheduler's "skipped, never
//!   prompted" path, and marked: it is left out until the next start, so
//!   a changed key is not knocked on every interval.
//! - Provider polls go through the alert engine, for the signals an
//!   enabled rule of a switched-on app needs, inside the adapters' own
//!   rate budgets and the provider cache. No token leaves the PC.
//!
//! The mode is a second [`Scheduler`] with a filtering collector, so the
//! visible mode is untouched; the two never run at once, because the
//! section cannot be on screen while the window is hidden.

mod collector;

#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

use super::collect::SshCollector;
use super::scheduler::{Budget, Collector, Scheduler};
use super::views::{LiveEvent, WatchScope};
use crate::sink::Sink;
use crate::state::{db_err, CmdResult};
use crate::App;
use collector::{needs, Filtered, Marks, Needs, NeedsFn};

/// Runs a provider poll for the given apps (blocking).
pub(crate) type PollFn = Arc<dyn Fn(BTreeSet<String>) + Send + Sync>;

/// What the background mode reads, from the settings.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Config {
    pub keep_in_tray: bool,
    pub interval: Duration,
    pub apps: BTreeSet<String>,
}

/// A host the background mode left out because it would need the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkedHost {
    pub host_id: String,
    pub reason: String,
}

/// The state of the background mode, for the settings page and the tray.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundView {
    pub running: bool,
    pub interval_secs: u64,
    pub apps: Vec<String>,
    pub marked: Vec<MarkedHost>,
}

struct Running {
    config: Config,
    scheduler: Arc<Scheduler>,
    poller: AbortHandle,
}

#[derive(Default)]
struct Inner {
    hidden: bool,
    quit: bool,
    config: Config,
    running: Option<Running>,
}

/// Starts and stops the background scheduler and provider poller.
pub(crate) struct Runner {
    rt: Handle,
    base: Arc<dyn Collector>,
    observer: Sink<LiveEvent>,
    needs: NeedsFn,
    poll: PollFn,
    budget: Budget,
    marks: Marks,
    inner: Mutex<Inner>,
}

impl Runner {
    pub(crate) fn new(
        rt: Handle,
        base: Arc<dyn Collector>,
        observer: Sink<LiveEvent>,
        needs: NeedsFn,
        poll: PollFn,
        budget: Budget,
    ) -> Arc<Runner> {
        Arc::new(Runner {
            rt,
            base,
            observer,
            needs,
            poll,
            budget,
            marks: Marks::default(),
            inner: Mutex::new(Inner::default()),
        })
    }

    /// The window was hidden to the tray or shown again.
    pub(crate) fn set_hidden(&self, hidden: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.hidden = hidden;
        self.apply(&mut inner);
    }

    /// New settings; a running mode restarts when they changed.
    pub(crate) fn configure(&self, config: Config) {
        let mut inner = self.inner.lock().unwrap();
        inner.config = config;
        self.apply(&mut inner);
    }

    /// Stops everything for good.
    pub(crate) fn quit(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.quit = true;
        self.apply(&mut inner);
    }

    pub(crate) fn view(&self) -> BackgroundView {
        let inner = self.inner.lock().unwrap();
        BackgroundView {
            running: inner.running.is_some(),
            interval_secs: inner.config.interval.as_secs(),
            apps: inner.config.apps.iter().cloned().collect(),
            marked: self
                .marks
                .lock()
                .unwrap()
                .iter()
                .map(|(host_id, reason)| MarkedHost {
                    host_id: host_id.clone(),
                    reason: reason.clone(),
                })
                .collect(),
        }
    }

    fn apply(&self, inner: &mut Inner) {
        let want = inner.hidden
            && !inner.quit
            && inner.config.keep_in_tray
            && !inner.config.apps.is_empty();
        let stale = inner
            .running
            .as_ref()
            .is_some_and(|r| !want || r.config != inner.config);
        if stale {
            if let Some(running) = inner.running.take() {
                running.scheduler.set_visible(false);
                running.poller.abort();
            }
        }
        if want && inner.running.is_none() {
            inner.running = Some(self.start(inner.config.clone()));
        }
    }

    fn start(&self, config: Config) -> Running {
        // A new start gives every marked host one more chance.
        self.marks.lock().unwrap().clear();
        let collector = Filtered {
            inner: self.base.clone(),
            needs: self.needs.clone(),
            marks: self.marks.clone(),
        };
        let budget = Budget {
            interval: config.interval,
            ..self.budget
        };
        let scheduler = Scheduler::new(self.rt.clone(), Arc::new(collector), budget);
        scheduler.set_observer(self.observer.clone());
        scheduler.set_visible(true);
        for app_id in &config.apps {
            // The observer hears every read; the watch only says what to
            // read.
            let quiet: Sink<LiveEvent> = Arc::new(|_| true);
            scheduler.watch(
                WatchScope::App {
                    app_id: app_id.clone(),
                },
                quiet,
            );
        }
        let poll = self.poll.clone();
        let apps = config.apps.clone();
        let interval = scheduler.budget().interval;
        let poller = self.rt.spawn(async move {
            loop {
                let poll = poll.clone();
                let apps = apps.clone();
                let _ = tokio::task::spawn_blocking(move || poll(apps)).await;
                tokio::time::sleep(interval).await;
            }
        });
        Running {
            config,
            scheduler,
            poller: poller.abort_handle(),
        }
    }
}

/// The background mode inside `monitoring::Service`.
#[derive(Default)]
pub(crate) struct State {
    runner: OnceLock<Arc<Runner>>,
    quit: AtomicBool,
}

/// Reads the background settings from the database.
fn config(app: &App) -> CmdResult<Config> {
    let db = app.state.db.lock().unwrap();
    let row = db.alert_settings().map_err(|e| db_err("monitoring", e))?;
    let apps = db.background_apps().map_err(|e| db_err("monitoring", e))?;
    Ok(Config {
        keep_in_tray: row.keep_in_tray,
        interval: Duration::from_secs(u64::from(
            row.background_secs
                .max(senvakara_storage::MIN_BACKGROUND_SECS),
        )),
        apps: apps.into_iter().collect(),
    })
}

fn runner(app: &Arc<App>) -> &Arc<Runner> {
    app.monitor.service.background.runner.get_or_init(|| {
        let weak = Arc::downgrade(app);
        let wanted: NeedsFn = Arc::new(move |apps: &BTreeSet<String>| match weak.upgrade() {
            Some(app) => needs(&app, apps),
            None => Needs::default(),
        });
        let weak = Arc::downgrade(app);
        let poll: PollFn = Arc::new(move |apps: BTreeSet<String>| {
            if let Some(app) = weak.upgrade() {
                let only: HashSet<String> = apps.into_iter().collect();
                super::alerts::poll_providers(&app, Some(&only));
                super::hub::sync_soon(&app);
            }
        });
        Runner::new(
            app.rt.clone(),
            Arc::new(SshCollector::new(app)),
            super::alerts::observer(app),
            wanted,
            poll,
            app.monitor.service.budget(app),
        )
    })
}

/// Hands changed settings to a background mode that exists.
pub(crate) fn reload(app: &App) {
    if let Some(runner) = app.monitor.service.background.runner.get() {
        if let Ok(config) = config(app) {
            runner.configure(config);
        }
    }
}

impl App {
    /// The desktop calls this when the window is hidden to the tray
    /// (`true`) or shown again (`false`). Does nothing after Quit.
    pub fn monitoring_set_window_hidden(self: &Arc<Self>, hidden: bool) -> CmdResult<()> {
        let service = &self.monitor.service;
        if service.background.quit.load(Ordering::SeqCst) {
            return Ok(());
        }
        let runner = runner(self);
        runner.configure(config(self)?);
        runner.set_hidden(hidden);
        Ok(())
    }

    /// Quit: stops the background mode and every live read for good.
    pub fn monitoring_quit(&self) {
        let service = &self.monitor.service;
        service.background.quit.store(true, Ordering::SeqCst);
        if let Some(runner) = service.background.runner.get() {
            runner.quit();
        }
        if let Some(scheduler) = service.scheduler.get() {
            scheduler.set_visible(false);
        }
    }

    /// Whether the background mode runs, what it reads and which hosts it
    /// left out because they would need the user.
    pub fn monitoring_background(&self) -> CmdResult<BackgroundView> {
        match self.monitor.service.background.runner.get() {
            Some(runner) => Ok(runner.view()),
            None => {
                let config = config(self)?;
                Ok(BackgroundView {
                    running: false,
                    interval_secs: config.interval.as_secs(),
                    apps: config.apps.into_iter().collect(),
                    marked: Vec::new(),
                })
            }
        }
    }
}
