//! What a run sends to its tab from the backend's threads: events, the run's id or why it did
//! not start, kept until the UI thread takes them. A burst costs one wake-up of the UI thread
//! (the dirty flag), however many lines it holds.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use senvakara_app::{FlowEvent, RunEvent};

pub(super) enum Signal {
    /// An event of a recipe-style run (a Remove).
    Flow(FlowEvent),
    /// A typed event of a workflow run (ADR-036).
    Typed(RunEvent),
    /// The backend accepted the run and named it.
    Started(String),
    /// The backend refused to start it.
    Refused(String),
}

/// A cancel that is asked for before the backend has named the run is kept until it does.
#[derive(Default)]
pub(super) struct Cancel {
    run_id: Option<String>,
    requested: bool,
}

impl Cancel {
    /// The user wants the run stopped. Returns the run to stop now, if it has an id yet.
    pub(super) fn request(&mut self) -> Option<String> {
        self.requested = true;
        self.run_id.clone()
    }

    /// The backend named the run. Returns it when a cancel was already asked for.
    pub(super) fn started(&mut self, run_id: &str) -> Option<String> {
        self.run_id = Some(run_id.to_string());
        self.requested.then(|| run_id.to_string())
    }
}

pub(super) struct Shared {
    pub(super) signals: Mutex<Vec<Signal>>,
    /// Behind one lock, so a cancel and the start of the run cannot miss each other.
    pub(super) cancel: Mutex<Cancel>,
    pub(super) dirty: AtomicBool,
    pub(super) notify: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    pub(super) fn new(notify: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            signals: Mutex::new(Vec::new()),
            cancel: Mutex::new(Cancel::default()),
            dirty: AtomicBool::new(false),
            notify: Box::new(notify),
        }
    }

    /// Keeps `signal` and wakes the UI thread, once per burst.
    pub(super) fn push(&self, signal: Signal) {
        self.signals.lock().unwrap().push(signal);
        if !self.dirty.swap(true, Ordering::AcqRel) {
            (self.notify)();
        }
    }

    /// Everything that arrived since the last call. UI thread.
    pub(super) fn take(&self) -> Vec<Signal> {
        self.dirty.store(false, Ordering::Release);
        std::mem::take(&mut *self.signals.lock().unwrap())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;

    use super::*;

    #[test]
    fn a_cancel_before_the_run_has_an_id_is_sent_when_it_gets_one() {
        let mut early = Cancel::default();
        assert_eq!(early.request(), None);
        assert_eq!(early.started("run_1").as_deref(), Some("run_1"));

        let mut late = Cancel::default();
        assert_eq!(late.started("run_2"), None);
        assert_eq!(late.request().as_deref(), Some("run_2"));
    }

    #[test]
    fn a_burst_of_events_wakes_the_ui_thread_once() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let counted = wakes.clone();
        let shared = Shared::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        });
        for n in 0..500 {
            shared.push(Signal::Started(format!("line {n}")));
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert_eq!(shared.take().len(), 500);
        shared.push(Signal::Refused("again".into()));
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }
}
