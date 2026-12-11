//! Heartbeats (MON-IMPL-44): a cron job or a backup calls a URL on the hub
//! after each run, and silence beyond its period and grace is an outage.

use super::{CheckResult, Outcome, StatusWindow};
use crate::rules::{secs_to_ms, UnixMs};
use serde::{Deserialize, Serialize};

/// What a heartbeat expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heartbeat {
    /// How often the job is meant to call in.
    pub period_secs: u64,
    /// Extra time a run may take before its silence counts.
    pub grace_secs: u64,
}

impl Heartbeat {
    /// The status window for heartbeat checks: the grace already absorbs a
    /// late run, so the first failed check is an outage.
    pub fn status_window() -> StatusWindow {
        StatusWindow {
            checks: 1,
            failures: 1,
        }
    }

    /// The check result at `now`: up while the last ping (or, before the
    /// first one, the start of watching) is within period plus grace, down
    /// after that. A late ping makes the next check up again.
    pub fn check(&self, state: &mut HeartbeatState, now: UnixMs) -> CheckResult {
        // A ping or start stamped after `now` means the clock went back:
        // take it as having happened now, so the silence is measured on the
        // clock that runs now.
        for time in [&mut state.watching_since_ms, &mut state.last_ping_ms]
            .into_iter()
            .flatten()
        {
            *time = (*time).min(now);
        }
        let since = state
            .last_ping_ms
            .unwrap_or(state.watching_since_ms.unwrap_or(now));
        let silence = now - since;
        let allowed = secs_to_ms(self.period_secs).saturating_add(secs_to_ms(self.grace_secs));
        if silence <= allowed {
            return CheckResult {
                at_ms: now,
                outcome: Outcome::Up,
                response_ms: None,
            };
        }
        let silent = span(silence / 1000);
        let expected = span(i64::try_from(self.period_secs).unwrap_or(i64::MAX));
        let reason = match state.last_ping_ms {
            Some(_) => format!("No ping for {silent}; one was expected every {expected}."),
            None => format!("No ping yet after {silent}; one was expected every {expected}."),
        };
        CheckResult::down(now, reason)
    }
}

/// The pings seen of one heartbeat. Serde data: save it and continue.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatState {
    /// When watching began, so a job that never calls in goes down too.
    pub watching_since_ms: Option<UnixMs>,
    pub last_ping_ms: Option<UnixMs>,
}

impl HeartbeatState {
    /// A heartbeat watched from `now` with no ping yet.
    pub fn new(now: UnixMs) -> Self {
        Self {
            watching_since_ms: Some(now),
            last_ping_ms: None,
        }
    }

    /// Records a ping that arrived at `at_ms`. The newest ping counts, even
    /// when the clock went back since the previous one.
    pub fn ping(&mut self, at_ms: UnixMs) {
        self.last_ping_ms = Some(at_ms);
    }
}

/// A length of time for a sentence: seconds, minutes or hours.
fn span(secs: i64) -> String {
    if secs < 120 {
        format!("{secs} seconds")
    } else if secs < 7_200 {
        format!("{} minutes", secs / 60)
    } else {
        format!("{} hours", secs / 3_600)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Tracker;
    use super::*;

    const MINUTE: UnixMs = 60_000;

    /// An hourly backup that may run ten minutes late.
    const BACKUP: Heartbeat = Heartbeat {
        period_secs: 3_600,
        grace_secs: 600,
    };

    #[test]
    fn a_job_that_calls_in_on_time_stays_up() {
        let mut state = HeartbeatState::new(0);
        let mut tracker = Tracker::new();
        for hour in 1..=24 {
            let at = hour * 60 * MINUTE;
            state.ping(at);
            let result = BACKUP.check(&mut state, at + 69 * MINUTE);
            assert_eq!(result.outcome, Outcome::Up);
            assert!(tracker
                .record(Heartbeat::status_window(), &result, &[])
                .is_none());
        }
    }

    #[test]
    fn silence_beyond_period_and_grace_is_down_and_a_late_ping_recovers() {
        let mut state = HeartbeatState::new(0);
        let mut tracker = Tracker::new();
        let window = Heartbeat::status_window();
        state.ping(0);
        let fine = BACKUP.check(&mut state, 70 * MINUTE);
        assert_eq!(fine.outcome, Outcome::Up);
        let late = BACKUP.check(&mut state, 71 * MINUTE);
        assert_eq!(
            late.outcome,
            Outcome::Down {
                reason: "No ping for 71 minutes; one was expected every 60 minutes.".into()
            }
        );
        assert!(
            tracker.record(window, &late, &[]).is_some(),
            "an incident opens"
        );
        state.ping(95 * MINUTE);
        let back = BACKUP.check(&mut state, 96 * MINUTE);
        assert_eq!(back.outcome, Outcome::Up);
        assert!(
            tracker.record(window, &back, &[]).is_some(),
            "the incident closes"
        );
    }

    #[test]
    fn a_job_that_never_calls_in_goes_down_after_period_and_grace() {
        let mut state = HeartbeatState::new(0);
        assert_eq!(BACKUP.check(&mut state, 70 * MINUTE).outcome, Outcome::Up);
        let result = BACKUP.check(&mut state, 3 * 60 * MINUTE);
        assert_eq!(
            result.outcome,
            Outcome::Down {
                reason: "No ping yet after 3 hours; one was expected every 60 minutes.".into()
            }
        );
    }

    #[test]
    fn a_ping_from_before_a_clock_jump_is_measured_on_the_new_clock() {
        let mut state = HeartbeatState::new(0);
        state.ping(10 * 60 * MINUTE);
        // The clock is set back five hours: the ping counts as now.
        let now = 5 * 60 * MINUTE;
        assert_eq!(BACKUP.check(&mut state, now).outcome, Outcome::Up);
        assert_eq!(state.last_ping_ms, Some(now));
        let later = BACKUP.check(&mut state, now + 71 * MINUTE);
        assert!(matches!(later.outcome, Outcome::Down { .. }));
    }
}
