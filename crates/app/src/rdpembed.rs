//! Embedded Remote Desktop through the helper process `senvakara-rdp.exe`
//! (ADR-041, DESK-IMPL-01, proof of concept). `mstsc.exe` ([`crate::rdp`],
//! ADR-026) stays the default and the fallback.
//!
//! IronRDP cannot join this workspace, so the RDP client runs as a separate
//! process, one per job, spoken to over its stdin and stdout only
//! (`rdp-helper/src/ipc.rs` is the wire contract; [`ipc`] mirrors it). A job
//! is either a probe, which reads the server's leaf certificate without any
//! credential, or a session, which needs a certificate the user accepted
//! before.
//!
//! Trust works like SSH host keys: the user accepts a certificate
//! fingerprint once ([`trust`]), a changed certificate ends a session with
//! [`RdpEnd::CertChanged`] and never replaces the pin by itself. The
//! password is held in [`zeroize::Zeroizing`] memory, written to the
//! helper's stdin right behind the Connect message that carries the pin,
//! and is never in argv, the environment, a log or `Debug` output.
//!
//! Everything the helper sends is untrusted: message sizes are capped before
//! anything is allocated, and a malformed message ends the session and
//! stops the helper.

mod helper;
mod ipc;
mod password;
mod session;
mod trust;

pub use helper::{locate_helper, HELPER_EXE};
pub use session::{RdpConnect, RdpSession};
pub use trust::{probe, RdpTrust};

pub(crate) use password::{forget_moved_password, forget_saved_password, set_password};
pub(crate) use session::connect;
pub(crate) use trust::{forget_cert, probe_host, trust_cert, trust_view};

use senvakara_core::CoreError;
use senvakara_storage::RdpSecurity;
use serde::Serialize;
use std::fmt;

/// The certificate a probe found, for the user to check and accept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CertInfo {
    /// `SHA256:AB:CD:...` of the leaf certificate's DER: the value to pin.
    pub fingerprint: String,
    /// RFC 4514 subject. Chosen by the server: show it as untrusted text.
    pub subject: String,
    /// RFC 4514 issuer. Chosen by the server: show it as untrusted text.
    pub issuer: String,
    /// `YYYY-MM-DDTHH:MM:SSZ`.
    pub not_after: String,
    pub security: RdpSecurity,
}

/// One picture of the whole remote desktop.
#[derive(Clone, PartialEq, Eq)]
pub struct RdpFrame {
    pub width: u16,
    pub height: u16,
    /// `width * height * 4` bytes, RGBA, rows top to bottom, alpha 255.
    pub rgba: Vec<u8>,
}

// Hand-written so a log line never dumps megabytes of pixels.
impl fmt::Debug for RdpFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "RdpFrame({}x{}, {} bytes)",
            self.width,
            self.height,
            self.rgba.len()
        )
    }
}

/// What a session reports to its [`crate::Sink`], in order: `Connected`
/// once, then `Frame`s, and `Ended` as the last event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RdpEvent {
    Connected {
        width: u16,
        height: u16,
        security: RdpSecurity,
    },
    /// The whole desktop. The size may change after the server reactivates
    /// the session: always use the size of the frame.
    Frame(RdpFrame),
    Ended(RdpEnd),
}

/// Why a probe, a session or a trust change ended. The first twelve are the
/// helper's end codes; the rest come from this side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RdpEnd {
    /// The session was closed from this side.
    Closed,
    /// No certificate is trusted for the host yet.
    NotTrusted,
    /// The host presented another certificate than the trusted one.
    CertChanged,
    /// Trusted with NLA, now TLS only.
    Downgrade,
    /// The host offers only Standard RDP Security.
    LegacySecurityOnly,
    AuthFailed,
    Unreachable,
    Timeout,
    /// The desktop is outside the size limits.
    TooLarge,
    /// The server asked to redirect the connection.
    Redirect,
    ServerClosed,
    /// The server sent something the helper refuses.
    Protocol,
    /// `senvakara-rdp.exe` was not found.
    HelperMissing,
    /// The helper crashed, stopped without saying why, or sent a message
    /// that does not follow the wire format.
    HelperFailed,
    /// Refused before the helper was started: not a Remote Desktop host, a
    /// setting the helper would not take, the database or the credential
    /// store failed.
    Refused(CoreError),
}

