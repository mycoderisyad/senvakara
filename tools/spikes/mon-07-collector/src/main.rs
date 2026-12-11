//! MON-SPIKE-07 prototype collector. Throw-away. Linux only.
//!
//!   collector run      --dir DIR [--schema packed] [--runtime threads|tokio]
//!   collector simulate --db FILE --schema S --series N --days D [--sparse K] [--page-size B]
//!   collector report   --dir DIR [--schema packed]

mod collect;
mod enc;
mod journal;
mod procself;
mod report;
mod sim;
mod store;

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use store::{Retention, Schema, Store};

const TICK: i64 = 15;

struct Args(Vec<String>);
impl Args {
    fn get(&self, k: &str) -> Option<&str> {
        self.0.iter().position(|a| a == k).and_then(|i| self.0.get(i + 1)).map(|s| s.as_str())
    }
    fn num<T: std::str::FromStr>(&self, k: &str, d: T) -> T {
        self.get(k).and_then(|v| v.parse().ok()).unwrap_or(d)
    }
}

fn now_s() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64()
}

fn retention(a: &Args) -> Retention {
    Retention {
        raw: a.num("--raw-hours", 48i64) * 3600,
        r1: a.num("--r1-days", 14i64) * 86400,
        r15: a.num("--r15-days", 180i64) * 86400,
    }
}

/// State shared by both run loops: one tick of work.
struct Agent {
    store: Store,
    col: collect::Collector,
    journal: journal::Journal,
    tick_us_sum: u128,
    tick_n: u64,
    series_last: i64,
}

impl Agent {
    fn tick(&mut self) {
        let t0 = Instant::now();
        let ts = now_s() as i64 / TICK * TICK;
        let mut out = Vec::with_capacity(256);
        self.col.collect(&mut out);
        for ((unit, prio), n) in self.journal.drain() {
            out.push((format!("log.{unit}.p{prio}"), n as i64));
        }
        let mut vals = Vec::with_capacity(out.len());
        for (name, v) in &out {
            match self.store.series_id(name) {
                Ok(id) => vals.push((id, *v)),
                Err(e) => eprintln!("series: {e}"),
            }
        }
        self.series_last = vals.len() as i64;
        if let Err(e) = self.store.insert_ticks(&mut [(ts, vals)]) {
            eprintln!("insert: {e}");
        }
        if ts % 60 == 0 {
            if let Err(e) = self.store.maintain(ts) {
                eprintln!("maintain: {e}");
            }
        }
        self.tick_us_sum += t0.elapsed().as_micros();
        self.tick_n += 1;
        if ts % 60 == 0 {
            self.selfcost(ts);
        }
    }

    fn selfcost(&mut self, ts: i64) {
        let me = procself::read("self");
        let jp = self.journal.pid.load(std::sync::atomic::Ordering::Relaxed);
        let j = if jp > 0 { procself::read(&jp.to_string()) } else { Default::default() };
        let tick_us = (self.tick_us_sum / self.tick_n.max(1) as u128) as i64;
        self.tick_us_sum = 0;
        self.tick_n = 0;
        let r = self.store.conn.execute(
            "INSERT OR REPLACE INTO selfcost(ts, rss_kb, hwm_kb, cpu_ticks, wr_bytes, j_rss_kb, j_hwm_kb, j_cpu_ticks, tick_us, series) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            rusqlite::params![ts, me.rss_kb, me.hwm_kb, me.cpu_ticks, me.wr_bytes, j.rss_kb, j.hwm_kb, j.cpu_ticks, tick_us, self.series_last],
        );
        if let Err(e) = r {
            eprintln!("selfcost: {e}");
        }
    }
}

fn open_agent(a: &Args) -> Agent {
    let dir = PathBuf::from(a.get("--dir").unwrap_or("."));
    std::fs::create_dir_all(&dir).expect("create data dir");
    let schema = Schema::parse(a.get("--schema").unwrap_or("packed")).expect("schema");
    let store = Store::open(&dir.join("metrics.db"), schema, retention(a), a.num("--page-size", 4096u32), a.num("--cache-kb", 512i64)).expect("open store");
    let journal = journal::Journal::start(dir.join("journal.cursor").to_string_lossy().into_owned());
    Agent { store, col: collect::Collector::new(), journal, tick_us_sum: 0, tick_n: 0, series_last: 0 }
}

fn until_next_tick() -> Duration {
    let n = now_s();
    let next = ((n / TICK as f64).floor() + 1.0) * TICK as f64;
    Duration::from_secs_f64((next - n).max(0.001))
}

fn run_threads(a: &Args) {
    let mut ag = open_agent(a);
    loop {
        std::thread::sleep(until_next_tick());
        ag.tick();
    }
}

#[cfg(feature = "tokio-rt")]
fn run_tokio(a: &Args) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let mut ag = open_agent(a);
    rt.block_on(async move {
        loop {
            tokio::time::sleep(until_next_tick()).await;
            ag.tick();
        }
    });
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().cloned().unwrap_or_default();
    let a = Args(args);
    match mode.as_str() {
        "run" => match a.get("--runtime").unwrap_or("threads") {
            "threads" => run_threads(&a),
            #[cfg(feature = "tokio-rt")]
            "tokio" => run_tokio(&a),
            other => {
                eprintln!("runtime {other} not built in");
                std::process::exit(2);
            }
        },
        "simulate" => {
            store::ROLL_COLS.store(a.num("--roll-cols", 3u8), std::sync::atomic::Ordering::Relaxed);
            let p = sim::Params {
                schema: Schema::parse(a.get("--schema").unwrap_or("packed")).expect("schema"),
                series: a.num("--series", 100usize),
                sparse: a.num("--sparse", 10usize),
                days: a.num("--days", 7u64),
                page_size: a.num("--page-size", 4096u32),
                batch_ticks: a.num("--batch-ticks", 40usize),
                maintain_every_s: 3600,
            };
            let db = PathBuf::from(a.get("--db").expect("--db FILE"));
            if let Err(e) = sim::run(&db, &p, retention(&a)) {
                eprintln!("simulate failed: {e}");
                std::process::exit(1);
            }
        }
        "report" => {
            let dir = PathBuf::from(a.get("--dir").unwrap_or("."));
            let schema = Schema::parse(a.get("--schema").unwrap_or("packed")).expect("schema");
            if let Err(e) = report::run(&dir.join("metrics.db"), schema) {
                eprintln!("report failed: {e}");
                std::process::exit(1);
            }
        }
        _ => {
            eprintln!("usage: collector run|simulate|report ...");
            std::process::exit(2);
        }
    }
}
