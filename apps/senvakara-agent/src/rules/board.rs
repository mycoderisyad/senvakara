//! The newest observation of every signal and subject, where collectors
//! post and the rules read.

use std::collections::HashMap;
use std::sync::Mutex;

use senvakara_monitor_core::rules::Value;

/// Most `(signal, subject)` pairs kept: a little above the default series
/// cap, at roughly 100 bytes each about 400 KiB.
pub const MAX_OBSERVED: usize = 4096;

/// An observation older than this is forgotten when room is needed.
const STALE_MS: i64 = 60 * 60 * 1000;

/// Per signal, per subject: when it was observed (Unix ms) and the value.
type Values = HashMap<String, HashMap<String, (i64, Value)>>;

/// The board. Posting replaces the previous value of the pair.
#[derive(Debug, Default)]
pub struct Board {
    values: Mutex<Values>,
}

impl Board {
    pub fn new() -> Self {
        Self::default()
    }

    /// Posts `value` of `signal` for `subject`, observed at `at_ms`. A new
    /// pair on a full board first pushes out observations older than an
    /// hour; when none is that old the new pair is not kept.
    pub fn post(&self, signal: &str, subject: &str, at_ms: i64, value: Value) {
        let mut values = self.values.lock().unwrap();
        if let Some(slot) = values.get_mut(signal).and_then(|m| m.get_mut(subject)) {
            *slot = (at_ms, value);
            return;
        }
        if count(&values) >= MAX_OBSERVED {
            let horizon = at_ms.saturating_sub(STALE_MS);
            for subjects in values.values_mut() {
                subjects.retain(|_, (at, _)| *at >= horizon);
            }
            values.retain(|_, subjects| !subjects.is_empty());
            if count(&values) >= MAX_OBSERVED {
                return;
            }
        }
        values
            .entry(signal.to_string())
            .or_default()
            .insert(subject.to_string(), (at_ms, value));
    }

    /// The newest observation of `signal` for each subject.
    pub fn of_signal(&self, signal: &str) -> HashMap<String, (i64, Value)> {
        self.values
            .lock()
            .unwrap()
            .get(signal)
            .cloned()
            .unwrap_or_default()
    }

    /// Pairs on the board.
    pub fn len(&self) -> usize {
        count(&self.values.lock().unwrap())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn count(values: &Values) -> usize {
    values.values().map(HashMap::len).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_post_replaces_the_previous_value_of_its_pair() {
        let board = Board::new();
        board.post("cpu.percent", "host", 1_000, Value::Number(5.0));
        board.post("cpu.percent", "host", 2_000, Value::Number(7.0));
        board.post("cpu.percent", "unit:a", 2_000, Value::Number(1.0));
        let seen = board.of_signal("cpu.percent");
        assert_eq!(seen["host"], (2_000, Value::Number(7.0)));
        assert_eq!(board.len(), 2);
        assert!(board.of_signal("pids").is_empty());
    }

    #[test]
    fn a_full_board_pushes_out_stale_pairs_and_otherwise_refuses_new_ones() {
        let board = Board::new();
        for i in 0..MAX_OBSERVED {
            board.post("pids", &format!("unit:{i}"), 0, Value::Number(1.0));
        }
        let fresh = STALE_MS / 2;
        board.post("pids", "unit:new", fresh, Value::Number(1.0));
        assert_eq!(board.len(), MAX_OBSERVED);
        assert!(!board.of_signal("pids").contains_key("unit:new"));
        board.post("pids", "unit:later", STALE_MS + 1, Value::Number(1.0));
        assert_eq!(board.len(), 1);
        assert!(board.of_signal("pids").contains_key("unit:later"));
    }
}
