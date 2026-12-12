//! The Security tab of one app (MON-IMPL-20): for every host of its components, the failed
//! and accepted logins, sudo, bans, listening ports, accounts, keys, pending updates, what
//! changed since the previous read, and the posture last checked.
//!
//! The hosts are read when the tab opens and on "Read again"; never on a timer, and only one
//! read runs at a time. A host that would need the user is skipped and says so; a part that
//! did not come back says why and is never drawn as zero. Certificate expiry is not built:
//! each web endpoint shows the backend's sentence for that.

mod events;
mod host;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{CertState, CertView, SecurityScope, SecurityView};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{App, MonSecHost, MonSecRow, MonSecSection, Monitoring};

use super::chart::local_offset_ms;
use super::tabs::Tab;
use super::wording::{plain, said, sentence, NAME_CAP};
use super::Page;

use self::host::host_view;

const READING: &str = "Reading the hosts...";
/// The longest address of a web endpoint in the list of certificates.
const ENDPOINT_CAP: usize = 160;

/// Longest not-after day drawn (`YYYY-MM-DD`).
const DAY_CAP: usize = 10;

#[derive(Default)]
pub(super) struct Security {
    /// The app whose Security tab is on screen.
    entered: RefCell<Option<String>>,
    /// Bumped by every read and when the tab is left: an answer to an older read is dropped.
    request: Cell<u64>,
    reading: Cell<bool>,
}

/// What the tab says above the hosts once a read is back.
fn status_text(view: &SecurityView) -> String {
    let skipped = view
        .hosts
        .iter()
        .filter(|host| host.not_readable.is_some())
        .count();
    match (view.hosts.len(), skipped) {
        (0, _) => "This app has no component on a host.".to_string(),
        (1, 0) => "1 host read.".to_string(),
        (hosts, 0) => format!("{hosts} hosts read."),
        (hosts, skipped) => format!(
            "{} of {hosts} hosts read. A host that was skipped says why.",
            hosts - skipped
        ),
    }
}

/// The certificates of the app's web endpoints. None is read: every row says why.
fn cert_section(certs: &[CertView], name_of: impl Fn(&str) -> String) -> MonSecSection {
    let rows: Vec<MonSecRow> = certs
        .iter()
        .map(|cert| {
            let (tone, mark) = match cert.expiry.map(|expiry| expiry.state) {
                Some(CertState::Valid) => ("live", "Valid"),
                Some(CertState::Expiring) => ("attention", "Expiring"),
                Some(CertState::Expired) => ("attention", "Expired"),
                None => ("idle", "Not read"),
            };
            MonSecRow {
                tone: tone.into(),
                mark: mark.into(),
                text: format!(
                    "{}  ·  {}",
                    plain(&name_of(&cert.component_id), NAME_CAP),
                    plain(&cert.endpoint, ENDPOINT_CAP)
                )
                .into(),
                detail: cert_detail(cert).into(),
                mono: false,
            }
        })
        .collect();
    MonSecSection {
        title: "Certificate expiry".into(),
        note: "".into(),
        rows: ModelRc::new(VecModel::from(rows)),
    }
}

/// When the certificate ends and how many days are left, or why it was
/// not read.
fn cert_detail(cert: &CertView) -> String {
    let Some(expiry) = cert.expiry else {
        return sentence(&cert.reason);
    };
    let day = cert.not_after.as_deref().unwrap_or("an unknown day");
    let day = plain(day, DAY_CAP);
    match expiry.days_left {
        left if left < 0 => format!("Ended on {day}, {} days ago.", -left),
        1 => format!("Ends on {day}, 1 day left."),
        left => format!("Ends on {day}, {left} days left."),
    }
}

impl App {
    /// The app whose Security tab is the page in front.
    fn monitoring_security_app(&self) -> Option<String> {
        if !self.mon.shown.get() || self.mon.tab.get() != Tab::Security {
            return None;
        }
        match &*self.mon.page.borrow() {
            Page::App(id) => Some(id.clone()),
            _ => None,
        }
    }

    /// Open or leave the tab to match what is on screen. Called whenever the page or the tab
    /// changes; cheap when nothing did.
    pub(super) fn monitoring_security_sync(self: &Rc<Self>) {
        let Some(app_id) = self.monitoring_security_app() else {
            self.monitoring_security_leave();
            return;
        };
        if self.mon.security.entered.borrow().as_deref() == Some(app_id.as_str()) {
            return;
        }
        self.monitoring_security_leave();
        *self.mon.security.entered.borrow_mut() = Some(app_id);
        self.monitoring_security_read();
    }

