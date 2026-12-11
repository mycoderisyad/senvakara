//! The tiered store. Four schemas share one interface so they can be compared
//! by measurement (`simulate`). All values are integers (counters are stored
//! as per-tick deltas, ratios as hundredths), all timestamps are epoch seconds.

use crate::enc::{put_ivar, put_uvar, Reader};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Schema {
    /// One row per (ts, series), ordinary rowid table plus an index on (ts, sid).
    Rowid,
    /// One row per (ts, series), WITHOUT ROWID, primary key (ts, sid).
    Narrow,
    /// One row per (ts, series), WITHOUT ROWID, primary key (sid, ts).
    NarrowSid,
    /// One row per ts, integer primary key, values packed in a varint blob.
    Packed,
}

impl Schema {
    pub fn parse(s: &str) -> Option<Schema> {
        match s {
            "rowid" => Some(Schema::Rowid),
            "narrow" => Some(Schema::Narrow),
            "narrow-sid" => Some(Schema::NarrowSid),
            "packed" => Some(Schema::Packed),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Schema::Rowid => "rowid",
            Schema::Narrow => "narrow",
            Schema::NarrowSid => "narrow-sid",
            Schema::Packed => "packed",
        }
    }
}

/// Retention per tier, in seconds.
#[derive(Clone, Copy)]
pub struct Retention {
    pub raw: i64,
    pub r1: i64,
    pub r15: i64,
}

impl Default for Retention {
    fn default() -> Self {
        Retention { raw: 48 * 3600, r1: 14 * 86400, r15: 180 * 86400 }
    }
}

pub struct Store {
    pub conn: Connection,
    pub schema: Schema,
    pub ret: Retention,
    ids: HashMap<String, i64>,
}

#[derive(Default, Clone, Copy)]
struct Agg {
    mn: i64,
    mx: i64,
    sum: i64,
    n: i64,
}

impl Agg {
    fn add(&mut self, mn: i64, mx: i64, sum: i64, n: i64) {
        if self.n == 0 {
            *self = Agg { mn, mx, sum, n };
        } else {
            self.mn = self.mn.min(mn);
            self.mx = self.mx.max(mx);
            self.sum += sum;
            self.n += n;
        }
    }
    fn avg(&self) -> i64 {
        (self.sum + self.n / 2) / self.n.max(1)
    }
}

fn encode_raw(vals: &[(i64, i64)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vals.len() * 3);
    let mut prev = 0i64;
    for &(sid, v) in vals {
        put_uvar(&mut out, (sid - prev) as u64);
        put_ivar(&mut out, v);
        prev = sid;
    }
    out
}

pub fn decode_raw(b: &[u8]) -> Vec<(i64, i64)> {
    let mut r = Reader::new(b);
    let mut sid = 0i64;
    let mut out = Vec::new();
    while !r.done() {
        sid += r.uvar() as i64;
        out.push((sid, r.ivar()));
    }
    out
}

/// Columns kept in a packed roll-up row: 3 = min, max, avg (default); 2 = max, avg; 1 = avg.
pub static ROLL_COLS: AtomicU8 = AtomicU8::new(3);

fn encode_roll(m: &BTreeMap<i64, Agg>) -> Vec<u8> {
    let cols = ROLL_COLS.load(Ordering::Relaxed);
    let mut out = Vec::with_capacity(m.len() * 6);
    let mut prev = 0i64;
    for (&sid, a) in m {
        put_uvar(&mut out, (sid - prev) as u64);
        if cols >= 3 {
            put_ivar(&mut out, a.mn);
        }
        if cols >= 2 {
            put_ivar(&mut out, a.mx);
        }
        put_ivar(&mut out, a.avg());
        prev = sid;
    }
    out
}

fn decode_roll(b: &[u8]) -> Vec<(i64, i64, i64, i64)> {
    let mut r = Reader::new(b);
    let mut sid = 0i64;
    let cols = ROLL_COLS.load(Ordering::Relaxed);
    let mut out = Vec::new();
    while !r.done() {
        sid += r.uvar() as i64;
        let mn = if cols >= 3 { r.ivar() } else { 0 };
        let mx = if cols >= 2 { r.ivar() } else { 0 };
        let av = r.ivar();
        // with fewer columns, the missing ones fall back to the average so a roll-up of a roll-up stays defined
        out.push((sid, if cols >= 3 { mn } else { av }, if cols >= 2 { mx } else { av }, av));
    }
    out
}

