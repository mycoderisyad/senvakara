//! Certificate expiry from a not-after time, the not-after time of a DER
//! certificate ([`cert_not_after`]), and the command and parse of a TLS
//! handshake made on a host ([`CertTarget`], [`read_cert_output`]), since
//! `/etc/letsencrypt` is root-only (MON-SPIKE-03). Running the command is
//! the caller's I/O.

mod der;
mod handshake;

pub use der::{cert_not_after, utc_date};
pub use handshake::{
    read_cert_output, CertFailure, CertRead, CertTarget, CertTargetError, CERT_HANDSHAKE_SECS,
    MAX_CERT_OUTPUT,
};

use serde::{Deserialize, Serialize};

use super::Timestamp;

/// Days ahead that an expiry starts to warn.
pub const DEFAULT_CERT_WARN_DAYS: i64 = 14;

const SECS_PER_DAY: i64 = 86_400;

/// Where a certificate stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CertState {
    Valid,
    /// It ends within the warning period.
    Expiring,
    Expired,
}

/// Days left and the state of one certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertExpiry {
    /// Whole days until `not_after`, rounded down; negative once expired.
    pub days_left: i64,
    pub state: CertState,
}

/// The expiry of a certificate valid until `not_after`, seen at `now`,
/// warning `warn_days` ahead. A certificate is expired from its not-after
/// second on.
pub fn cert_expiry(not_after: Timestamp, now: Timestamp, warn_days: i64) -> CertExpiry {
    let left = not_after.unix_secs_floor() - now.unix_secs_floor();
    let days_left = left.div_euclid(SECS_PER_DAY);
    let state = if left <= 0 {
        CertState::Expired
    } else if left <= warn_days.saturating_mul(SECS_PER_DAY) {
        CertState::Expiring
    } else {
        CertState::Valid
    };
    CertExpiry { days_left, state }
}
