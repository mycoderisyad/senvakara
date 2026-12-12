//! Response times in a log-linear histogram: fixed memory, mergeable,
//! quantiles with a known relative error.
//!
//! Values are microseconds. Below `2^(s+1)` every value has its own bin;
//! above, each power of two is cut into `2^s` bins of equal width, so a
//! bin is at most `2^-s` of its lower bound wide. A quantile is read as
//! the middle of its bin, which is within `2^-(s+1)` of every value in the
//! bin: 1.6 % for the fine histogram (`s = 5`) and 6.3 % for the coarse one
//! of each chart bucket (`s = 3`). Values from `2^36` µs (19 hours) up
//! share the last bin. The maximum is kept exactly.

/// Bits of the sub-bins per power of two.
pub(super) const FINE: u32 = 5;
pub(super) const COARSE: u32 = 3;
/// First power of two that no longer gets bins of its own.
const TOP_EXPONENT: u32 = 36;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Latency {
    sub_bits: u32,
    /// Empty until the first value, so a bucket with no timed request
    /// costs nothing.
    bins: Vec<u64>,
    count: u64,
    sum_us: u128,
    max_us: u64,
}

impl Latency {
    pub(super) fn new(sub_bits: u32) -> Latency {
        Latency {
            sub_bits,
            bins: Vec::new(),
            count: 0,
            sum_us: 0,
            max_us: 0,
        }
    }

    fn bin_count(&self) -> usize {
        let exact = 1usize << (self.sub_bits + 1);
        exact + (TOP_EXPONENT - self.sub_bits - 1) as usize * (1usize << self.sub_bits)
    }

    pub(super) fn count(&self) -> u64 {
        self.count
    }

    pub(super) fn add(&mut self, micros: u64) {
        if self.bins.is_empty() {
            self.bins = vec![0; self.bin_count()];
        }
        let index = self.index(micros).min(self.bins.len() - 1);
        self.bins[index] += 1;
        self.count += 1;
        self.sum_us += u128::from(micros);
        self.max_us = self.max_us.max(micros);
    }

    /// Adds another histogram of the same precision.
    pub(super) fn merge(&mut self, other: &Latency) {
        if other.count == 0 {
            return;
        }
        if self.bins.is_empty() {
            self.bins = vec![0; self.bin_count()];
        }
        for (mine, theirs) in self.bins.iter_mut().zip(&other.bins) {
            *mine += theirs;
        }
        self.count += other.count;
        self.sum_us += other.sum_us;
        self.max_us = self.max_us.max(other.max_us);
    }

    fn index(&self, micros: u64) -> usize {
        let s = self.sub_bits;
        if micros < 1 << (s + 1) {
            return micros as usize;
        }
        let exponent = 63 - micros.leading_zeros();
        if exponent >= TOP_EXPONENT {
            return self.bin_count() - 1;
        }
        let sub = (micros >> (exponent - s)) - (1 << s);
        (1usize << (s + 1)) + (exponent - s - 1) as usize * (1usize << s) + sub as usize
    }

    /// The middle of bin `index`, in microseconds.
    fn representative(&self, index: usize) -> f64 {
        let s = self.sub_bits;
        let exact = 1usize << (s + 1);
        if index < exact {
            return index as f64;
        }
        let per_octave = 1usize << s;
        let exponent = (index - exact) / per_octave + s as usize + 1;
        let sub = (index - exact) % per_octave;
        let width = 1u64 << (exponent - s as usize);
        let low = (per_octave as u64 + sub as u64) * width;
        low as f64 + width as f64 / 2.0
    }

    /// The `q` quantile (0 to 1) in milliseconds: the smallest bin whose
    /// running count reaches `ceil(q * count)`, never above the maximum.
    /// `None` when empty.
    pub(super) fn quantile_ms(&self, q: f64) -> Option<f64> {
        if self.count == 0 {
            return None;
        }
        let rank = ((q.clamp(0.0, 1.0) * self.count as f64).ceil() as u64).clamp(1, self.count);
        let mut seen = 0;
        for (index, bin) in self.bins.iter().enumerate() {
            seen += bin;
            if seen >= rank {
                let micros = self.representative(index).min(self.max_us as f64);
                return Some(micros / 1000.0);
            }
        }
        Some(self.max_us as f64 / 1000.0)
    }

    pub(super) fn max_ms(&self) -> Option<f64> {
        (self.count > 0).then(|| self.max_us as f64 / 1000.0)
    }

    pub(super) fn mean_ms(&self) -> Option<f64> {
        (self.count > 0).then(|| self.sum_us as f64 / self.count as f64 / 1000.0)
    }
}

/// Milliseconds as logged, in whole microseconds; `None` for a value that
/// is not a finite time.
pub(super) fn to_micros(ms: f64) -> Option<u64> {
    (ms.is_finite() && ms >= 0.0).then(|| (ms * 1000.0).round().min(u64::MAX as f64) as u64)
}
