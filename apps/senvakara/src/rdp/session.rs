//! Carrying out what a flow asks for: the tab, the probe, the pin, the connection and what the
//! pane shows meanwhile. Everything here runs on the UI thread; the helper is spoken to through
//! the backend, off it.

use std::rc::Rc;
use std::sync::Arc;

use senvakara_app::{HostView, RdpConnect, RdpEnd, RdpEvent, RdpSecurity, RdpSession, Sink};
use slint::{ComponentHandle, Model, SharedString};

use crate::desktop::{self, DesktopPane};
use crate::inventory::friendly;
use crate::{notifier, App, Desktop, MainWindow, Pane, TabInfo};

use super::flow::{Effect, Event, Purpose, Step};
use super::text::security_label;

/// The tab strip (46 px), the view's header (44 px) and the margin around the picture (8 px a
/// side): what the window is taller and wider than the picture, for a tab that was not laid
/// out yet.
const CHROME: (f32, f32) = (16.0, 106.0);

/// How long a new workspace panel waits before its flow starts: long enough for the panel to
/// be laid out and to report its size.
const PANEL_LAYOUT: std::time::Duration = std::time::Duration::from_millis(80);

/// What the pane says while the flow is at `step`, or "" when the picture or the end speaks.
fn progress(step: &Step, endpoint: &str) -> String {
    match step {
        Step::Probing => format!("Reading the certificate of {endpoint}"),
        Step::AskTrust(_) | Step::AskReplace { .. } | Step::Matches(_) | Step::Pinning => {
            "Waiting for you to check the certificate".to_string()
        }
        Step::AskPassword { .. } => "Waiting for the password".to_string(),
        Step::Connecting => format!("Connecting to {endpoint}"),
        Step::Live | Step::Ended(_) => String::new(),
    }
}

/// Whether a session that connected with `security` proves the password was right. With NLA
/// the host checked it before the session began. With TLS only the host shows its own sign-in
/// screen inside the picture, so a session also starts with a wrong password.
fn proves_password(security: RdpSecurity) -> bool {
    security == RdpSecurity::Nla
}

impl App {
    /// Wire the desktop view's Remote Desktop buttons and the dialog. Called once at startup.
    pub(crate) fn init_rdp(self: &Rc<Self>, ui: &MainWindow) {
        let remote = ui.global::<Desktop>();
        remote.on_save_password({
            let app = self.clone();
            move |id| app.rdp_save_offer_answer(id, true)
        });
        remote.on_discard_password({
            let app = self.clone();
            move |id| app.rdp_save_offer_answer(id, false)
        });
        remote.on_reconnect({
            let app = self.clone();
            move |id| app.rdp_start(id)
        });
        remote.on_open_external({
            let app = self.clone();
            move |id| app.rdp_open_external(id)
        });
        remote.on_area({
            let app = self.clone();
            move |id, width, height, panel| {
                let Some(ui) = app.ui.upgrade() else { return };
                if width <= 0.0 || height <= 0.0 {
                    return;
                }
                let window = ui.window().size();
                let window = (window.width, window.height);
                app.rdp
                    .with(id, |entry| entry.area = Some((width, height, window)));
                // What a tab measures also serves the next tab, before that one is laid out.
                if !panel {
                    app.rdp.area.set((width, height));
                    app.rdp.area_window.set(window);
                }
            }
        });
        self.init_rdp_dialog(ui);
    }

    fn rdp_pane<R>(&self, id: i32, f: impl FnOnce(&DesktopPane) -> R) -> Option<R> {
        self.with_pane(id, |pane, _| match pane {
            Pane::Desktop(pane) if pane.is_embedded() => Some(f(pane)),
            _ => None,
        })
        .flatten()
    }

    /// "Open here": a tab for the host at once, which shows how far the flow is.
    pub(crate) fn rdp_open_here(self: &Rc<Self>, host: &HostView) {
        if host.rdp.is_none() {
            return;
        }
        let id = self.take_id();
        let hue = self.inv.hue(&host.id);
        let pane = DesktopPane::embedded(id, host.display_name.clone(), hue, notifier(id));
        self.sessions.borrow_mut().push(Pane::Desktop(pane));
        self.tabs.push(TabInfo {
            id,
            kind: "desktop".into(),
            title: format!("{} desktop", host.display_name).into(),
            detail: SharedString::new(),
            hue,
            exited: false,
        });
        self.rdp.add(id, host, Purpose::Connect);
        self.select(self.tabs.row_count() as i32 - 1);
        self.rdp_start(id);
    }