impl Store {
    pub fn open(path: &Path, schema: Schema, ret: Retention, page_size: u32, cache_kb: i64) -> rusqlite::Result<Store> {
        let conn = Connection::open(path)?;
        // page_size only takes effect on a new database, before the first table.
        conn.execute_batch(&format!("PRAGMA page_size={page_size};"))?;
        let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        conn.execute_batch(&format!(
            "PRAGMA synchronous=NORMAL; PRAGMA cache_size=-{cache_kb}; PRAGMA mmap_size=0; \
             PRAGMA wal_autocheckpoint=256; PRAGMA journal_size_limit=1048576; PRAGMA temp_store=FILE;"
        ))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS series(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
             CREATE TABLE IF NOT EXISTS meta(k TEXT PRIMARY KEY, v INTEGER NOT NULL) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS selfcost(ts INTEGER PRIMARY KEY, rss_kb INTEGER, hwm_kb INTEGER, cpu_ticks INTEGER,
                wr_bytes INTEGER, j_rss_kb INTEGER, j_hwm_kb INTEGER, j_cpu_ticks INTEGER, tick_us INTEGER, series INTEGER);",
        )?;
        let ddl = match schema {
            Schema::Rowid => {
                "CREATE TABLE IF NOT EXISTS s15(ts INTEGER NOT NULL, sid INTEGER NOT NULL, v INTEGER NOT NULL);
                 CREATE INDEX IF NOT EXISTS s15_i ON s15(ts, sid);
                 CREATE TABLE IF NOT EXISTS r1(ts INTEGER NOT NULL, sid INTEGER NOT NULL, mn INTEGER NOT NULL, mx INTEGER NOT NULL, av INTEGER NOT NULL);
                 CREATE INDEX IF NOT EXISTS r1_i ON r1(ts, sid);
                 CREATE TABLE IF NOT EXISTS r15(ts INTEGER NOT NULL, sid INTEGER NOT NULL, mn INTEGER NOT NULL, mx INTEGER NOT NULL, av INTEGER NOT NULL);
                 CREATE INDEX IF NOT EXISTS r15_i ON r15(ts, sid);"
            }
            Schema::Narrow => {
                "CREATE TABLE IF NOT EXISTS s15(ts INTEGER NOT NULL, sid INTEGER NOT NULL, v INTEGER NOT NULL, PRIMARY KEY(ts, sid)) WITHOUT ROWID;
                 CREATE TABLE IF NOT EXISTS r1(ts INTEGER NOT NULL, sid INTEGER NOT NULL, mn INTEGER NOT NULL, mx INTEGER NOT NULL, av INTEGER NOT NULL, PRIMARY KEY(ts, sid)) WITHOUT ROWID;
                 CREATE TABLE IF NOT EXISTS r15(ts INTEGER NOT NULL, sid INTEGER NOT NULL, mn INTEGER NOT NULL, mx INTEGER NOT NULL, av INTEGER NOT NULL, PRIMARY KEY(ts, sid)) WITHOUT ROWID;"
            }
            Schema::NarrowSid => {
                "CREATE TABLE IF NOT EXISTS s15(sid INTEGER NOT NULL, ts INTEGER NOT NULL, v INTEGER NOT NULL, PRIMARY KEY(sid, ts)) WITHOUT ROWID;
                 CREATE TABLE IF NOT EXISTS r1(sid INTEGER NOT NULL, ts INTEGER NOT NULL, mn INTEGER NOT NULL, mx INTEGER NOT NULL, av INTEGER NOT NULL, PRIMARY KEY(sid, ts)) WITHOUT ROWID;
                 CREATE TABLE IF NOT EXISTS r15(sid INTEGER NOT NULL, ts INTEGER NOT NULL, mn INTEGER NOT NULL, mx INTEGER NOT NULL, av INTEGER NOT NULL, PRIMARY KEY(sid, ts)) WITHOUT ROWID;"
            }
            Schema::Packed => {
                "CREATE TABLE IF NOT EXISTS s15(ts INTEGER PRIMARY KEY, v BLOB NOT NULL);
                 CREATE TABLE IF NOT EXISTS r1(ts INTEGER PRIMARY KEY, v BLOB NOT NULL);
                 CREATE TABLE IF NOT EXISTS r15(ts INTEGER PRIMARY KEY, v BLOB NOT NULL);"
            }
        };
        conn.execute_batch(ddl)?;
        let mut ids = HashMap::new();
        {
            let mut st = conn.prepare("SELECT id, name FROM series")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for r in rows {
                let (id, name) = r?;
                ids.insert(name, id);
            }
        }
        Ok(Store { conn, schema, ret, ids })
    }

    pub fn series_id(&mut self, name: &str) -> rusqlite::Result<i64> {
        if let Some(&id) = self.ids.get(name) {
            return Ok(id);
        }
        self.conn.execute("INSERT INTO series(name) VALUES(?1)", params![name])?;
        let id = self.conn.last_insert_rowid();
        self.ids.insert(name.to_string(), id);
        Ok(id)
    }

