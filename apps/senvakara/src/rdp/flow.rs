//! The steps between "Open here" and a picture, as a state machine without any I/O.
//!
//! The rule it keeps (ADR-041): [`Effect::Connect`] is only ever produced while a certificate
//! is pinned, and a certificate is only pinned ([`Effect::Pin`]) after the user accepted
//! exactly that certificate in a dialog. A password is asked for after that, never before.
//! Nothing here stores or sees a password.

use senvakara_app::{CertInfo, ErrorCode, RdpEnd, RdpSecurity, RdpTrust};

/// Why the flow runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// "Open here": ends in a session.
    Connect,
    /// "Check certificate": ends once the certificate is looked at.
    Check,
}

/// Where a flow stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// The helper reads the host's certificate; no credential is involved.
    Probing,
    /// A host without a trusted certificate presented this one: accept or cancel.
    AskTrust(CertInfo),
    /// The host presented another certificate than the trusted one (`old`).
    AskReplace {
        old: String,
        cert: CertInfo,
    },
    /// Check only: the host presents the certificate that is trusted.
    Matches(CertInfo),
    /// The accepted certificate is being stored.
    Pinning,
    /// The password is asked for. `note` says why it is asked again; `saved_failed` offers to
    /// forget the saved password the host just refused.
    AskPassword {
        note: String,
        saved_failed: bool,
    },
    Connecting,
    Live,
    /// Over. The text says why ("" when there is nothing to say).
    Ended(String),
}

/// What the caller has to do after an event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Read the host's certificate, then send [`Event::Probed`].
    Probe,
    /// Store the certificate the user accepted, then send [`Event::Pinned`]. `replacing` names
    /// the pin the user agreed to give up.
    Pin {
        cert: CertInfo,
        replacing: Option<String>,
    },
    /// Open a session with the saved password (`saved`) or the one just typed, then send
    /// [`Event::Connected`] or [`Event::Failed`].
    Connect {
        saved: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Begin, or begin again after the flow ended ("Reconnect").
    Start,
    Probed(Result<CertInfo, RdpEnd>),
    /// The user pressed the accepting button of the certificate dialog on screen.
    Accept,
    Pinned(Result<(), RdpEnd>),
    /// The user submitted a password that is not empty.
    Password,
    /// The saved password was removed on the user's request.
    SavedForgotten,
    /// The user dismissed the dialog on screen.
    Cancel,
    Connected,
    /// The session could not start, or it ended.
    Failed(RdpEnd),
}

const NOT_ACCEPTED: &str = "The certificate was not accepted. Nothing was sent to the host.";
const NOT_REPLACED: &str = "The changed certificate was not accepted. The certificate you trusted before is kept and nothing was sent to the host.";
const NO_PASSWORD: &str = "No password was entered, so the connection was not started.";
const CHANGED_AND_BACK: &str = "The host presented a different certificate while connecting, and the trusted one when it was asked again. Something between this PC and the host may be interfering. Do not connect until you know why.";

/// One run from a click to a session (or to a checked certificate).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flow {
    pub purpose: Purpose,
    pub step: Step,
    /// The running connection uses the saved password.
    used_saved: bool,
    /// A session was refused because the certificate changed: the probe that follows is
    /// compared with the pin instead of being trusted.
    changed: bool,
}

impl Flow {
    pub fn new(purpose: Purpose) -> Self {
        Self {
            purpose,
            step: Step::Ended(String::new()),
            used_saved: false,
            changed: false,
        }
    }

    /// End the flow from outside: the host is gone or its settings cannot be read.
    pub fn stop(&mut self, text: String) {
        self.step = Step::Ended(text);
    }

    fn end(&mut self, text: impl Into<String>) -> Effect {
        self.step = Step::Ended(text.into());
        Effect::None
    }

    fn probe(&mut self) -> Effect {
        self.step = Step::Probing;
        Effect::Probe
    }

    /// The only way to a connection: with a pinned certificate, use the saved password or ask
    /// for one; without a pin, go back to reading the certificate.
    fn connect_or_ask(&mut self, trust: &RdpTrust) -> Effect {
        if trust.fingerprint.is_none() {
            self.changed = false;
            return self.probe();
        }
        if trust.has_saved_password {
            self.used_saved = true;
            self.step = Step::Connecting;
            return Effect::Connect { saved: true };
        }
        self.step = Step::AskPassword {
            note: String::new(),
            saved_failed: false,
        };
        Effect::None
    }