    /// A workspace panel for the host: the pane and its flow, not started yet. The caller puts
    /// the pane into its panel and calls [`Self::rdp_panel_start`], or drops it.
    pub(crate) fn rdp_panel(&self, id: i32, host: &HostView) -> Option<DesktopPane> {
        host.rdp.as_ref()?;
        let hue = self.inv.hue(&host.id);
        let pane = DesktopPane::embedded(id, host.display_name.clone(), hue, notifier(id));
        self.rdp.add(id, host, Purpose::Connect);
        Some(pane)
    }

    /// Start the flow of a panel once the panel was laid out, so the desktop is asked for in
    /// the panel's size and not the window's.
    pub(crate) fn rdp_panel_start(self: &Rc<Self>, id: i32) {
        let app = self.clone();
        slint::Timer::single_shot(PANEL_LAYOUT, move || app.rdp_start(id));
    }

    /// Begin the flow `id`, or begin it again ("Reconnect"). Without the helper nothing is
    /// asked: the pane says so and offers Windows' own client.
    fn rdp_start(self: &Rc<Self>, id: i32) {
        // Only a flow that is over can start: a second click changes nothing.
        let over = self
            .rdp
            .with(id, |entry| matches!(entry.flow.step, Step::Ended(_)));
        if over != Some(true) {
            return;
        }
        // A few file lookups next to the executable.
        if let Err(missing) = senvakara_app::rdpembed::locate_helper() {
            self.rdp
                .with(id, |entry| entry.flow.stop(missing.message()));
            return self.rdp_settle(id);
        }
        self.rdp_step(id, Event::Start);
    }

    /// "Check certificate": read what the host presents and compare it with what is trusted.
    pub(crate) fn rdp_check(self: &Rc<Self>, host: &HostView) {
        let running = self
            .rdp
            .flows
            .borrow()
            .iter()
            .any(|entry| entry.host_id == host.id && entry.flow.purpose == Purpose::Check);
        if host.rdp.is_none() || running {
            return;
        }
        self.inv.set_host_error(&host.id, None);
        let id = self.take_id();
        self.rdp.add(id, host, Purpose::Check);
        self.rdp_step(id, Event::Start);
    }

    /// "Forget certificate": the next "Open here" reads and asks again.
    pub(crate) fn rdp_forget_cert(self: &Rc<Self>, host: &HostView) {
        let error = self.backend.rdp_forget_cert(&host.id).err();
        self.inv
            .set_host_error(&host.id, error.map(|error| friendly(&error)));
        self.reload();
    }

    /// "Forget saved password": the one the embedded client keeps, not the entry of Windows'
    /// own client. A host without Network Level Authentication cannot tell the app that a
    /// saved password is wrong, so this is the way to be asked again.
    pub(crate) fn rdp_forget_password(self: &Rc<Self>, host: &HostView) {
        let backend = self.backend.clone();
        let host_id = host.id.clone();
        self.run(
            async move {
                let cleared = backend.rdp_set_password(host_id.clone(), None).await;
                (host_id, cleared)
            },
            |app, (host_id, cleared)| {
                let error = cleared.err().map(|error| friendly(&error));
                app.inv.set_host_error(&host_id, error);
                app.reload();
            },
        );
    }

    /// The pane's "Open in Remote Desktop Connection": Windows' own client, in its own window.
    fn rdp_open_external(self: &Rc<Self>, id: i32) {
        let host = self.rdp.with(id, |entry| entry.host_id.clone());
        if let Some(host) = host {
            self.host_action(&host, "rdp");
        }
    }

    /// The tab of a flow was closed: nothing of it goes on. A probe or a connection that is
    /// still starting finds no flow when it answers and is dropped, which closes it.
    pub(crate) fn rdp_pane_closed(&self, id: i32) {
        self.rdp.remove(id);
        self.rdp_dialog_sync();
    }

    /// Hand `event` to the flow `id`, do what it asks for and show where it stands.
    pub(super) fn rdp_step(self: &Rc<Self>, id: i32, event: Event) {
        let Some(host_id) = self.rdp.with(id, |entry| entry.host_id.clone()) else {
            return;
        };
        let effect = match self.backend.rdp_trust(&host_id) {
            Ok(trust) => self.rdp.with(id, |entry| entry.flow.on(event, &trust)),
            // The host is gone or the database failed: nothing can go on, a session included.
            Err(error) => {
                self.rdp_pane(id, |pane| pane.rdp_end());
                self.rdp.with(id, |entry| {
                    entry.flow.stop(friendly(&error));
                    Effect::None
                })
            }
        };
        match effect.unwrap_or(Effect::None) {
            Effect::None => {}
            Effect::Probe => self.rdp_probe(id, host_id),
            Effect::Pin { cert, replacing } => {
                // The one place a certificate is stored: the flow only asks for it after the
                // user accepted this certificate, and names the pin that is given up.
                let pinned = self
                    .backend
                    .rdp_trust_cert(&host_id, &cert, replacing.as_deref())
                    .map(drop);
                self.reload();
                return self.rdp_step(id, Event::Pinned(pinned));
            }
            Effect::Connect { saved } => self.rdp_connect(id, host_id, saved),
        }
        self.rdp_settle(id);
    }