impl RdpEnd {
    /// The end code the helper sends on the wire.
    fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => Self::Closed,
            1 => Self::NotTrusted,
            2 => Self::CertChanged,
            3 => Self::Downgrade,
            4 => Self::LegacySecurityOnly,
            5 => Self::AuthFailed,
            6 => Self::Unreachable,
            7 => Self::Timeout,
            8 => Self::TooLarge,
            9 => Self::Redirect,
            10 => Self::ServerClosed,
            11 => Self::Protocol,
            _ => return None,
        })
    }

    /// A sentence for the user that says what to do next. It never carries
    /// text from the server.
    pub fn message(&self) -> String {
        let text = match self {
            Self::Closed => "The remote desktop session was closed.",
            Self::NotTrusted => {
                "The host's certificate is not trusted yet. Check it and accept it before connecting."
            }
            Self::CertChanged => {
                "The host presented a different certificate than the one you accepted. Do not connect unless you know why it changed; then check the new certificate and trust it."
            }
            Self::Downgrade => {
                "The host was trusted with Network Level Authentication but now offers only weaker security, so the connection was refused. Check the host's Remote Desktop settings."
            }
            Self::LegacySecurityOnly => {
                "The host offers only Standard RDP Security without TLS, which Senvakara does not use. Turn on TLS or NLA on the host, or open it in Remote Desktop Connection."
            }
            Self::AuthFailed => {
                "The host refused the user name or password. Check them and try again."
            }
            Self::Unreachable => {
                "The host could not be reached. Check the address, the port and that Remote Desktop is turned on."
            }
            Self::Timeout => "The host did not answer in time. Check the network and try again.",
            Self::TooLarge => {
                "The host asked for a desktop larger than Senvakara shows (8192 pixels a side and 16,777,216 pixels at most)."
            }
            Self::Redirect => {
                "The host asked to redirect the connection to another server, which Senvakara does not follow."
            }
            Self::ServerClosed => "The host ended the session.",
            Self::Protocol => {
                "The host sent something the Remote Desktop helper does not accept. Open the host in Remote Desktop Connection instead."
            }
            Self::HelperMissing => {
                "The Remote Desktop helper (senvakara-rdp.exe) is missing next to Senvakara. Reinstall Senvakara, or open the host in Remote Desktop Connection."
            }
            Self::HelperFailed => {
                "The Remote Desktop helper stopped unexpectedly. Try again, or open the host in Remote Desktop Connection."
            }
            Self::Refused(error) => return error.message.clone(),
        };
        text.to_string()
    }
}

impl fmt::Display for RdpEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_helper_end_code_maps_to_its_own_end_with_a_sentence() {
        let mut seen = Vec::new();
        for code in 0..=11u8 {
            let end = RdpEnd::from_code(code).unwrap();
            assert!(end.message().ends_with('.'), "{end:?}");
            assert!(!seen.contains(&end));
            seen.push(end);
        }
        assert_eq!(RdpEnd::from_code(2), Some(RdpEnd::CertChanged));
        assert_eq!(RdpEnd::from_code(12), None);
        assert_eq!(RdpEnd::from_code(0xff), None);
        for end in [RdpEnd::HelperMissing, RdpEnd::HelperFailed] {
            assert!(end.to_string().ends_with('.'));
        }
    }

    #[test]
    fn a_frame_debug_line_shows_its_size_not_its_pixels() {
        let frame = RdpFrame {
            width: 2,
            height: 1,
            rgba: vec![7; 8],
        };
        assert_eq!(format!("{frame:?}"), "RdpFrame(2x1, 8 bytes)");
    }
}
