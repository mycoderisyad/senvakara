//! In-memory cache of GET bodies with their ETags, for conditional requests.
//!
//! An entry is keyed by URL and a keyed hash of the token, never the token
//! itself, so two tokens never share an answer. The cache is bounded by entry
//! count and total bytes, dropping the oldest entry first.

use std::collections::{HashMap, VecDeque};

/// Most entries kept.
const MAX_ENTRIES: usize = 256;
/// Most body bytes kept across all entries.
const MAX_BYTES: usize = 8 * 1024 * 1024;

/// URL plus the token's hash.
pub(crate) type Key = (String, u64);

#[derive(Debug, Default)]
pub(crate) struct Cache {
    entries: HashMap<Key, Entry>,
    /// Keys from oldest to newest stored.
    order: VecDeque<Key>,
    bytes: usize,
}

#[derive(Debug)]
struct Entry {
    etag: String,
    body: Vec<u8>,
}

impl Cache {
    pub(crate) fn etag(&self, key: &Key) -> Option<&str> {
        self.entries.get(key).map(|entry| entry.etag.as_str())
    }

    pub(crate) fn body(&self, key: &Key) -> Option<&[u8]> {
        self.entries.get(key).map(|entry| entry.body.as_slice())
    }

    /// Stores `body` under `key`, replacing an older answer and dropping the
    /// oldest entries until the cache is within its bounds.
    pub(crate) fn store(&mut self, key: Key, etag: String, body: Vec<u8>) {
        self.remove(&key);
        if body.len() > MAX_BYTES {
            return;
        }
        while self.order.len() >= MAX_ENTRIES || self.bytes + body.len() > MAX_BYTES {
            let Some(oldest) = self.order.front().cloned() else {
                break;
            };
            self.remove(&oldest);
        }
        self.bytes += body.len();
        self.order.push_back(key.clone());
        self.entries.insert(key, Entry { etag, body });
    }

    fn remove(&mut self, key: &Key) {
        if let Some(entry) = self.entries.remove(key) {
            self.bytes -= entry.body.len();
            self.order.retain(|stored| stored != key);
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: usize) -> Key {
        (format!("https://api.github.com/x/{n}"), 7)
    }

    #[test]
    fn a_stored_answer_comes_back_with_its_etag() {
        let mut cache = Cache::default();
        cache.store(key(1), "\"abc\"".into(), b"{}".to_vec());
        assert_eq!(cache.etag(&key(1)), Some("\"abc\""));
        assert_eq!(cache.body(&key(1)), Some(&b"{}"[..]));
        assert_eq!(cache.etag(&("https://api.github.com/x/1".into(), 8)), None);
    }

    #[test]
    fn the_oldest_entry_goes_when_the_cache_is_full() {
        let mut cache = Cache::default();
        for n in 0..=MAX_ENTRIES {
            cache.store(key(n), "e".into(), vec![0; 4]);
        }
        assert_eq!(cache.len(), MAX_ENTRIES);
        assert_eq!(cache.etag(&key(0)), None);
        assert!(cache.etag(&key(MAX_ENTRIES)).is_some());
    }

    #[test]
    fn large_bodies_push_out_old_ones_to_stay_under_the_byte_bound() {
        let mut cache = Cache::default();
        cache.store(key(1), "e".into(), vec![0; MAX_BYTES / 2]);
        cache.store(key(2), "e".into(), vec![0; MAX_BYTES / 2]);
        cache.store(key(3), "e".into(), vec![0; 10]);
        assert_eq!(cache.etag(&key(1)), None);
        assert!(cache.etag(&key(2)).is_some() && cache.etag(&key(3)).is_some());
        cache.store(key(4), "e".into(), vec![0; MAX_BYTES + 1]);
        assert_eq!(cache.etag(&key(4)), None);
    }
}