    fn rdp_probe(self: &Rc<Self>, id: i32, host_id: String) {
        let Some(attempt) = self.rdp.with(id, |entry| entry.next_attempt()) else {
            return;
        };
        let backend = self.backend.clone();
        self.run(
            async move { backend.rdp_probe(host_id).await },
            move |app, result| {
                // The flow may be gone (tab closed, check cancelled) or have started over.
                if app.rdp.with(id, |entry| entry.attempt) == Some(attempt) {
                    app.rdp_step(id, Event::Probed(result));
                }
            },
        );
    }

    /// The desktop size to ask for: the picture area of the desktop view, or what it will be
    /// in this window when no desktop view was laid out yet.
    fn rdp_desktop_size(&self, id: i32, ui: &MainWindow) -> (u16, u16) {
        let scale = ui.window().scale_factor();
        let window = ui.window().size();
        // What this pane's own view measured wins while the window is as it was then.
        let own = self
            .rdp
            .with(id, |entry| entry.area)
            .flatten()
            .filter(|(_, _, at)| *at == (window.width, window.height));
        if let Some((width, height, _)) = own {
            return desktop::desktop_size(width, height, scale);
        }
        let (mut width, mut height) = self.rdp.area.get();
        let stale = self.rdp.area_window.get() != (window.width, window.height);
        if stale || width <= 0.0 || height <= 0.0 {
            let window = window.to_logical(scale);
            (width, height) = (window.width - CHROME.0, window.height - CHROME.1);
        }
        desktop::desktop_size(width, height, scale)
    }

