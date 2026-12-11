//! A request budget: at most `max` calls in any `window`, counted here so
//! an adapter stays below the provider's own limit (MONITORING §9.1).

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// At most `max` calls in any sliding `window`.
#[derive(Debug)]
pub(crate) struct Budget {
    max: usize,
    window: Duration,
    used: Mutex<VecDeque<Instant>>,
}

impl Budget {
    pub(crate) fn new(max: usize, window: Duration) -> Budget {
        Budget {
            max: max.max(1),
            window,
            used: Mutex::new(VecDeque::new()),
        }
    }

    /// How long until a call fits, or `None` when one fits now.
    pub(crate) fn wait(&self, now: Instant) -> Option<Duration> {
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        while used
            .front()
            .is_some_and(|&at| now.saturating_duration_since(at) >= self.window)
        {
            used.pop_front();
        }
        if used.len() < self.max {
            return None;
        }
        let oldest = *used.front()?;
        Some(
            self.window
                .saturating_sub(now.saturating_duration_since(oldest)),
        )
    }

    /// Counts one call made at `now`.
    pub(crate) fn take(&self, now: Instant) {
        self.used
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_budget_allows_max_calls_per_window_then_says_how_long_to_wait() {
        let budget = Budget::new(2, Duration::from_secs(60));
        let start = Instant::now();
        assert_eq!(budget.wait(start), None);
        budget.take(start);
        budget.take(start);
        let later = start + Duration::from_secs(20);
        assert_eq!(budget.wait(later), Some(Duration::from_secs(40)));
        assert_eq!(budget.wait(start + Duration::from_secs(60)), None);
    }
}
