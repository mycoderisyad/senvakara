//! The questions of the embedded Remote Desktop flows: trust this certificate, the certificate
//! changed, the password. One dialog shows one flow's question; another flow's waits its turn.

use std::rc::Rc;

use senvakara_app::{CertInfo, RdpSecurity, Secret};
use slint::ComponentHandle;

use crate::inventory::friendly;
use crate::{App, MainWindow, RdpDialog};

use super::flow::{Event, Purpose, Step};
use super::text::{fingerprint_groups, plain, security_label, security_note, SERVER_TEXT_LIMIT};

/// Which dialog a flow needs at `step`: "" for none.
pub(super) fn dialog_kind(purpose: Purpose, step: &Step) -> &'static str {
    match step {
        // A check has no tab that could show the wait.
        Step::Probing if purpose == Purpose::Check => "busy",
        Step::AskTrust(_) => "trust",
        Step::AskReplace { .. } => "changed",
        Step::Matches(_) => "matches",
        Step::AskPassword { .. } => "password",
        _ => "",
    }
}

fn show_cert(dialog: &RdpDialog<'_>, cert: &CertInfo) {
    dialog.set_fingerprint(fingerprint_groups(&cert.fingerprint, 8).into());
    // Subject, issuer and expiry come from the server: one capped line of plain text each.
    dialog.set_subject(plain(&cert.subject, SERVER_TEXT_LIMIT).into());
    dialog.set_issuer(plain(&cert.issuer, SERVER_TEXT_LIMIT).into());
    dialog.set_expires(plain(&cert.not_after, 40).into());
    dialog.set_security(security_label(cert.security).into());
    dialog.set_security_note(security_note(cert.security).into());
}

impl App {
    pub(super) fn init_rdp_dialog(self: &Rc<Self>, ui: &MainWindow) {
        let dialog = ui.global::<RdpDialog>();
        dialog.on_accept({
            let app = self.clone();
            move || app.rdp_dialog_answer(Event::Accept)
        });
        dialog.on_cancel({
            let app = self.clone();
            move || app.rdp_dialog_answer(Event::Cancel)
        });
        dialog.on_password({
            let app = self.clone();
            // Moved into wiped memory at once; the view empties its field itself.
            move |text, remember| app.rdp_dialog_password(Secret::new(text.into()), remember)
        });
        dialog.on_forget_saved({
            let app = self.clone();
            move || app.rdp_dialog_forget_saved()
        });
    }

    /// Show the question of the flow that waits for an answer: the one already on screen while
    /// it still asks, otherwise the oldest that does. No flow asks: the dialog closes.
    pub(super) fn rdp_dialog_sync(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let dialog = ui.global::<RdpDialog>();
        let flows = self.rdp.flows.borrow();
        let kind = |entry: &super::Entry| dialog_kind(entry.flow.purpose, &entry.flow.step);
        let shown = self.rdp.shown.get();
        let entry = flows
            .iter()
            .find(|entry| Some(entry.id) == shown && !kind(entry).is_empty())
            .or_else(|| flows.iter().find(|entry| !kind(entry).is_empty()));
        let Some(entry) = entry else {
            self.rdp.shown.set(None);
            dialog.set_kind("".into());
            return;
        };
        self.rdp.shown.set(Some(entry.id));
        dialog.set_host(entry.name.as_str().into());
        dialog.set_endpoint(entry.endpoint.as_str().into());
        dialog.set_user(entry.user.as_str().into());
        dialog.set_connect(entry.flow.purpose == Purpose::Connect);
        match &entry.flow.step {
            Step::AskTrust(cert) | Step::Matches(cert) => show_cert(&dialog, cert),
            Step::AskReplace { old, cert } => {
                show_cert(&dialog, cert);
                dialog.set_old_fingerprint(fingerprint_groups(old, 8).into());
            }
            Step::AskPassword { note, saved_failed } => {
                dialog.set_note(note.as_str().into());
                dialog.set_saved_failed(*saved_failed);
                // Trusted without NLA (or not readable right now): "connected" will not prove
                // the password, so the dialog says that saving waits for the user.
                let nla = self
                    .backend
                    .rdp_trust(&entry.host_id)
                    .is_ok_and(|trust| trust.security == Some(RdpSecurity::Nla));
                dialog.set_confirm_save(!nla);
            }
            _ => {}
        }
        dialog.set_kind(kind(entry).into());
    }

    fn rdp_dialog_answer(self: &Rc<Self>, event: Event) {
        if let Some(id) = self.rdp.shown.get() {
            self.rdp_step(id, event);
        }
    }

    fn rdp_dialog_password(self: &Rc<Self>, password: Secret, remember: bool) {
        let Some(id) = self.rdp.shown.get() else {
            return;
        };
        if password.is_empty() {
            if let Some(ui) = self.ui.upgrade() {
                ui.global::<RdpDialog>()
                    .set_note("Enter the password to connect.".into());
            }
            return;
        }
        let asked = self.rdp.with(id, |entry| {
            if !matches!(entry.flow.step, Step::AskPassword { .. }) {
                return false;
            }
            entry.remember = remember.then(|| password.clone());
            entry.typed = Some(password);
            true
        });
        if asked == Some(true) {
            self.rdp_step(id, Event::Password);
        }
    }

    /// "Forget saved password": the host refused it and the user chose to remove it.
    fn rdp_dialog_forget_saved(self: &Rc<Self>) {
        let Some(id) = self.rdp.shown.get() else {
            return;
        };
        let Some(host_id) = self.rdp.with(id, |entry| entry.host_id.clone()) else {
            return;
        };
        let backend = self.backend.clone();
        self.run(
            async move { backend.rdp_set_password(host_id, None).await },
            move |app, result| {
                match result {
                    Ok(_) => app.rdp_step(id, Event::SavedForgotten),
                    Err(error) => {
                        if let (Some(ui), Some(shown)) = (app.ui.upgrade(), app.rdp.shown.get()) {
                            if shown == id {
                                ui.global::<RdpDialog>().set_note(friendly(&error).into());
                            }
                        }
                    }
                }
                app.reload();
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use senvakara_app::RdpSecurity;

    use super::*;

    #[test]
    fn each_question_has_its_dialog_and_a_tab_shows_its_own_wait() {
        let cert = CertInfo {
            fingerprint: "SHA256:new".into(),
            subject: String::new(),
            issuer: String::new(),
            not_after: String::new(),
            security: RdpSecurity::Nla,
        };
        let ask = Step::AskPassword {
            note: String::new(),
            saved_failed: false,
        };
        let replace = Step::AskReplace {
            old: "SHA256:old".into(),
            cert: cert.clone(),
        };
        for purpose in [Purpose::Connect, Purpose::Check] {
            assert_eq!(dialog_kind(purpose, &Step::AskTrust(cert.clone())), "trust");
            assert_eq!(dialog_kind(purpose, &replace), "changed");
            assert_eq!(dialog_kind(purpose, &ask), "password");
            for quiet in [Step::Connecting, Step::Live, Step::Ended("why".into())] {
                assert_eq!(dialog_kind(purpose, &quiet), "");
            }
        }
        assert_eq!(dialog_kind(Purpose::Check, &Step::Matches(cert)), "matches");
        assert_eq!(dialog_kind(Purpose::Check, &Step::Probing), "busy");
        assert_eq!(dialog_kind(Purpose::Connect, &Step::Probing), "");
    }
}