    /// Insert several ticks in one transaction. Each tick's values are sorted by series id.
    pub fn insert_ticks(&mut self, ticks: &mut [(i64, Vec<(i64, i64)>)]) -> rusqlite::Result<()> {
        let schema = self.schema;
        let tx = self.conn.transaction()?;
        {
            match schema {
                Schema::Packed => {
                    let mut st = tx.prepare_cached("INSERT OR REPLACE INTO s15(ts, v) VALUES(?1, ?2)")?;
                    for (ts, vals) in ticks.iter_mut() {
                        vals.sort_unstable_by_key(|x| x.0);
                        st.execute(params![*ts, encode_raw(vals)])?;
                    }
                }
                Schema::NarrowSid => {
                    let mut st = tx.prepare_cached("INSERT OR REPLACE INTO s15(sid, ts, v) VALUES(?1, ?2, ?3)")?;
                    for (ts, vals) in ticks.iter() {
                        for &(sid, v) in vals {
                            st.execute(params![sid, *ts, v])?;
                        }
                    }
                }
                _ => {
                    let mut st = tx.prepare_cached("INSERT OR REPLACE INTO s15(ts, sid, v) VALUES(?1, ?2, ?3)")?;
                    for (ts, vals) in ticks.iter() {
                        for &(sid, v) in vals {
                            st.execute(params![*ts, sid, v])?;
                        }
                    }
                }
            }
        }
        tx.commit()
    }

    fn meta(&self, k: &str) -> rusqlite::Result<Option<i64>> {
        self.conn.query_row("SELECT v FROM meta WHERE k=?1", params![k], |r| r.get(0)).optional()
    }

