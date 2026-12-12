//! The packed value blobs of MON-SPIKE-07: one row per timestamp, the values
//! of every series in that row in one blob, ordered by series id.
//!
//! ```text
//! raw row       per series: varint id gap, zigzag varint value
//! roll-up row   per series: varint id gap, zigzag varint min, max, sum,
//!               varint count
//! ```
//!
//! The id gap of the first entry is the id itself; later gaps are at least
//! one. A blob that breaks these rules is reported as damaged (`None`),
//! never a panic.

/// What a roll-up keeps of the samples in its bucket. The spike measured
/// min, max and mean; the sum replaces the mean so the next roll-up and the
/// mean stay exact, and the count shows gaps (fewer samples than the bucket
/// holds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Agg {
    pub(crate) min: i64,
    pub(crate) max: i64,
    pub(crate) sum: i64,
    pub(crate) count: u32,
}

impl Agg {
    pub(crate) fn of(value: i64) -> Self {
        Self {
            min: value,
            max: value,
            sum: value,
            count: 1,
        }
    }

    pub(crate) fn merge(&mut self, other: &Agg) {
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
        self.sum = self.sum.saturating_add(other.sum);
        self.count = self.count.saturating_add(other.count);
    }

    pub(crate) fn mean(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.sum as f64 / self.count as f64
        }
    }
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn get_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *buf.get(*pos)?;
        *pos += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn zigzag(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

fn unzigzag(value: u64) -> i64 {
    ((value >> 1) as i64) ^ -((value & 1) as i64)
}

/// Walks the entries of a blob; `None` from [`Entries::next_id`] after the
/// last one, `Err` on damage.
struct Entries<'a> {
    buf: &'a [u8],
    pos: usize,
    last: i64,
}

impl<'a> Entries<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self {
            buf,
            pos: 0,
            last: 0,
        }
    }

    fn next_id(&mut self) -> Result<Option<i64>, ()> {
        if self.pos == self.buf.len() {
            return Ok(None);
        }
        let gap = get_varint(self.buf, &mut self.pos).ok_or(())?;
        if gap == 0 || gap > i64::MAX as u64 {
            return Err(());
        }
        self.last = self.last.checked_add(gap as i64).ok_or(())?;
        Ok(Some(self.last))
    }

    fn value(&mut self) -> Result<i64, ()> {
        get_varint(self.buf, &mut self.pos).map(unzigzag).ok_or(())
    }

    fn agg(&mut self) -> Result<Agg, ()> {
        let min = self.value()?;
        let max = self.value()?;
        let sum = self.value()?;
        let count = get_varint(self.buf, &mut self.pos).ok_or(())?;
        Ok(Agg {
            min,
            max,
            sum,
            count: u32::try_from(count).map_err(|_| ())?,
        })
    }
}