    fn rdp_connect(self: &Rc<Self>, id: i32, host_id: String, saved: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let Some((attempt, typed)) = self
            .rdp
            .with(id, |entry| (entry.next_attempt(), entry.typed.take()))
        else {
            return;
        };
        let Some(feed) = self.rdp_pane(id, |pane| pane.rdp_begin(attempt)) else {
            return;
        };
        let (width, height) = self.rdp_desktop_size(id, &ui);
        // Runs on the session's reader thread: a picture goes into the pane's one slot, the
        // rest is queued for the UI thread.
        let sink: Sink<RdpEvent> = Arc::new(move |event| match event {
            RdpEvent::Frame(frame) => feed.frame(frame),
            other => {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = crate::app() {
                        app.rdp_session_event(id, attempt, other);
                    }
                });
                true
            }
        });
        let request = RdpConnect {
            host_id,
            // `None` makes the backend use the saved password.
            password: if saved { None } else { typed },
            width,
            height,
        };
        let backend = self.backend.clone();
        self.run(
            async move { backend.rdp_connect(request, sink).await },
            move |app, result| app.rdp_connect_done(id, attempt, result),
        );
    }

    /// The helper has the request (or could not be given it). A session nobody waits for any
    /// more is dropped here, which closes it.
    fn rdp_connect_done(
        self: &Rc<Self>,
        id: i32,
        attempt: u32,
        result: Result<RdpSession, RdpEnd>,
    ) {
        let waiting = self.rdp.with(id, |entry| {
            entry.attempt == attempt && matches!(entry.flow.step, Step::Connecting | Step::Live)
        });
        if waiting != Some(true) {
            return;
        }
        match result {
            Ok(session) => {
                self.rdp_pane(id, |pane| pane.rdp_attach(attempt, session));
            }
            Err(end) => self.rdp_step(id, Event::Failed(end)),
        }
    }

    /// `Connected` or `Ended` from the session of try `attempt`, queued by its reader thread.
    fn rdp_session_event(self: &Rc<Self>, id: i32, attempt: u32, event: RdpEvent) {
        if self.rdp.with(id, |entry| entry.attempt) != Some(attempt) {
            return;
        }
        match event {
            RdpEvent::Connected { security, .. } => {
                let remembered = self.rdp.with(id, |entry| {
                    entry.security = Some(security);
                    // Without NLA "connected" says nothing about the password: it stays in
                    // memory until the user has seen the desktop and says to save it.
                    let password = proves_password(security)
                        .then(|| entry.remember.take())
                        .flatten();
                    (entry.host_id.clone(), password)
                });
                // The host accepted the password: only now is it saved, if that was asked for.
                if let Some((host_id, Some(password))) = remembered {
                    self.rdp_save_password(host_id, password);
                }
                self.rdp_step(id, Event::Connected);
            }
            RdpEvent::Ended(end) => {
                self.rdp_pane(id, |pane| pane.rdp_end());
                self.rdp_step(id, Event::Failed(end));
            }
            RdpEvent::Frame(_) => {}
        }
    }

    /// Save the password the user asked to remember, after the host accepted it or the user
    /// confirmed that it signed them in.
    fn rdp_save_password(self: &Rc<Self>, host_id: String, password: senvakara_app::Secret) {
        let backend = self.backend.clone();
        self.run(
            async move {
                let saved = backend.rdp_set_password(host_id.clone(), Some(password));
                (host_id, saved.await)
            },
            |app, (host_id, saved)| {
                if let Err(error) = saved {
                    let note = format!("The password was not saved. {}", friendly(&error));
                    app.inv.set_host_error(&host_id, Some(note));
                }
                app.reload();
            },
        );
    }

    /// The pane's "Save password" or "Do not save" on a host without NLA. Either way the
    /// password leaves the flow; it is saved only while the session it opened still runs.
    fn rdp_save_offer_answer(self: &Rc<Self>, id: i32, save: bool) {
        let kept = self.rdp.with(id, |entry| {
            let password = entry.remember.take();
            let live = entry.flow.step == Step::Live;
            (entry.host_id.clone(), password.filter(|_| save && live))
        });
        if let Some((host_id, Some(password))) = kept {
            self.rdp_save_password(host_id, password);
        }
        self.rdp_settle(id);
    }

    /// Show where the flow `id` stands: in its pane, in the dialog, or (a check that failed)
    /// on the host's card. A flow without a tab is forgotten once it is over.
    fn rdp_settle(self: &Rc<Self>, id: i32) {
        let state = self.rdp.with(id, |entry| {
            let step = entry.flow.step.clone();
            // No password outlives the step that needs it.
            if step != Step::Connecting {
                entry.typed = None;
                if step != Step::Live {
                    entry.remember = None;
                }
            }
            let header = match (&step, entry.security) {
                (Step::Live, Some(security)) => format!(
                    "{}, {}, certificate pinned",
                    entry.endpoint,
                    security_label(security)
                ),
                _ => progress(&step, &entry.endpoint),
            };
            let offer = step == Step::Live && entry.remember.is_some();
            (
                entry.flow.purpose,
                step,
                header,
                entry.host_id.clone(),
                offer,
            )
        });
        let Some((purpose, step, header, host_id, offer)) = state else {
            return;
        };
        match purpose {
            Purpose::Connect => {
                self.rdp_pane(id, |pane| {
                    *pane.phase.borrow_mut() = match &step {
                        Step::Live => desktop::Phase::Connected,
                        Step::Ended(reason) => desktop::Phase::Ended(reason.clone()),
                        _ => desktop::Phase::Starting,
                    };
                    *pane.note.borrow_mut() = progress(&step, "the host");
                    *pane.detail.borrow_mut() = header;
                    pane.save_offer.set(offer);
                });
                self.refresh(id);
            }
            Purpose::Check => {
                if let Step::Ended(reason) = &step {
                    self.rdp.remove(id);
                    if !reason.is_empty() {
                        self.inv.set_host_error(&host_id, Some(reason.clone()));
                        // The error shows in the inspector of that host.
                        self.select_item("host", &host_id);
                        self.reload();
                    }
                }
            }
        }
        self.rdp_dialog_sync();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_nla_proves_a_password() {
        assert!(proves_password(RdpSecurity::Nla));
        assert!(!proves_password(RdpSecurity::Tls));
    }

    #[test]
    fn the_pane_says_what_it_waits_for() {
        let endpoint = "192.0.2.7:3389";
        assert_eq!(
            progress(&Step::Probing, endpoint),
            "Reading the certificate of 192.0.2.7:3389"
        );
        assert_eq!(
            progress(&Step::Connecting, endpoint),
            "Connecting to 192.0.2.7:3389"
        );
        let ask = Step::AskPassword {
            note: String::new(),
            saved_failed: false,
        };
        assert_eq!(progress(&ask, endpoint), "Waiting for the password");
        assert_eq!(progress(&Step::Live, endpoint), "");
        assert_eq!(progress(&Step::Ended("why".into()), endpoint), "");
    }
}
