//! Reading one series over a time range, page by page.
//!
//! A read is planned once ([`Store::plan_read`]: the series id and the tier)
//! and then fetched in pages, so the caller can release the store between
//! pages and stop when the desktop cancels.

use rusqlite::params;
use senvakara_monitor_core::protocol::{Point, SeriesReadParams, Tier, TierChoice};

use super::packed;
use super::{spec, Result, Store, TierSpec, MINUTE, QUARTER, RAW};

/// What [`Store::read_page`] reads.
#[derive(Debug, Clone)]
pub struct ReadPlan {
    id: i64,
    spec: &'static TierSpec,
    from: i64,
    to: i64,
    step_secs: u32,
}

impl ReadPlan {
    pub fn tier(&self) -> Tier {
        self.spec.tier
    }

    /// Seconds between two points of the chosen tier.
    pub fn step_secs(&self) -> u32 {
        self.step_secs
    }
}

/// One page of points. `next` is the `after` of the following page, `None`
/// when the range is exhausted.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadPage {
    pub points: Vec<Point>,
    pub next: Option<i64>,
}

impl Store {
    /// Chooses the tier for a read: the one asked for, or for
    /// [`TierChoice::Auto`] the finest tier that still holds data at
    /// `from`, else the one that reaches furthest back.
    ///
    /// Fails with `UnknownSeries` when no series has that name.
    pub fn plan_read(&self, params: &SeriesReadParams) -> Result<ReadPlan> {
        let id = self.series_id(&params.name)?;
        let chosen = match params.tier {
            TierChoice::Raw => &RAW,
            TierChoice::Minute => &MINUTE,
            TierChoice::QuarterHour => &QUARTER,
            TierChoice::Auto => self.auto_tier(params.from)?,
        };
        let step_secs = if chosen.step == 0 {
            self.options.sample_interval_secs
        } else {
            chosen.step as u32
        };
        Ok(ReadPlan {
            id,
            spec: chosen,
            from: params.from,
            to: params.to,
            step_secs,
        })
    }

    fn auto_tier(&self, from: i64) -> Result<&'static TierSpec> {
        let mut furthest: Option<(i64, &'static TierSpec)> = None;
        for tier in [Tier::Raw, Tier::Minute, Tier::QuarterHour] {
            let Some((oldest, _)) = self.span(tier)? else {
                continue;
            };
            if oldest <= from {
                return Ok(spec(tier));
            }
            if furthest.is_none_or(|(best, _)| oldest < best) {
                furthest = Some((oldest, spec(tier)));
            }
        }
        Ok(furthest.map_or(&RAW, |(_, spec)| spec))
    }

    /// Up to `max_rows` rows of the plan's tier after `after` (`None` for
    /// the start of the range), as the points of the plan's series. Rows
    /// without a value for the series and damaged rows give no point.
    pub fn read_page(
        &self,
        plan: &ReadPlan,
        after: Option<i64>,
        max_rows: usize,
    ) -> Result<ReadPage> {
        let sql = format!(
            "SELECT ts, v FROM {} WHERE ts >= ?1 AND ts <= ?2 AND ts > ?3 ORDER BY ts LIMIT ?4",
            plan.spec.table
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(params![
            plan.from,
            plan.to,
            after.unwrap_or(i64::MIN),
            max_rows as i64
        ])?;
        let mut points = Vec::new();
        let (mut seen, mut last) = (0usize, None);
        while let Some(row) = rows.next()? {
            let ts: i64 = row.get(0)?;
            let blob: Vec<u8> = row.get(1)?;
            seen += 1;
            last = Some(ts);
            let point = if plan.spec.step == 0 {
                packed::find_raw(&blob, plan.id).flatten().map(|v| Point {
                    ts,
                    min: v,
                    max: v,
                    mean: v as f64,
                    count: 1,
                })
            } else {
                packed::find_agg(&blob, plan.id).flatten().map(|agg| Point {
                    ts,
                    min: agg.min,
                    max: agg.max,
                    mean: agg.mean(),
                    count: agg.count,
                })
            };
            points.extend(point);
        }
        Ok(ReadPage {
            points,
            next: if seen == max_rows { last } else { None },
        })
    }
}
