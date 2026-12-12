//! History beyond the live window, read from the agent's tiers (raw 48 h,
//! one-minute roll-ups 14 days, fifteen-minute roll-ups 180 days;
//! `docs/API.md` §12.7). The agent picks the finest tier that still holds
//! `from`; the desktop thins the answer to at most `max_points` per series.

use std::sync::Arc;
use std::time::Duration;

use senvakara_core::{CoreError, ErrorCode};
use senvakara_monitor_core::model::Unit;
use senvakara_monitor_core::protocol::{
    from_fixed, series_unit, Point, Request, SeriesChunk, SeriesReadParams, Tier, TierChoice,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::client::{AgentClient, AgentError};
use super::reach;
use super::rules::agent_subject;
use crate::monitoring::collect;
use crate::state::{db_err, CmdResult};
use crate::App;

/// Most series one call reads.
pub const MAX_HISTORY_SIGNALS: usize = 16;
/// Most points one series comes back with.
pub const MAX_HISTORY_POINTS: usize = 5000;
/// Longest span one call reads: the 15-minute tier's 180 days.
pub const MAX_HISTORY_SPAN_SECS: i64 = 180 * 86_400;
/// Longest one series may take to arrive, chunks or not.
pub const SERIES_TIMEOUT: Duration = Duration::from_secs(60);

/// Whose history is read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HistoryScope {
    /// The host. A signal may name another subject of the host as
    /// `<subject>/<signal>`, such as `disk:sda1/disk.used`.
    Host { host_id: String },
    /// A systemd unit or a container on its host.
    Component { component_id: String },
}

/// One point, in the signal's unit; a roll-up's `min`/`max`/`mean` cover
/// `count` samples from `ts` (Unix seconds).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct HistoryPoint {
    pub ts: i64,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub count: u32,
}

/// One series as read.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HistorySeries {
    /// As asked, such as `cpu.percent`.
    pub signal: String,
    /// The agent's series name, such as `host/cpu.percent`.
    pub series: String,
    pub unit: Option<Unit>,
    /// `raw`, `1m` or `15m`; `None` when no point came.
    pub tier: Option<String>,
    /// Seconds between two points after thinning.
    pub step_secs: u32,
    pub points: Vec<HistoryPoint>,
    /// Why this series has no points, when it failed on its own.
    pub problem: Option<String>,
}

/// History of a scope.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HistoryView {
    pub host_id: String,
    pub from: i64,
    pub to: i64,
    pub series: Vec<HistorySeries>,
    /// Set when no agent answers: one sentence with the next step, and no
    /// series.
    pub unavailable: Option<String>,
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

fn tier_word(tier: Tier) -> &'static str {
    match tier {
        Tier::Raw => "raw",
        Tier::Minute => "1m",
        Tier::QuarterHour => "15m",
    }
}

/// `points` thinned to at most `max` by merging runs of neighbours: the
/// lowest min, the highest max, the mean weighted by count.
pub(crate) fn thin(points: Vec<HistoryPoint>, max: usize) -> Vec<HistoryPoint> {
    let max = max.max(1);
    if points.len() <= max {
        return points;
    }
    let per = points.len().div_ceil(max);
    points
        .chunks(per)
        .map(|run| {
            // The agent's counts: their sum stops at the largest count, and
            // the mean is weighted in f64, where it cannot overflow.
            let count = run
                .iter()
                .fold(0u32, |sum, p| sum.saturating_add(p.count.max(1)));
            let weight: f64 = run.iter().map(|p| f64::from(p.count.max(1))).sum();
            let weighted: f64 = run.iter().map(|p| p.mean * f64::from(p.count.max(1))).sum();
            HistoryPoint {
                ts: run[0].ts,
                min: run.iter().map(|p| p.min).fold(f64::INFINITY, f64::min),
                max: run.iter().map(|p| p.max).fold(f64::NEG_INFINITY, f64::max),
                mean: weighted / weight,
                count,
            }
        })
        .collect()
}

/// The point in the signal's unit.
pub(crate) fn scaled(point: &Point, scale: u32) -> HistoryPoint {
    HistoryPoint {
        ts: point.ts,
        min: from_fixed(point.min, scale),
        max: from_fixed(point.max, scale),
        mean: point.mean / f64::from(scale.max(1)),
        count: point.count,
    }
}

/// The host and the agent subject of `scope`.
fn subject_of(app: &App, scope: &HistoryScope) -> CmdResult<(String, Option<String>)> {
    match scope {
        HistoryScope::Host { host_id } => Ok((host_id.clone(), Some("host".to_string()))),
        HistoryScope::Component { component_id } => {
            let component = app
                .state
                .db
                .lock()
                .unwrap()
                .get_component(component_id)
                .map_err(|e| db_err("monitoring", e))?;
            let host = component
                .host_id
                .clone()
                .ok_or_else(|| invalid("this component is not on a host"))?;
            let subject = collect::locator(&component).and_then(|(_, l)| agent_subject(&l));
            Ok((host, subject))
        }
    }
}