    fn set_meta(&self, k: &str, v: i64) -> rusqlite::Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO meta(k, v) VALUES(?1, ?2)", params![k, v])?;
        Ok(())
    }

    /// Roll up every complete minute and 15-minute window before `now`, then prune by tier.
    pub fn maintain(&mut self, now: i64) -> rusqlite::Result<()> {
        let m_end = now / 60 * 60;
        let from1 = match self.meta("r1_done")? {
            Some(v) => Some(v),
            None => self
                .conn
                .query_row("SELECT min(ts) FROM s15", [], |r| r.get::<_, Option<i64>>(0))?
                .map(|t| t / 60 * 60),
        };
        if let Some(a) = from1 {
            if m_end > a {
                self.rollup1(a, m_end)?;
                self.set_meta("r1_done", m_end)?;
            }
        }
        let q_end = now / 900 * 900;
        let from15 = match self.meta("r15_done")? {
            Some(v) => Some(v),
            None => self
                .conn
                .query_row("SELECT min(ts) FROM r1", [], |r| r.get::<_, Option<i64>>(0))?
                .map(|t| t / 900 * 900),
        };
        if let Some(a) = from15 {
            if q_end > a {
                self.rollup15(a, q_end)?;
                self.set_meta("r15_done", q_end)?;
            }
        }
        let r1_done = self.meta("r1_done")?.unwrap_or(0);
        let r15_done = self.meta("r15_done")?.unwrap_or(0);
        self.conn.execute("DELETE FROM s15 WHERE ts < ?1 AND ts < ?2", params![now - self.ret.raw, r1_done])?;
        self.conn.execute("DELETE FROM r1 WHERE ts < ?1 AND ts < ?2", params![now - self.ret.r1, r15_done])?;
        self.conn.execute("DELETE FROM r15 WHERE ts < ?1", params![now - self.ret.r15])?;
        self.conn.execute("DELETE FROM selfcost WHERE ts < ?1", params![now - self.ret.r1])?;
        Ok(())
    }

    fn rollup1(&mut self, a: i64, b: i64) -> rusqlite::Result<()> {
        if self.schema != Schema::Packed {
            self.conn.execute(
                "INSERT OR REPLACE INTO r1(ts, sid, mn, mx, av) SELECT ts/60*60, sid, min(v), max(v), (sum(v) + count(*)/2) / count(*) \
                 FROM s15 WHERE ts >= ?1 AND ts < ?2 GROUP BY ts/60, sid",
                params![a, b],
            )?;
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut st = tx.prepare("SELECT ts, v FROM s15 WHERE ts >= ?1 AND ts < ?2 ORDER BY ts")?;
            let mut ins = tx.prepare_cached("INSERT OR REPLACE INTO r1(ts, v) VALUES(?1, ?2)")?;
            let mut rows = st.query(params![a, b])?;
            let mut win = i64::MIN;
            let mut agg: BTreeMap<i64, Agg> = BTreeMap::new();
            while let Some(r) = rows.next()? {
                let ts: i64 = r.get(0)?;
                let w = ts / 60 * 60;
                if w != win {
                    if !agg.is_empty() {
                        ins.execute(params![win, encode_roll(&agg)])?;
                        agg.clear();
                    }
                    win = w;
                }
                let blob = r.get_ref(1)?.as_blob()?;
                for (sid, v) in decode_raw(blob) {
                    agg.entry(sid).or_default().add(v, v, v, 1);
                }
            }
            if !agg.is_empty() {
                ins.execute(params![win, encode_roll(&agg)])?;
            }
        }
        tx.commit()
    }

    fn rollup15(&mut self, a: i64, b: i64) -> rusqlite::Result<()> {
        if self.schema != Schema::Packed {
            self.conn.execute(
                "INSERT OR REPLACE INTO r15(ts, sid, mn, mx, av) SELECT ts/900*900, sid, min(mn), max(mx), (sum(av) + count(*)/2) / count(*) \
                 FROM r1 WHERE ts >= ?1 AND ts < ?2 GROUP BY ts/900, sid",
                params![a, b],
            )?;
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut st = tx.prepare("SELECT ts, v FROM r1 WHERE ts >= ?1 AND ts < ?2 ORDER BY ts")?;
            let mut ins = tx.prepare_cached("INSERT OR REPLACE INTO r15(ts, v) VALUES(?1, ?2)")?;
            let mut rows = st.query(params![a, b])?;
            let mut win = i64::MIN;
            let mut agg: BTreeMap<i64, Agg> = BTreeMap::new();
            while let Some(r) = rows.next()? {
                let ts: i64 = r.get(0)?;
                let w = ts / 900 * 900;
                if w != win {
                    if !agg.is_empty() {
                        ins.execute(params![win, encode_roll(&agg)])?;
                        agg.clear();
                    }
                    win = w;
                }
                let blob = r.get_ref(1)?.as_blob()?;
                for (sid, mn, mx, av) in decode_roll(blob) {
                    agg.entry(sid).or_default().add(mn, mx, av, 1);
                }
            }
            if !agg.is_empty() {
                ins.execute(params![win, encode_roll(&agg)])?;
            }
        }
        tx.commit()
    }

    /// Read one series from a tier over [a, b): (ts, value-or-avg). For the read benchmark.
    pub fn read_series(&self, tier: &str, sid: i64, a: i64, b: i64) -> rusqlite::Result<usize> {
        let mut n = 0usize;
        match (self.schema, tier) {
            (Schema::Packed, "s15") => {
                let mut st = self.conn.prepare_cached("SELECT v FROM s15 WHERE ts >= ?1 AND ts < ?2")?;
                let mut rows = st.query(params![a, b])?;
                while let Some(r) = rows.next()? {
                    if decode_raw(r.get_ref(0)?.as_blob()?).iter().any(|x| x.0 == sid) {
                        n += 1;
                    }
                }
            }
            (Schema::Packed, t) => {
                let mut st = self.conn.prepare_cached(&format!("SELECT v FROM {t} WHERE ts >= ?1 AND ts < ?2"))?;
                let mut rows = st.query(params![a, b])?;
                while let Some(r) = rows.next()? {
                    if decode_roll(r.get_ref(0)?.as_blob()?).iter().any(|x| x.0 == sid) {
                        n += 1;
                    }
                }
            }
            (_, "s15") => {
                let mut st = self.conn.prepare_cached("SELECT ts, v FROM s15 WHERE sid = ?1 AND ts >= ?2 AND ts < ?3")?;
                n = st.query_map(params![sid, a, b], |_| Ok(()))?.count();
            }
            (_, t) => {
                let mut st = self.conn.prepare_cached(&format!("SELECT ts, mn, mx, av FROM {t} WHERE sid = ?1 AND ts >= ?2 AND ts < ?3"))?;
                n = st.query_map(params![sid, a, b], |_| Ok(()))?.count();
            }
        }
        Ok(n)
    }

    /// Used bytes (sum of dbstat page sizes) per tier, and row counts.
    pub fn tier_stats(&self) -> rusqlite::Result<Vec<(String, i64, i64)>> {
        let mut out = Vec::new();
        for (tier, t, names) in [("raw15s", "s15", "'s15','s15_i'"), ("roll1m", "r1", "'r1','r1_i'"), ("roll15m", "r15", "'r15','r15_i'")] {
            let bytes: i64 = self.conn.query_row(
                &format!("SELECT coalesce(sum(pgsize),0) FROM dbstat WHERE name IN ({names})"),
                [],
                |r| r.get(0),
            )?;
            let rows: i64 = self.conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))?;
            out.push((tier.to_string(), bytes, rows));
        }
        let other: i64 = self.conn.query_row(
            "SELECT coalesce(sum(pgsize),0) FROM dbstat WHERE name NOT IN ('s15','s15_i','r1','r1_i','r15','r15_i')",
            [],
            |r| r.get(0),
        )?;
        out.push(("other".to_string(), other, 0));
        Ok(out)
    }
}

pub fn file_len(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}