/// Encodes `(id, value)` pairs that are sorted by id, ids at least 1.
pub(crate) fn encode_raw(entries: &[(i64, i64)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(entries.len() * 4);
    let mut last = 0;
    for &(id, value) in entries {
        put_varint(&mut out, (id - last) as u64);
        put_varint(&mut out, zigzag(value));
        last = id;
    }
    out
}

pub(crate) fn decode_raw(blob: &[u8]) -> Option<Vec<(i64, i64)>> {
    let mut entries = Entries::new(blob);
    let mut out = Vec::new();
    while let Some(id) = entries.next_id().ok()? {
        out.push((id, entries.value().ok()?));
    }
    Some(out)
}

/// Encodes `(id, aggregate)` pairs that are sorted by id, ids at least 1.
pub(crate) fn encode_agg(entries: &[(i64, Agg)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(entries.len() * 10);
    let mut last = 0;
    for (id, agg) in entries {
        let id = *id;
        put_varint(&mut out, (id - last) as u64);
        put_varint(&mut out, zigzag(agg.min));
        put_varint(&mut out, zigzag(agg.max));
        put_varint(&mut out, zigzag(agg.sum));
        put_varint(&mut out, u64::from(agg.count));
        last = id;
    }
    out
}

pub(crate) fn decode_agg(blob: &[u8]) -> Option<Vec<(i64, Agg)>> {
    let mut entries = Entries::new(blob);
    let mut out = Vec::new();
    while let Some(id) = entries.next_id().ok()? {
        out.push((id, entries.agg().ok()?));
    }
    Some(out)
}

/// Adds `more` to `acc`, both sorted by id, keeping the result sorted.
pub(crate) fn merge_sorted(acc: &mut Vec<(i64, Agg)>, more: Vec<(i64, Agg)>) {
    if acc.is_empty() {
        *acc = more;
        return;
    }
    let mut out = Vec::with_capacity(acc.len().max(more.len()));
    let (mut i, mut j) = (0, 0);
    while i < acc.len() && j < more.len() {
        let (a, b) = (acc[i], more[j]);
        match a.0.cmp(&b.0) {
            std::cmp::Ordering::Less => {
                out.push(a);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(b);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                let mut merged = a.1;
                merged.merge(&b.1);
                out.push((a.0, merged));
                i += 1;
                j += 1;
            }
        }
    }
    out.extend_from_slice(&acc[i..]);
    out.extend_from_slice(&more[j..]);
    *acc = out;
}

/// The value of series `id` in a raw blob: `Some(None)` when the row has no
/// value for it, `None` when the blob is damaged.
pub(crate) fn find_raw(blob: &[u8], id: i64) -> Option<Option<i64>> {
    let mut entries = Entries::new(blob);
    while let Some(found) = entries.next_id().ok()? {
        let value = entries.value().ok()?;
        if found == id {
            return Some(Some(value));
        }
        if found > id {
            break;
        }
    }
    Some(None)
}

/// Like [`find_raw`] for a roll-up blob.
pub(crate) fn find_agg(blob: &[u8], id: i64) -> Option<Option<Agg>> {
    let mut entries = Entries::new(blob);
    while let Some(found) = entries.next_id().ok()? {
        let agg = entries.agg().ok()?;
        if found == id {
            return Some(Some(agg));
        }
        if found > id {
            break;
        }
    }
    Some(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_of_every_size_and_sign_round_trip() {
        let values = [0, 1, -1, 63, -64, 64, 1 << 40, i64::MAX, i64::MIN];
        let entries: Vec<(i64, i64)> = values
            .iter()
            .enumerate()
            .map(|(i, v)| (i as i64 * 3 + 1, *v))
            .collect();
        let blob = encode_raw(&entries);
        assert_eq!(decode_raw(&blob).unwrap(), entries);
        assert_eq!(find_raw(&blob, 4), Some(Some(1)));
        assert_eq!(find_raw(&blob, 5), Some(None));
        assert_eq!(find_raw(&blob, 1000), Some(None));
    }

    #[test]
    fn aggregates_round_trip_and_merge() {
        let mut a = Agg::of(5);
        a.merge(&Agg::of(-2));
        a.merge(&Agg::of(9));
        assert_eq!((a.min, a.max, a.sum, a.count), (-2, 9, 12, 3));
        assert_eq!(a.mean(), 4.0);
        let entries = vec![(2, a), (7, Agg::of(1))];
        let blob = encode_agg(&entries);
        assert_eq!(decode_agg(&blob).unwrap(), entries);
        assert_eq!(find_agg(&blob, 7), Some(Some(Agg::of(1))));

        let mut acc = entries.clone();
        merge_sorted(&mut acc, vec![(1, Agg::of(3)), (7, Agg::of(5))]);
        let ids: Vec<i64> = acc.iter().map(|e| e.0).collect();
        assert_eq!(ids, [1, 2, 7]);
        assert_eq!((acc[2].1.sum, acc[2].1.count), (6, 2));
    }

    #[test]
    fn a_damaged_blob_is_reported_and_never_panics() {
        assert_eq!(decode_raw(&[]), Some(Vec::new()));
        // A gap of zero, a cut value, an endless varint.
        assert_eq!(decode_raw(&[0, 2]), None);
        assert_eq!(decode_raw(&[1]), None);
        assert_eq!(decode_raw(&[0xff; 12]), None);
        assert_eq!(decode_agg(&[1, 2, 2]), None);
        assert_eq!(find_raw(&[1, 0x80], 1), None);
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        for _ in 0..5_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let len = (seed % 24) as usize;
            let blob: Vec<u8> = (0..len).map(|i| (seed >> (i % 8 * 8)) as u8).collect();
            let _ = decode_raw(&blob);
            let _ = decode_agg(&blob);
            let _ = find_agg(&blob, 3);
        }
    }
}
