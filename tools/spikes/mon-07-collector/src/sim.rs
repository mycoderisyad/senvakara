//! `simulate`: inserts N days of synthetic samples at full speed through the real
//! insert / roll-up / prune code, then reports bytes per tier.

use crate::store::{file_len, Retention, Schema, Store};
use std::path::Path;
use std::time::Instant;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[derive(Clone, Copy)]
enum Kind {
    /// per-tick delta of a counter: scale is the order of magnitude of the maximum
    Delta(u64),
    /// large slowly moving gauge (memory in bytes or kB, free space)
    Gauge,
    /// small gauge (pids, load x100, pressure x100)
    Small(i64),
    /// log counter: mostly absent
    Sparse,
}

/// Mirrors the series mix the collector produces: a host block of 39 series,
/// then groups of five per cgroup (cpu delta, memory gauge, io read delta, io
/// write delta, pids), then `sparse` log counters.
fn layout(n: usize, sparse: usize) -> Vec<Kind> {
    let mut k = Vec::new();
    for _ in 0..8 { k.push(Kind::Delta(1500)); } // cpu jiffies
    for _ in 0..8 { k.push(Kind::Gauge); } // meminfo kB
    for _ in 0..3 { k.push(Kind::Small(300)); } // load
    for i in 0..6 { k.push(Kind::Delta([50, 400, 50, 400, 1500, 3000][i])); } // disk
    for i in 0..6 { k.push(Kind::Delta([200_000, 300, 2, 200_000, 300, 2][i])); } // net
    for _ in 0..5 { k.push(Kind::Small(400)); } // pressure
    for _ in 0..3 { k.push(Kind::Gauge); } // fs
    while k.len() < n.saturating_sub(sparse) {
        k.push(Kind::Delta(1_500_000));
        k.push(Kind::Gauge);
        k.push(Kind::Delta(100_000));
        k.push(Kind::Delta(100_000));
        k.push(Kind::Small(60));
    }
    k.truncate(n.saturating_sub(sparse));
    for _ in 0..sparse { k.push(Kind::Sparse); }
    k
}

pub struct Params {
    pub schema: Schema,
    pub series: usize,
    pub sparse: usize,
    pub days: u64,
    pub page_size: u32,
    pub batch_ticks: usize,
    pub maintain_every_s: i64,
}

pub fn run(db: &Path, p: &Params, ret: Retention) -> Result<(), Box<dyn std::error::Error>> {
    for ext in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", db.display()));
    }
    let mut store = Store::open(db, p.schema, ret, p.page_size, 512)?;
    let kinds = layout(p.series, p.sparse);
    let sids: Vec<i64> = (0..kinds.len()).map(|i| store.series_id(&format!("s{i}"))).collect::<Result<_, _>>()?;
    let mut state: Vec<i64> = kinds
        .iter()
        .enumerate()
        .map(|(i, k)| match k {
            Kind::Gauge => 5_000_000 + (i as i64 * 7_919_113) % 900_000_000,
            Kind::Small(m) => m / 3,
            _ => 0,
        })
        .collect();
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let t0: i64 = 1_800_000_000 / 86400 * 86400;
    let total_ticks = p.days as i64 * 5760;
    let started = Instant::now();
    let mut batch: Vec<(i64, Vec<(i64, i64)>)> = Vec::with_capacity(p.batch_ticks);
    let mut last_maint = t0;
    let mut rows = 0u64;
    for t in 0..total_ticks {
        let ts = t0 + t * 15;
        let mut vals = Vec::with_capacity(kinds.len());
        for (i, k) in kinds.iter().enumerate() {
            let r = rng.next();
            let v = match *k {
                Kind::Delta(scale) => {
                    let div = if r % 17 == 0 { 1 } else { 8 };
                    if r % 3 == 0 { 0 } else { ((r >> 8) % (scale.max(8) / div)) as i64 }
                }
                Kind::Gauge => {
                    let step = ((r >> 8) % 20_001) as i64 - 10_000;
                    state[i] = (state[i] + step * (1 + (i as i64 % 5))).max(1000);
                    state[i]
                }
                Kind::Small(m) => {
                    let step = ((r >> 8) % 7) as i64 - 3;
                    state[i] = (state[i] + step).clamp(0, m);
                    state[i]
                }
                Kind::Sparse => {
                    if r % 10 < 7 { continue } else { 1 + ((r >> 8) % 4) as i64 }
                }
            };
            vals.push((sids[i], v));
        }
        rows += vals.len() as u64;
        batch.push((ts, vals));
        if batch.len() >= p.batch_ticks {
            store.insert_ticks(&mut batch)?;
            batch.clear();
        }
        if ts - last_maint >= p.maintain_every_s {
            if !batch.is_empty() {
                store.insert_ticks(&mut batch)?;
                batch.clear();
            }
            store.maintain(ts)?;
            last_maint = ts;
        }
    }
    if !batch.is_empty() {
        store.insert_ticks(&mut batch)?;
    }
    let end = t0 + total_ticks * 15;
    store.maintain(end)?;
    let secs = started.elapsed().as_secs_f64();

    let wal = file_len(&db.with_extension("db-wal"));
    let file = file_len(db);
    let stats = store.tier_stats()?;
    // read benchmark: one cgroup memory series (index 20) over 24 h of 1 min, 48 h of 15 s, 180 d of 15 min
    let sid = sids[sids.len().min(21) - 1];
    let mut bench = Vec::new();
    for (tier, a, b) in [("s15", end - 48 * 3600, end), ("r1", end - 86400, end), ("r15", end - 180 * 86400, end)] {
        let t = Instant::now();
        let n = store.read_series(tier, sid, a, b)?;
        bench.push(format!("{tier}:{n}pts/{:.0}ms", t.elapsed().as_secs_f64() * 1000.0));
    }
    let _ = store.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0));
    let after_ckpt = file_len(db);
    store.conn.execute_batch("VACUUM")?;
    let _ = store.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0));
    let vacuumed = file_len(db);
    let covered = |tier: &str| -> f64 {
        match tier {
            "raw15s" => (p.days as f64).min(ret.raw as f64 / 86400.0),
            "roll1m" => (p.days as f64).min(ret.r1 as f64 / 86400.0),
            _ => (p.days as f64).min(ret.r15 as f64 / 86400.0),
        }
    };
    let ns = kinds.len() as f64;
    print!("RESULT roll_cols={} schema={} page={} series={} days={} secs={:.1} rows_inserted={} file_B={} wal_B={} file_after_checkpoint_B={} file_after_vacuum_B={}",
        crate::store::ROLL_COLS.load(std::sync::atomic::Ordering::Relaxed), p.schema.name(), p.page_size, kinds.len(), p.days, secs, rows, file, wal, after_ckpt, vacuumed);
    for (tier, bytes, nrows) in &stats {
        if tier == "other" {
            print!(" other_B={bytes}");
        } else {
            print!(" {tier}_B={bytes} {tier}_rows={nrows} {tier}_B_per_series_day={:.1}", *bytes as f64 / ns / covered(tier));
        }
    }
    println!(" read={}", bench.join(","));
    Ok(())
}
