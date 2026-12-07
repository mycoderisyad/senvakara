//! A Remote Desktop host inside a tab ("Open here"), through the embedded client and its
//! helper process (ADR-041, DESK-IMPL-01, proof of concept). Opening the host in Windows' own
//! client (`host_action` "rdp", ADR-026) stays the default and is offered whenever this fails.
//!
//! Trust works like an SSH host key: before anything else the host's certificate is read
//! without any credential and shown to the user; only after it was accepted is the password
//! asked for and a connection made. A certificate that changed is shown next to the trusted
//! one and never replaces it unless the user says so. The steps are a state machine without
//! I/O ([`flow`]); `session.rs` carries out what it asks for and `dialog.rs` shows its
//! questions, one at a time.
//!
//! A typed password lives in wiped memory ([`senvakara_app::Secret`]) from the dialog to the
//! backend call. It is never logged and never kept in a UI property: the dialog's field is
//! emptied when it is submitted or dismissed.
//!
//! Limits of the proof of concept: the desktop gets the size of the pane once and is scaled
//! afterwards, not resized; no clipboard, sound or drives.

mod dialog;
mod flow;
mod session;
mod text;

pub use text::{fingerprint_groups, security_label};

use std::cell::{Cell, RefCell};

use senvakara_app::{RdpSecurity, Secret};

use flow::{Flow, Purpose};

/// One flow: a tab that shows a host ("Open here"), or a certificate check without a tab.
// No `Debug`: the passwords must not be printable.
struct Entry {
    /// The pane's id for a tab; an id of its own for a check.
    id: i32,
    host_id: String,
    /// The host's name and `address:port`, as the dialogs and the pane show them.
    name: String,
    endpoint: String,
    user: String,
    flow: Flow,
    /// Counts probes and connections: an answer to an older one is dropped.
    attempt: u32,
    /// The password just typed, until the connection that uses it is started.
    typed: Option<Secret>,
    /// The typed password, kept until the host accepted it, when the user asked to remember
    /// it. A refused password is never saved.
    remember: Option<Secret>,
    /// How the running session is secured, for the pane's header.
    security: Option<RdpSecurity>,
    /// The picture area this pane's view last reported, in logical pixels, and the window's
    /// size at that moment.
    area: Option<(f32, f32, (u32, u32))>,
}

impl Entry {
    fn next_attempt(&mut self) -> u32 {
        self.attempt = self.attempt.wrapping_add(1);
        self.attempt
    }
}

/// The embedded Remote Desktop flows that are under way.
#[derive(Default)]
pub struct State {
    flows: RefCell<Vec<Entry>>,
    /// The flow whose question the dialog shows.
    shown: Cell<Option<i32>>,
    /// The size of the desktop view's picture area in logical pixels, as it last reported it,
    /// and the window's size at that moment: after the window changed the report is stale.
    area: Cell<(f32, f32)>,
    area_window: Cell<(u32, u32)>,
}

impl State {
    /// Run `f` on the flow `id`. `f` must not start or end flows.
    fn with<R>(&self, id: i32, f: impl FnOnce(&mut Entry) -> R) -> Option<R> {
        let mut flows = self.flows.borrow_mut();
        flows.iter_mut().find(|entry| entry.id == id).map(f)
    }

    fn add(&self, id: i32, host: &senvakara_app::HostView, purpose: Purpose) {
        let rdp = host.rdp.as_ref();
        self.flows.borrow_mut().push(Entry {
            id,
            host_id: host.id.clone(),
            name: host.display_name.clone(),
            endpoint: rdp
                .map(|rdp| format!("{}:{}", rdp.address, rdp.port))
                .unwrap_or_default(),
            user: rdp.map(|rdp| rdp.username.clone()).unwrap_or_default(),
            flow: Flow::new(purpose),
            attempt: 0,
            typed: None,
            remember: None,
            security: None,
            area: None,
        });
    }

    /// Forget the flow `id`; its passwords are wiped as they are dropped.
    fn remove(&self, id: i32) {
        self.flows.borrow_mut().retain(|entry| entry.id != id);
    }
}
