//! Live values: telling the scheduler when the section is on screen, the watches, and what
//! their events leave behind for the views.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use senvakara_app::monitoring::{ComponentRecord, ComponentUse, LiveEvent, UseState, WatchScope};
use senvakara_app::{Metrics, Sink};
use slint::ComponentHandle;

use crate::{App, Nav};

use super::ring::{app_key, Rings, Sample};
use super::status::HostNote;
use super::{now_ms, Page};

/// One event of a watch, as its sink queued it.
pub(super) struct Arrival {
    /// When the event arrived, in Unix milliseconds.
    pub(super) at_ms: i64,
    /// From a watch of the Hosts page: only the host's own metrics count, its components
    /// already arrive through the watch of every app.
    pub(super) host_only: bool,
    pub(super) event: LiveEvent,
}

/// Where the sinks, called on backend threads, leave events for the UI thread.
#[derive(Default)]
pub(super) struct Inbox {
    arrivals: Mutex<Vec<Arrival>>,
    /// A drain is already queued on the UI thread.
    dirty: AtomicBool,
    /// Bumped whenever the section opens or closes: a sink of an earlier opening ends its
    /// watch by answering false.
    generation: AtomicU64,
}

/// What the watches delivered since the section opened.
#[derive(Default)]
pub(super) struct Live {
    /// The newest values per component id.
    pub(super) latest: HashMap<String, ComponentUse>,
    /// The newest metrics per host id.
    pub(super) metrics: HashMap<String, Metrics>,
    /// Why a host is not read now; gone again with its next good read.
    pub(super) notes: HashMap<String, HostNote>,
    pub(super) rings: Rings,
}

impl Live {
    /// Take in one event. A read replaces the host's note and adds a sample per component;
    /// a host that was skipped or failed keeps no values of an earlier read, so its
    /// components say why they have none instead of showing stale numbers.
    pub(super) fn apply(&mut self, arrival: Arrival) {
        match arrival.event {
            LiveEvent::Read {
                host_id,
                metrics,
                components,
            } => {
                self.notes.remove(&host_id);
                self.metrics.insert(host_id, metrics);
                if arrival.host_only {
                    return;
                }
                for latest in components {
                    self.rings
                        .push(&latest.component_id, Sample::of(arrival.at_ms, &latest));
                    self.latest.insert(latest.component_id.clone(), latest);
                }
            }
            LiveEvent::Skipped {
                host_id, reason, ..
            } => self.host_lost(host_id, HostNote::Skipped(reason)),
            LiveEvent::Failed {
                host_id,
                reason,
                retry_in_secs,
            } => self.host_lost(
                host_id,
                HostNote::Failed {
                    reason,
                    retry_in_secs,
                },
            ),
        }
    }

    fn host_lost(&mut self, host_id: String, note: HostNote) {
        self.metrics.remove(&host_id);
        self.latest.retain(|_, latest| latest.host_id != host_id);
        self.notes.insert(host_id, note);
    }

    /// Add the totals of every app at `at_ms` to its ring: the sum over the newest values of
    /// its measured components.
    pub(super) fn push_totals(&mut self, at_ms: i64, components: &[ComponentRecord]) {
        let mut by_app: HashMap<&str, Vec<&ComponentUse>> = HashMap::new();
        for component in components {
            let entry = by_app.entry(component.app_id.as_str()).or_default();
            if let Some(latest) = self.latest.get(&component.id) {
                if latest.state == UseState::Measured {
                    entry.push(latest);
                }
            }
        }
        let totals: Vec<(String, Sample)> = by_app
            .into_iter()
            .map(|(app, latest)| (app_key(app), Sample::total(at_ms, latest)))
            .collect();
        for (key, sample) in totals {
            self.rings.push(&key, sample);
        }
    }

    /// Forget what belongs to a component or an app that is gone.
    pub(super) fn keep_only(&mut self, components: &[ComponentRecord]) {
        self.latest
            .retain(|id, _| components.iter().any(|component| component.id == *id));
        self.rings.retain(|key| {
            components
                .iter()
                .any(|component| component.id == key || app_key(&component.app_id) == key)
        });
    }

    /// The section closed: nothing of it is kept.
    pub(super) fn clear(&mut self) {
        self.latest.clear();
        self.metrics.clear();
        self.notes.clear();
        self.rings.clear();
    }
}

/// A sink for a watch: it queues the event and wakes the UI thread once per burst.
fn sink(inbox: &Arc<Inbox>, host_only: bool) -> Sink<LiveEvent> {
    let inbox = inbox.clone();
    let generation = inbox.generation.load(Ordering::Acquire);
    Arc::new(move |event| {
        if inbox.generation.load(Ordering::Acquire) != generation {
            return false;
        }
        inbox.arrivals.lock().unwrap().push(Arrival {
            at_ms: now_ms(),
            host_only,
            event,
        });
        if !inbox.dirty.swap(true, Ordering::AcqRel) {
            let _ = slint::invoke_from_event_loop(|| {
                if let Some(app) = crate::app() {
                    app.monitoring_drain();
                }
            });
        }
        true
    })
}

