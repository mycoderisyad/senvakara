//! Counts per key in bounded memory: exact until [`TOP_CAPACITY`] distinct
//! keys, then the Space-Saving algorithm (Metwally, Agrawal and El Abbadi,
//! 2005).
//!
//! When the table is full, a new key takes the slot of the key with the
//! smallest count `m`, starting at `m + 1` with an error of `m`. So every
//! count is an upper bound, the true count lies in `[count - error,
//! count]`, and `m` never exceeds `N / K` for `N` counted requests and `K`
//! slots: with `K = 1000`, a count is off by at most 0.1 % of all requests,
//! and every key with more than that share is in the table. A merge adds
//! the bounds of both sides, so after merges the bound is `2N / K` at most
//! (0.2 %). The other figures of a slot (errors, response times) count
//! only from when the key last entered the table.

use std::collections::{BTreeSet, HashMap};

use super::latency::to_micros;

/// Slots per table.
pub const TOP_CAPACITY: usize = 1000;

/// What a slot counts besides requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct KeyStats {
    /// Status 400 to 499.
    pub(super) client_errors: u64,
    /// Status 500 to 599.
    pub(super) server_errors: u64,
    pub(super) timed: u64,
    pub(super) time_sum_us: u64,
    pub(super) time_max_us: u64,
}

impl KeyStats {
    pub(super) fn of(status: u16, time_ms: Option<f64>) -> KeyStats {
        let micros = time_ms.and_then(to_micros);
        KeyStats {
            client_errors: u64::from((400..500).contains(&status)),
            server_errors: u64::from((500..600).contains(&status)),
            timed: u64::from(micros.is_some()),
            time_sum_us: micros.unwrap_or(0),
            time_max_us: micros.unwrap_or(0),
        }
    }

    fn add(&mut self, other: &KeyStats) {
        self.client_errors += other.client_errors;
        self.server_errors += other.server_errors;
        self.timed += other.timed;
        self.time_sum_us = self.time_sum_us.saturating_add(other.time_sum_us);
        self.time_max_us = self.time_max_us.max(other.time_max_us);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Slot {
    pub(super) key: Box<str>,
    pub(super) count: u64,
    /// How much `count` may be above the true count.
    pub(super) error: u64,
    pub(super) stats: KeyStats,
}

#[derive(Debug, Clone, Default)]
pub(super) struct TopCounter {
    slots: Vec<Slot>,
    index: HashMap<Box<str>, usize>,
    /// `(count, slot)`, so the smallest count is first.
    order: BTreeSet<(u64, usize)>,
    /// A key was ever dropped: keys not in the table may have counts up
    /// to the smallest one.
    saturated: bool,
}

impl TopCounter {
    pub(super) fn add(&mut self, key: &str, stats: &KeyStats) {
        if let Some(&at) = self.index.get(key) {
            self.bump(at, 1, stats);
            return;
        }
        if self.slots.len() < TOP_CAPACITY {
            let at = self.slots.len();
            self.slots.push(Slot {
                key: key.into(),
                count: 0,
                error: 0,
                stats: KeyStats::default(),
            });
            self.index.insert(key.into(), at);
            self.order.insert((0, at));
            self.bump(at, 1, stats);
            return;
        }
        let Some(&(smallest, at)) = self.order.iter().next() else {
            return;
        };
        self.saturated = true;
        let slot = &mut self.slots[at];
        self.index.remove(&slot.key);
        slot.key = key.into();
        slot.error = smallest;
        slot.stats = KeyStats::default();
        self.index.insert(key.into(), at);
        self.bump(at, 1, stats);
    }

    fn bump(&mut self, at: usize, by: u64, stats: &KeyStats) {
        let slot = &mut self.slots[at];
        self.order.remove(&(slot.count, at));
        slot.count += by;
        slot.stats.add(stats);
        self.order.insert((slot.count, at));
    }

    /// The count a key absent from the table may have had.
    fn floor(&self) -> u64 {
        if self.saturated {
            self.order.iter().next().map_or(0, |(count, _)| *count)
        } else {
            0
        }
    }

    /// Adds another table: a key missing on one side gets that side's
    /// floor added to its count and its error.
    pub(super) fn merge(&mut self, other: &TopCounter) {
        let (my_floor, their_floor) = (self.floor(), other.floor());
        let mut merged: HashMap<Box<str>, Slot> = HashMap::new();
        for slot in &self.slots {
            let mut slot = slot.clone();
            if !other.index.contains_key(&slot.key) {
                slot.count += their_floor;
                slot.error += their_floor;
            }
            merged.insert(slot.key.clone(), slot);
        }
        for theirs in &other.slots {
            match merged.get_mut(&theirs.key) {
                Some(mine) => {
                    mine.count += theirs.count;
                    mine.error += theirs.error;
                    mine.stats.add(&theirs.stats);
                }
                None => {
                    let mut slot = theirs.clone();
                    slot.count += my_floor;
                    slot.error += my_floor;
                    merged.insert(slot.key.clone(), slot);
                }
            }
        }
        let mut slots: Vec<Slot> = merged.into_values().collect();
        sort_by_count(&mut slots);
        let truncated = slots.len() > TOP_CAPACITY;
        slots.truncate(TOP_CAPACITY);
        self.saturated |= other.saturated || truncated;
        self.index = slots
            .iter()
            .enumerate()
            .map(|(at, slot)| (slot.key.clone(), at))
            .collect();
        self.order = slots
            .iter()
            .enumerate()
            .map(|(at, slot)| (slot.count, at))
            .collect();
        self.slots = slots;
    }

    pub(super) fn slots(&self) -> &[Slot] {
        &self.slots
    }

    /// Whether every count is exact.
    pub(super) fn exact(&self) -> bool {
        !self.saturated && self.slots.iter().all(|slot| slot.error == 0)
    }
}

/// Largest count first, then by key, so equal counts list in a fixed order.
pub(super) fn sort_by_count(slots: &mut [Slot]) {
    slots.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.key.cmp(&b.key)));
}
