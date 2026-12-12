//! Token buckets per client address and per project key.
//!
//! The state is a plain value the listener keeps between requests, and the
//! clock is an argument (milliseconds on any monotonic scale), so the limiter
//! is tested without sleeping. A bucket holds `burst` tokens and refills at
//! `per_minute`; it starts full. IPv6 clients share a bucket per /64, because
//! one host can use any address of its /64. At most `max_tracked` buckets of
//! each kind are kept: when full, buckets that have refilled completely go
//! first, then the one idle longest.

use std::collections::HashMap;
use std::hash::Hash;
use std::net::IpAddr;

use super::Limits;

/// The limiter's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateVerdict {
    /// Go ahead; one token was taken.
    Allow,
    /// Refused; a token is back after this many seconds (at least 1).
    RetryAfter(u64),
}

/// Thousandths of a token, so refill needs no floating point.
const MILLI: u64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Bucket {
    milli: u64,
    at_ms: u64,
}

/// The address a bucket is kept for: IPv4, or the first 64 bits of IPv6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum AddressKey {
    V4(u32),
    V6(u64),
}

impl AddressKey {
    fn of(client: IpAddr) -> Self {
        match client {
            IpAddr::V4(v4) => Self::V4(u32::from(v4)),
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => Self::V4(u32::from(v4)),
                None => Self::V6((u128::from(v6) >> 64) as u64),
            },
        }
    }
}

/// Rate state of intake; keep one for the life of the listener.
#[derive(Debug, Clone, Default)]
pub struct RateLimiter {
    addresses: HashMap<AddressKey, Bucket>,
    keys: HashMap<String, Bucket>,
}

impl RateLimiter {
    /// An empty limiter: every bucket starts full.
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes a token for one request from `client` at `now_ms`.
    pub fn check_address(&mut self, client: IpAddr, now_ms: u64, limits: &Limits) -> RateVerdict {
        let rule = Rule {
            per_minute: limits.address_per_minute,
            burst: limits.address_burst,
            max_tracked: limits.max_tracked,
        };
        take(&mut self.addresses, AddressKey::of(client), now_ms, rule)
    }

    /// Takes a token for one event sent with project key `key` at `now_ms`.
    pub fn check_key(&mut self, key: &str, now_ms: u64, limits: &Limits) -> RateVerdict {
        let rule = Rule {
            per_minute: limits.key_per_minute,
            burst: limits.key_burst,
            max_tracked: limits.max_tracked,
        };
        take(&mut self.keys, key.to_owned(), now_ms, rule)
    }

    /// Buckets kept now, addresses and keys together.
    pub fn tracked(&self) -> usize {
        self.addresses.len() + self.keys.len()
    }
}

#[derive(Debug, Clone, Copy)]
struct Rule {
    per_minute: u32,
    burst: u32,
    max_tracked: usize,
}

impl Rule {
    fn capacity(self) -> u64 {
        u64::from(self.burst) * MILLI
    }

    /// The bucket as it stands at `now_ms`.
    fn refilled(self, bucket: Bucket, now_ms: u64) -> Bucket {
        let elapsed = now_ms.saturating_sub(bucket.at_ms);
        // Tokens per minute times milli per token over ms per minute.
        let added = u128::from(elapsed) * u128::from(self.per_minute) / 60;
        let milli = (u128::from(bucket.milli) + added).min(u128::from(self.capacity()));
        Bucket {
            milli: u64::try_from(milli).unwrap_or(u64::MAX),
            at_ms: bucket.at_ms.max(now_ms),
        }
    }

    /// Whole seconds until a bucket holding `milli` has one token.
    fn wait(self, milli: u64) -> u64 {
        if self.per_minute == 0 || self.burst == 0 {
            return 3600;
        }
        let needed = u128::from(MILLI - milli.min(MILLI));
        let ms = (needed * 60).div_ceil(u128::from(self.per_minute));
        u64::try_from(ms.div_ceil(1000)).unwrap_or(u64::MAX).max(1)
    }
}