/// The series name of `signal` for `subject`; a host scope may name its
/// own subject.
fn series_name(scope: &HistoryScope, subject: &str, signal: &str) -> CmdResult<String> {
    let ok = |c: char| c.is_ascii_alphanumeric() || "._-:@/".contains(c);
    if signal.is_empty() || signal.len() > 200 || !signal.chars().all(ok) {
        return Err(invalid(format!("'{signal}' is not a signal name")));
    }
    match (scope, signal.contains('/')) {
        (_, false) => Ok(format!("{subject}/{signal}")),
        (HistoryScope::Host { .. }, true) => Ok(signal.to_string()),
        (HistoryScope::Component { .. }, true) => {
            Err(invalid("a component's history takes plain signal names"))
        }
    }
}

/// Reads one series. Fails with a sentence.
pub(super) async fn read_series(
    client: &AgentClient,
    name: &str,
    from: i64,
    to: i64,
) -> Result<(Option<Tier>, u32, Vec<Point>), String> {
    // An agent that streams on forever (empty chunks pass the point cap)
    // is stopped after SERIES_TIMEOUT.
    let (stop, cancel) = watch::channel(false);
    let timer = tokio::spawn(async move {
        tokio::time::sleep(SERIES_TIMEOUT).await;
        let _ = stop.send(true);
    });
    let request = Request::SeriesRead(SeriesReadParams {
        name: name.to_string(),
        from,
        to,
        tier: TierChoice::Auto,
    });
    let mut tier = None;
    let mut step = 0;
    let mut points = Vec::new();
    let read = client
        .stream(&request, cancel, |chunk: SeriesChunk| {
            tier = Some(chunk.tier);
            step = chunk.step_secs;
            points.extend(chunk.points);
            // A bound on what one series may hold in memory.
            points.len() < 200_000
        })
        .await;
    let timed_out = timer.is_finished();
    timer.abort();
    match read {
        Ok(_) => Ok((tier, step, points)),
        Err(AgentError::Cancelled) if timed_out => {
            Err("The agent took too long to send this history".to_string())
        }
        Err(e) => Err(e.sentence()),
    }
}

/// History of `signals` of `scope` from `from` to `to` (Unix seconds).
pub(crate) async fn history(
    app: &Arc<App>,
    scope: HistoryScope,
    signals: Vec<String>,
    from: i64,
    to: i64,
    max_points: usize,
) -> CmdResult<HistoryView> {
    if from >= to {
        return Err(invalid("the start must be before the end"));
    }
    if to.saturating_sub(from) > MAX_HISTORY_SPAN_SECS {
        return Err(invalid("history goes back 180 days at most"));
    }
    if signals.is_empty() || signals.len() > MAX_HISTORY_SIGNALS {
        return Err(invalid(format!(
            "ask for 1 to {MAX_HISTORY_SIGNALS} signals"
        )));
    }
    let max_points = max_points.clamp(1, MAX_HISTORY_POINTS);
    let (host_id, subject) = subject_of(app, &scope)?;
    let mut view = HistoryView {
        host_id: host_id.clone(),
        from,
        to,
        series: Vec::new(),
        unavailable: None,
    };
    let Some(subject) = subject else {
        view.unavailable =
            Some("The agent keeps history of hosts, systemd units and containers only".into());
        return Ok(view);
    };
    let names = signals
        .iter()
        .map(|s| series_name(&scope, &subject, s))
        .collect::<CmdResult<Vec<_>>>()?;
    let client = match reach(app, &host_id, false).await {
        Ok(client) => client,
        Err(status) => {
            view.unavailable = Some(status.sentence);
            return Ok(view);
        }
    };
    for (signal, name) in signals.into_iter().zip(names) {
        let unit = series_unit(&name);
        let scale = unit.map_or(1, |u| u.scale);
        let mut series = HistorySeries {
            signal,
            series: name.clone(),
            unit: unit.map(|u| u.unit),
            tier: None,
            step_secs: 0,
            points: Vec::new(),
            problem: None,
        };
        match read_series(&client, &name, from, to).await {
            Ok((tier, step, points)) => {
                let before = points.len().max(1);
                let points = thin(
                    points.iter().map(|p| scaled(p, scale)).collect(),
                    max_points,
                );
                let factor = before.div_ceil(points.len().max(1)) as u32;
                series.tier = tier.map(|t| tier_word(t).to_string());
                series.step_secs = step.saturating_mul(factor.max(1));
                series.points = points;
            }
            Err(why) => series.problem = Some(why),
        }
        view.series.push(series);
    }
    Ok(view)
}