impl App {
    /// Whether Home shows the Monitoring section now.
    fn monitoring_in_front(&self) -> bool {
        self.active.get() < 0
            && self
                .ui
                .upgrade()
                .is_some_and(|ui| ui.global::<Nav>().get_section() == "monitoring")
    }

    /// Start or stop reading to match what is on screen. Called whenever the section, the tab
    /// in front or the window's minimised or hidden state changes.
    pub(crate) fn monitoring_sync(self: &Rc<Self>) {
        let shown = self.monitoring_in_front();
        if shown != self.mon.shown.get() {
            if shown {
                self.monitoring_opened();
            } else {
                self.monitoring_closed();
            }
        }
        let visible = shown && !self.window_out_of_sight();
        if visible != self.mon.visible.replace(visible) {
            // A window that is minimised or hidden behind the tray icon pauses the reads; the
            // live window is kept and shows the gap.
            let _ = self.backend.monitoring_set_visible(visible);
        }
        self.monitoring_clock_sync();
    }

    fn monitoring_opened(self: &Rc<Self>) {
        self.mon.shown.set(true);
        self.mon.inbox.generation.fetch_add(1, Ordering::AcqRel);
        let watch = self
            .backend
            .monitoring_watch(WatchScope::AllApps, sink(&self.mon.inbox, false));
        self.mon.watch.set(watch.ok());
        self.monitoring_watch_hosts();
        self.monitoring_publish();
        self.monitoring_reload();
        // The pickers of "Add components" and the Connections page list what is stored now.
        self.monitoring_connections_reload();
        self.monitoring_badges_refresh();
    }

    /// The section left the screen: the watches end and the live window is forgotten, as the
    /// backend forgets its newest values.
    fn monitoring_closed(self: &Rc<Self>) {
        self.mon.shown.set(false);
        self.mon.inbox.generation.fetch_add(1, Ordering::AcqRel);
        self.mon.inbox.arrivals.lock().unwrap().clear();
        if let Some(watch) = self.mon.watch.take() {
            let _ = self.backend.monitoring_unwatch(watch);
        }
        self.monitoring_unwatch_hosts();
        self.mon.live.borrow_mut().clear();
        self.monitoring_charts_drop();
        self.monitoring_logs_leave();
        self.monitoring_access_leave();
        self.monitoring_security_leave();
        self.monitoring_deploys_leave();
        self.monitoring_uptime_leave();
        self.monitoring_errors_leave();
        self.monitoring_alerts_leave();
        self.mon.alerts.forget_landing();
        self.monitoring_dialog_close();
    }

    /// The app is quitting: nothing may keep reading a host.
    pub(crate) fn monitoring_exit(self: &Rc<Self>) {
        if self.mon.shown.get() {
            self.monitoring_closed();
        }
        self.mon.visible.set(false);
        self.mon.clock.stop();
        let _ = self.backend.monitoring_set_visible(false);
    }

    fn monitoring_unwatch_hosts(&self) {
        for watch in self.mon.host_watches.borrow_mut().drain(..) {
            let _ = self.backend.monitoring_unwatch(watch);
        }
    }

    /// Watch every SSH host while the Hosts page is shown, so a host without a component of
    /// any app still shows its own metrics; drop those watches on every other page.
    pub(super) fn monitoring_watch_hosts(self: &Rc<Self>) {
        self.monitoring_unwatch_hosts();
        if !self.mon.shown.get() || *self.mon.page.borrow() != Page::Hosts {
            return;
        }
        let watches: Vec<_> = self
            .mon
            .hosts
            .borrow()
            .iter()
            .filter_map(|host| {
                let scope = WatchScope::Host {
                    host_id: host.host_id.clone(),
                };
                self.backend
                    .monitoring_watch(scope, sink(&self.mon.inbox, true))
                    .ok()
            })
            .collect();
        *self.mon.host_watches.borrow_mut() = watches;
    }

    /// Take in what the sinks queued, then read the sums again and redraw.
    pub(super) fn monitoring_drain(self: &Rc<Self>) {
        self.mon.inbox.dirty.store(false, Ordering::Release);
        let arrivals = std::mem::take(&mut *self.mon.inbox.arrivals.lock().unwrap());
        if !self.mon.shown.get() || arrivals.is_empty() {
            return;
        }
        {
            let mut live = self.mon.live.borrow_mut();
            let values = arrivals.iter().any(|arrival| !arrival.host_only);
            for arrival in arrivals {
                live.apply(arrival);
            }
            if values {
                live.push_totals(now_ms(), &self.mon.components.borrow());
            }
        }
        self.monitoring_reload();
    }
}

#[cfg(test)]
mod tests;