fn take<K: Eq + Hash>(
    buckets: &mut HashMap<K, Bucket>,
    key: K,
    now_ms: u64,
    rule: Rule,
) -> RateVerdict {
    if !buckets.contains_key(&key) && buckets.len() >= rule.max_tracked.max(1) {
        make_room(buckets, now_ms, rule);
    }
    let full = Bucket {
        milli: rule.capacity(),
        at_ms: now_ms,
    };
    let bucket = buckets.entry(key).or_insert(full);
    *bucket = rule.refilled(*bucket, now_ms);
    if bucket.milli >= MILLI {
        bucket.milli -= MILLI;
        RateVerdict::Allow
    } else {
        RateVerdict::RetryAfter(rule.wait(bucket.milli))
    }
}

fn make_room<K: Eq + Hash>(buckets: &mut HashMap<K, Bucket>, now_ms: u64, rule: Rule) {
    buckets.retain(|_, bucket| rule.refilled(*bucket, now_ms).milli < rule.capacity());
    if buckets.len() < rule.max_tracked.max(1) {
        return;
    }
    let oldest = buckets
        .iter()
        .min_by_key(|(_, bucket)| bucket.at_ms)
        .map(|(_, bucket)| bucket.at_ms);
    if let Some(oldest) = oldest {
        let mut removed = false;
        buckets.retain(|_, bucket| {
            let keep = removed || bucket.at_ms != oldest;
            removed |= !keep;
            keep
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> Limits {
        Limits {
            address_per_minute: 60,
            address_burst: 2,
            key_per_minute: 6,
            key_burst: 1,
            max_tracked: 3,
            ..Limits::default()
        }
    }

    #[test]
    fn a_burst_is_allowed_then_the_caller_waits_for_the_refill() {
        let mut limiter = RateLimiter::new();
        let client = IpAddr::from([198, 51, 100, 7]);
        let limits = limits();
        assert_eq!(
            limiter.check_address(client, 0, &limits),
            RateVerdict::Allow
        );
        assert_eq!(
            limiter.check_address(client, 0, &limits),
            RateVerdict::Allow
        );
        assert_eq!(
            limiter.check_address(client, 0, &limits),
            RateVerdict::RetryAfter(1)
        );
        assert_eq!(
            limiter.check_address(client, 1000, &limits),
            RateVerdict::Allow
        );
    }

    #[test]
    fn a_slow_key_rate_gives_a_longer_wait() {
        let mut limiter = RateLimiter::new();
        let limits = limits();
        assert_eq!(limiter.check_key("k", 0, &limits), RateVerdict::Allow);
        assert_eq!(
            limiter.check_key("k", 0, &limits),
            RateVerdict::RetryAfter(10)
        );
        assert_eq!(
            limiter.check_key("k", 4000, &limits),
            RateVerdict::RetryAfter(6)
        );
        assert_eq!(
            limiter.check_key("other", 4000, &limits),
            RateVerdict::Allow
        );
    }

    #[test]
    fn one_ipv6_slash_64_shares_a_bucket() {
        let mut limiter = RateLimiter::new();
        let limits = limits();
        let a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        limiter.check_address(a, 0, &limits);
        limiter.check_address(b, 0, &limits);
        assert_eq!(
            limiter.check_address(a, 0, &limits),
            RateVerdict::RetryAfter(1)
        );
    }

    #[test]
    fn a_clock_going_back_does_not_refill_or_panic() {
        let mut limiter = RateLimiter::new();
        let limits = limits();
        assert_eq!(limiter.check_key("k", 10_000, &limits), RateVerdict::Allow);
        assert_eq!(
            limiter.check_key("k", 0, &limits),
            RateVerdict::RetryAfter(10)
        );
    }

    #[test]
    fn memory_stays_bounded_under_many_addresses() {
        let mut limiter = RateLimiter::new();
        let limits = limits();
        for n in 0..10_000u32 {
            limiter.check_address(IpAddr::from(n.to_be_bytes()), 0, &limits);
        }
        assert!(limiter.tracked() <= limits.max_tracked);
    }
}