    fn probed(&mut self, cert: CertInfo, trust: &RdpTrust) -> Effect {
        let Some(pinned) = trust.fingerprint.clone() else {
            self.step = Step::AskTrust(cert);
            return Effect::None;
        };
        if pinned != cert.fingerprint {
            self.step = Step::AskReplace { old: pinned, cert };
            return Effect::None;
        }
        // The trusted certificate. Trusted with NLA and now TLS only is refused, never offered.
        if trust.security == Some(RdpSecurity::Nla) && cert.security == RdpSecurity::Tls {
            return self.end(RdpEnd::Downgrade.message());
        }
        match self.purpose {
            Purpose::Check => {
                self.step = Step::Matches(cert);
                Effect::None
            }
            Purpose::Connect if self.changed => self.end(CHANGED_AND_BACK),
            Purpose::Connect => self.connect_or_ask(trust),
        }
    }

    fn failed(&mut self, end: RdpEnd, trust: &RdpTrust) -> Effect {
        match end {
            // The pin was removed since: read the certificate and ask.
            RdpEnd::NotTrusted => {
                self.changed = false;
                self.probe()
            }
            RdpEnd::CertChanged => {
                self.changed = true;
                self.probe()
            }
            RdpEnd::AuthFailed if trust.fingerprint.is_some() => {
                self.step = Step::AskPassword {
                    note: RdpEnd::AuthFailed.message(),
                    saved_failed: self.used_saved && trust.has_saved_password,
                };
                Effect::None
            }
            // The saved password is gone from the credential store: ask for it.
            RdpEnd::Refused(error)
                if error.code == ErrorCode::Unauthenticated
                    && self.used_saved
                    && trust.fingerprint.is_some() =>
            {
                self.step = Step::AskPassword {
                    note: "The saved password could not be read. Enter it again.".into(),
                    saved_failed: false,
                };
                Effect::None
            }
            other => self.end(other.message()),
        }
    }

    /// Take `event`, given what is stored for the host right now. An event that does not fit
    /// the step (a late answer, a second click) changes nothing.
    pub fn on(&mut self, event: Event, trust: &RdpTrust) -> Effect {
        match (event, self.step.clone()) {
            (Event::Start, Step::Ended(_)) => {
                self.used_saved = false;
                self.changed = false;
                match self.purpose {
                    Purpose::Check => self.probe(),
                    Purpose::Connect => self.connect_or_ask(trust),
                }
            }
            (Event::Probed(Ok(cert)), Step::Probing) => self.probed(cert, trust),
            (Event::Probed(Err(end)), Step::Probing) => self.end(end.message()),
            (Event::Accept, Step::AskTrust(cert)) => {
                self.step = Step::Pinning;
                Effect::Pin {
                    cert,
                    replacing: None,
                }
            }
            (Event::Accept, Step::AskReplace { old, cert }) => {
                self.step = Step::Pinning;
                Effect::Pin {
                    cert,
                    replacing: Some(old),
                }
            }
            (Event::Pinned(Ok(())), Step::Pinning) => {
                self.changed = false;
                match self.purpose {
                    Purpose::Check => self.end(""),
                    Purpose::Connect => self.connect_or_ask(trust),
                }
            }
            (Event::Pinned(Err(end)), Step::Pinning) => self.end(end.message()),
            (Event::Password, Step::AskPassword { .. }) => {
                if trust.fingerprint.is_none() {
                    self.changed = false;
                    return self.probe();
                }
                self.used_saved = false;
                self.step = Step::Connecting;
                Effect::Connect { saved: false }
            }
            (Event::SavedForgotten, Step::AskPassword { note, .. }) => {
                self.step = Step::AskPassword {
                    note,
                    saved_failed: false,
                };
                Effect::None
            }
            (Event::Cancel, Step::AskTrust(_)) => self.end(NOT_ACCEPTED),
            (Event::Cancel, Step::AskReplace { .. }) => self.end(NOT_REPLACED),
            (Event::Cancel, Step::AskPassword { .. }) => self.end(NO_PASSWORD),
            (Event::Cancel, Step::Matches(_) | Step::Probing) => self.end(""),
            (Event::Connected, Step::Connecting) => {
                self.step = Step::Live;
                Effect::None
            }
            (Event::Failed(end), Step::Connecting | Step::Live) => self.failed(end, trust),
            _ => Effect::None,
        }
    }
}

#[cfg(test)]
mod tests;
