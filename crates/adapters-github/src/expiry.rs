//! When an expiring user access token should be refreshed (ADR-032, point 2).
//! Pure: the caller passes the current UNIX time, so there is no clock here.

/// A token is refreshed once fewer than this many seconds of it remain.
pub const REFRESH_MARGIN_SECS: u64 = 5 * 60;

/// The UNIX time at which a token expires, from the time it was received
/// and its [`Tokens::expires_in_secs`](crate::Tokens::expires_in_secs) (or
/// `refresh_expires_in_secs`). `None` means the token never expires.
pub fn expires_at(received_unix: u64, expires_in_secs: Option<u64>) -> Option<u64> {
    expires_in_secs.map(|secs| received_unix.saturating_add(secs))
}

/// Whether the token should be refreshed before the next call: true when
/// fewer than [`REFRESH_MARGIN_SECS`] remain before `expires_at_unix`, or it
/// has passed. A token without an expiry never needs refreshing.
pub fn needs_refresh(now_unix: u64, expires_at_unix: Option<u64>) -> bool {
    expires_at_unix.is_some_and(|at| at.saturating_sub(now_unix) < REFRESH_MARGIN_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    #[test]
    fn a_token_without_an_expiry_never_needs_refreshing() {
        assert!(!needs_refresh(NOW, None));
        assert!(!needs_refresh(u64::MAX, None));
        assert_eq!(expires_at(NOW, None), None);
    }

    #[test]
    fn a_token_is_refreshed_once_less_than_five_minutes_remain() {
        assert!(!needs_refresh(NOW, Some(NOW + 8 * 3600)));
        assert!(!needs_refresh(NOW, Some(NOW + 300)));
        assert!(needs_refresh(NOW, Some(NOW + 299)));
        assert!(needs_refresh(NOW, Some(NOW)));
    }

    #[test]
    fn an_expired_token_or_a_clock_past_the_expiry_needs_refreshing() {
        assert!(needs_refresh(NOW, Some(NOW - 1)));
        assert!(needs_refresh(NOW, Some(0)));
    }

    #[test]
    fn the_expiry_is_the_receipt_time_plus_the_lifetime_without_overflow() {
        assert_eq!(expires_at(NOW, Some(28_800)), Some(NOW + 28_800));
        assert_eq!(expires_at(u64::MAX - 1, Some(10)), Some(u64::MAX));
    }
}