    /// The tab left the screen: nothing of its read is kept, and an answer still on its way
    /// is dropped.
    pub(super) fn monitoring_security_leave(&self) {
        let security = &self.mon.security;
        if security.entered.borrow_mut().take().is_none() {
            return;
        }
        security.request.set(security.request.get() + 1);
        security.reading.set(false);
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_sec_hosts(ModelRc::new(VecModel::<MonSecHost>::default()));
            view.set_sec_certs(MonSecSection::default());
            view.set_sec_note("".into());
            view.set_sec_status("".into());
            view.set_sec_failed(false);
            view.set_sec_reading(false);
        }
    }

    /// Read every host of the app once, off the UI thread. "Read again" while a read is under
    /// way does nothing: the button is off until it is back.
    pub(super) fn monitoring_security_read(self: &Rc<Self>) {
        let security = &self.mon.security;
        let Some(app_id) = security.entered.borrow().clone() else {
            return;
        };
        if security.reading.get() {
            return;
        }
        let request = security.request.get() + 1;
        security.request.set(request);
        security.reading.set(true);
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_sec_reading(true);
            view.set_sec_failed(false);
            view.set_sec_status(READING.into());
        }
        let backend = self.backend.clone();
        let scope = SecurityScope::App { app_id };
        self.run(
            async move { backend.monitoring_security(scope).await },
            move |app, result| app.monitoring_security_done(request, result),
        );
    }

    fn monitoring_security_done(&self, request: u64, result: Result<SecurityView, CoreError>) {
        let security = &self.mon.security;
        // The tab was left or opened for another app meanwhile.
        if request != security.request.get() || security.entered.borrow().is_none() {
            return;
        }
        security.reading.set(false);
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        view.set_sec_reading(false);
        let read = match result {
            Ok(read) => read,
            Err(error) => {
                // What an earlier read showed stays: it is still what was last seen.
                view.set_sec_failed(true);
                view.set_sec_status(said(&error).into());
                return;
            }
        };
        let hosts = self.mon.hosts.borrow();
        let offset = local_offset_ms;
        let rows: Vec<MonSecHost> = read
            .hosts
            .iter()
            .map(|host| {
                let name = hosts
                    .iter()
                    .find(|known| known.host_id == host.host_id)
                    .map_or_else(|| host.host_id.clone(), |known| known.name.clone());
                host_view(host, &plain(&name, NAME_CAP), &offset)
            })
            .collect();
        drop(hosts);
        let components = self.mon.components.borrow();
        let name_of = |id: &str| {
            components
                .iter()
                .find(|component| component.id == id)
                .map_or_else(|| id.to_string(), |component| component.name.clone())
        };
        view.set_sec_certs(cert_section(&read.certs, name_of));
        view.set_sec_hosts(ModelRc::new(VecModel::from(rows)));
        view.set_sec_note(sentence(&read.note).into());
        view.set_sec_failed(false);
        view.set_sec_status(status_text(&read).into());
    }
}

#[cfg(test)]
mod tests {
    use senvakara_app::monitoring::{CertExpiry, HostSecurityView, NotReadable, CERT_NO_HOST};
    use slint::Model;

    use super::*;

    fn host(skipped: bool) -> HostSecurityView {
        HostSecurityView {
            host_id: "h1".into(),
            not_readable: skipped.then_some(NotReadable::NotFound),
            reason: None,
            read_at: (!skipped).then_some(60),
            parts: Vec::new(),
            summary: None,
            listeners: Vec::new(),
            public_listeners: 0,
            uid0_accounts: Vec::new(),
            accounts: 0,
            keys: 0,
            updates: None,
            changes: Vec::new(),
            first_read: true,
            auth_log_counted: false,
            posture: None,
            posture_checked_at: None,
        }
    }

    fn view(hosts: Vec<HostSecurityView>) -> SecurityView {
        SecurityView {
            hosts,
            certs: Vec::new(),
            note: String::new(),
        }
    }

    #[test]
    fn the_status_counts_the_hosts_read_and_points_at_a_skipped_one() {
        assert_eq!(
            status_text(&view(Vec::new())),
            "This app has no component on a host."
        );
        assert_eq!(status_text(&view(vec![host(false)])), "1 host read.");
        assert_eq!(
            status_text(&view(vec![host(false), host(false)])),
            "2 hosts read."
        );
        assert_eq!(
            status_text(&view(vec![host(false), host(true)])),
            "1 of 2 hosts read. A host that was skipped says why."
        );
    }

    #[test]
    fn a_certificate_that_is_not_read_says_why() {
        let certs = [CertView {
            component_id: "c1".into(),
            endpoint: "https://shop.example\u{7}/".into(),
            expiry: None,
            not_after: None,
            host_id: None,
            reason: CERT_NO_HOST.to_string(),
        }];
        let section = cert_section(&certs, |_| "Shop front".to_string());
        assert_eq!(section.title, "Certificate expiry");
        let row = section.rows.row_data(0).unwrap();
        assert_eq!(row.mark, "Not read");
        assert_eq!(row.text, "Shop front  ·  https://shop.example /");
        assert!(row
            .detail
            .starts_with("No host of this app can make the TLS handshake"));
        assert!(row.detail.ends_with('.'));
    }

    #[test]
    fn a_certificate_that_is_read_says_when_it_ends() {
        let cert = |days_left, state| CertView {
            component_id: "c1".into(),
            endpoint: "https://shop.example/".into(),
            expiry: Some(CertExpiry { days_left, state }),
            not_after: Some("2030-06-15".into()),
            host_id: Some("h1".into()),
            reason: String::new(),
        };
        let certs = [
            cert(400, CertState::Valid),
            cert(1, CertState::Expiring),
            cert(-3, CertState::Expired),
        ];
        let section = cert_section(&certs, |_| "Shop front".to_string());
        let rows: Vec<_> = (0..3).map(|i| section.rows.row_data(i).unwrap()).collect();
        assert_eq!(rows[0].mark, "Valid");
        assert_eq!(rows[0].detail, "Ends on 2030-06-15, 400 days left.");
        assert_eq!(rows[1].mark, "Expiring");
        assert_eq!(rows[1].tone, "attention");
        assert_eq!(rows[1].detail, "Ends on 2030-06-15, 1 day left.");
        assert_eq!(rows[2].mark, "Expired");
        assert_eq!(rows[2].detail, "Ended on 2030-06-15, 3 days ago.");
    }
}
