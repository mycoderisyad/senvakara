//! Trust and saved password of the embedded Remote Desktop client (ADR-041,
//! schema v10). The pin is the SHA-256 fingerprint of the server's leaf
//! certificate the user accepted; a pin is only ever replaced by a caller that
//! names the pin it replaces, so a changed certificate cannot overwrite it by
//! accident.

use crate::{Db, Result, StorageError};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

/// How a Remote Desktop host secured the session when it was trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RdpSecurity {
    /// TLS plus Network Level Authentication (CredSSP).
    Nla,
    /// TLS only, with the logon inside the session.
    Tls,
}

impl RdpSecurity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nla => "nla",
            Self::Tls => "tls",
        }
    }

    /// The stored value; `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "nla" => Some(Self::Nla),
            "tls" => Some(Self::Tls),
            _ => None,
        }
    }
}

/// Whether `text` is a certificate fingerprint as the helper writes it:
/// `SHA256:` and 32 uppercase hex pairs separated by colons.
pub fn is_rdp_fingerprint(text: &str) -> bool {
    let Some(hex) = text.strip_prefix("SHA256:") else {
        return false;
    };
    let pairs: Vec<&str> = hex.split(':').collect();
    pairs.len() == 32
        && pairs.iter().all(|pair| {
            pair.len() == 2
                && pair
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
        })
}

impl Db {
    /// Pin the certificate the user accepted for a Remote Desktop host, but
    /// only while the stored pin is still `expected` (`None`: no pin yet).
    /// Returns `false` and changes nothing when the stored pin is another
    /// one, so a pin is never replaced without the caller naming it. Fails
    /// for a malformed fingerprint or a host that is not a Remote Desktop
    /// host.
    pub fn pin_rdp_cert(
        &self,
        id: &str,
        expected: Option<&str>,
        fingerprint: &str,
        security: RdpSecurity,
    ) -> Result<bool> {
        if !is_rdp_fingerprint(fingerprint) {
            return Err(StorageError::Invalid(
                "expected a SHA256 certificate fingerprint".into(),
            ));
        }
        let n = self.conn.execute(
            "UPDATE rdp_settings SET cert_fingerprint=?3, cert_security=?4
             WHERE host_id=?1 AND cert_fingerprint IS ?2",
            params![id, expected, fingerprint, security.as_str()],
        )?;
        if n == 0 {
            self.rdp_row(id)?;
            return Ok(false);
        }
        Ok(true)
    }

    /// Forget the pinned certificate; the next connection needs a new
    /// acceptance. Fails for a host that is not a Remote Desktop host.
    pub fn clear_rdp_cert(&self, id: &str) -> Result<()> {
        self.rdp_row(id)?;
        self.conn.execute(
            "UPDATE rdp_settings SET cert_fingerprint=NULL, cert_security=NULL WHERE host_id=?1",
            [id],
        )?;
        Ok(())
    }

    /// Point a Remote Desktop host at the embedded client's saved password
    /// in the OS store, or at none. Fails for a host that is not a Remote
    /// Desktop host.
    pub fn set_rdp_password_ref(&self, id: &str, reference: Option<&str>) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE rdp_settings SET password_ref=?2 WHERE host_id=?1",
            params![id, reference],
        )?;
        if n == 0 {
            return Err(StorageError::Invalid(
                "host is not a remote desktop host".into(),
            ));
        }
        Ok(())
    }

    /// Fails unless `id` has Remote Desktop settings.
    fn rdp_row(&self, id: &str) -> Result<()> {
        self.conn
            .query_row("SELECT 1 FROM rdp_settings WHERE host_id=?1", [id], |_| {
                Ok(())
            })
            .optional()?
            .ok_or_else(|| StorageError::Invalid("host is not a remote desktop host".into()))
    }
}
