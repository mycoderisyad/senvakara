//! `report`: prints the numbers the record needs from an existing database.

use crate::store::{decode_raw, file_len, Retention, Schema, Store};
use rusqlite::OpenFlags;
use std::path::Path;

fn median(v: &mut Vec<i64>) -> i64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[v.len() / 2]
}

/// CPU percent of one core from cumulative tick samples; a drop means a restart.
fn cpu_avg(rows: &[(i64, i64)]) -> (f64, f64) {
    let mut ticks = 0i64;
    let mut last_hour_ticks = 0i64;
    let end = rows.last().map(|r| r.0).unwrap_or(0);
    let mut last_hour_span = 0i64;
    for w in rows.windows(2) {
        let (a, b) = (w[0], w[1]);
        let d = if b.1 >= a.1 { b.1 - a.1 } else { b.1 };
        ticks += d;
        if b.0 > end - 3600 {
            last_hour_ticks += d;
            last_hour_span += b.0 - a.0;
        }
    }
    let span = (end - rows.first().map(|r| r.0).unwrap_or(end)).max(1);
    (ticks as f64 / 100.0 / span as f64 * 100.0, last_hour_ticks as f64 / 100.0 / last_hour_span.max(1) as f64 * 100.0)
}

pub fn run(db: &Path, schema: Schema) -> Result<(), Box<dyn std::error::Error>> {
    let store = Store::open(db, schema, Retention::default(), 4096, 512)?;
    let conn = &store.conn;
    let _ = OpenFlags::SQLITE_OPEN_READ_ONLY; // opened read-write on purpose: same user as the service, WAL needs the shm
    let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    println!("db_bytes={}", file_len(db));
    println!("wal_bytes={}", file_len(&db.with_extension("db-wal")));
    println!("page_size={page_size}");
    let mut raw_bytes = 0i64;
    let mut raw_cover = 0i64;
    for (tier, bytes, rows) in store.tier_stats()? {
        let t = match tier.as_str() {
            "raw15s" => "s15",
            "roll1m" => "r1",
            "roll15m" => "r15",
            _ => "",
        };
        if t.is_empty() {
            println!("tier={tier} used_bytes={bytes}");
            continue;
        }
        let (mn, mx): (Option<i64>, Option<i64>) = conn.query_row(&format!("SELECT min(ts), max(ts) FROM {t}"), [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        println!("tier={tier} rows={rows} used_bytes={bytes} first_ts={} last_ts={}", mn.unwrap_or(0), mx.unwrap_or(0));
        if tier == "raw15s" {
            raw_bytes = bytes;
            raw_cover = mx.unwrap_or(0) - mn.unwrap_or(0);
        }
    }
    if raw_cover > 0 {
        println!("raw_bytes_per_day_derived={:.0}  (raw tier used bytes / covered seconds * 86400; covered={}s)", raw_bytes as f64 / raw_cover as f64 * 86400.0, raw_cover);
    }
    let series_total: i64 = conn.query_row("SELECT count(*) FROM series", [], |r| r.get(0))?;
    println!("series_ever_seen={series_total}");
    let series_now = match schema {
        Schema::Packed => {
            let b: Option<Vec<u8>> = conn.query_row("SELECT v FROM s15 ORDER BY ts DESC LIMIT 1", [], |r| r.get(0)).ok();
            b.map(|b| decode_raw(&b).len() as i64).unwrap_or(0)
        }
        _ => conn
            .query_row("SELECT count(*) FROM s15 WHERE ts = (SELECT max(ts) FROM s15)", [], |r| r.get(0))
            .unwrap_or(0),
    };
    println!("series_in_last_tick={series_now}");

    let mut st = conn.prepare("SELECT ts, rss_kb, hwm_kb, cpu_ticks, wr_bytes, j_rss_kb, j_hwm_kb, j_cpu_ticks, tick_us FROM selfcost ORDER BY ts")?;
    let rows: Vec<[i64; 9]> = st
        .query_map([], |r| {
            let mut a = [0i64; 9];
            for (i, x) in a.iter_mut().enumerate() {
                *x = r.get::<_, Option<i64>>(i)?.unwrap_or(0);
            }
            Ok(a)
        })?
        .filter_map(|x| x.ok())
        .collect();
    println!("selfcost_samples={}", rows.len());
    if rows.len() >= 2 {
        println!("selfcost_first_ts={} selfcost_last_ts={}", rows[0][0], rows[rows.len() - 1][0]);
        let col = |i: usize| rows.iter().map(|r| r[i]).collect::<Vec<i64>>();
        let (mut rss, mut jrss) = (col(1), col(5));
        println!("collector_rss_kb median={} max={} hwm_max={}", median(&mut rss), rss.iter().max().unwrap(), col(2).iter().max().unwrap());
        println!("journal_child_rss_kb median={} max={} hwm_max={}", median(&mut jrss), jrss.iter().max().unwrap(), col(6).iter().max().unwrap());
        let (a, h) = cpu_avg(&rows.iter().map(|r| (r[0], r[3])).collect::<Vec<_>>());
        println!("collector_cpu_percent_of_one_core avg={a:.3} last_hour={h:.3}");
        let (a, h) = cpu_avg(&rows.iter().map(|r| (r[0], r[7])).collect::<Vec<_>>());
        println!("journal_child_cpu_percent_of_one_core avg={a:.3} last_hour={h:.3}");
        let mut tick = col(8);
        println!("tick_us_avg_per_minute median={} max={}", median(&mut tick), tick.iter().max().unwrap());
        // write bytes: sum positive deltas (a drop is a restart)
        let w: i64 = rows.windows(2).map(|w| if w[1][4] >= w[0][4] { w[1][4] - w[0][4] } else { w[1][4] }).sum();
        let span = (rows[rows.len() - 1][0] - rows[0][0]).max(1);
        println!("collector_write_bytes_total={w} per_day_derived={:.0}", w as f64 / span as f64 * 86400.0);
    }
    Ok(())
}
