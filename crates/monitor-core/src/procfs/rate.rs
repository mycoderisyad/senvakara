//! Rates between two readings of a counter.
//!
//! A counter that went down was reset (a restarted host, a recreated
//! cgroup, a removed and re-added device) or wrapped (32-bit counters on old
//! or 32-bit kernels). Both give no rate rather than a negative or huge one:
//! a gap in a chart is honest, a spike to 2^32 bytes per second is not.

/// How much a counter grew, or `None` when it went down.
pub fn counter_delta(prev: u64, now: u64) -> Option<u64> {
    now.checked_sub(prev)
}

/// Growth per second over `secs`, or `None` when the counter went down or
/// `secs` is not a positive finite number.
pub fn per_sec(prev: u64, now: u64, secs: f64) -> Option<f64> {
    if !(secs.is_finite() && secs > 0.0) {
        return None;
    }
    Some(counter_delta(prev, now)? as f64 / secs)
}

/// True when the host restarted between two readings of its uptime in
/// seconds. An uptime of zero means "not read" and never counts.
pub fn restarted(prev_uptime: f64, now_uptime: f64) -> bool {
    prev_uptime > 0.0 && now_uptime > 0.0 && now_uptime < prev_uptime
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_counter_that_went_down_has_no_rate() {
        assert_eq!(per_sec(100, 600, 5.0), Some(100.0));
        assert_eq!(per_sec(u32::MAX as u64 - 10, 5, 5.0), None, "wrap");
        assert_eq!(per_sec(5000, 10, 5.0), None, "reset");
    }

    #[test]
    fn a_zero_negative_or_odd_interval_has_no_rate() {
        for secs in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(per_sec(0, 10, secs), None, "{secs}");
        }
    }

    #[test]
    fn a_smaller_uptime_means_a_restart_unless_it_was_not_read() {
        assert!(restarted(7372.49, 12.0));
        assert!(!restarted(7372.49, 7377.5));
        assert!(!restarted(0.0, 12.0));
        assert!(!restarted(7372.49, 0.0));
        assert!(!restarted(f64::NAN, 1.0));
    }
}
