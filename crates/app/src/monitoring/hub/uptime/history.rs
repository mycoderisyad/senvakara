//! Stored results, incidents and uptime percentages of a check.

use std::sync::Arc;

use senvakara_monitor_core::protocol::{
    AvailabilityAnswer, AvailabilityQuery, HourRow, HubRequest, IncidentsPage, IncidentsQuery,
    ResultsChunk, ResultsRead, ResultsTier, MAX_INCIDENTS_PER_PAGE,
};
use senvakara_monitor_core::uptime::CheckResult;
use serde::Serialize;

use super::{tidy_incident, tidy_result};
use crate::monitoring::hub::{call, invalid, open, stream, Need};
use crate::state::CmdResult;
use crate::App;

/// Most raw results one call returns.
pub const MAX_RESULTS: usize = 50_000;
/// Most hourly roll-ups one call returns (400 days).
pub const MAX_HOURS: usize = 10_000;

/// Stored results of one check: raw results or hourly roll-ups.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResultsView {
    pub check_id: String,
    /// `raw` or `hour`, as the hub chose for `auto`.
    pub tier: ResultsTier,
    pub results: Vec<CheckResult>,
    pub hours: Vec<HourRow>,
    /// Cut at [`MAX_RESULTS`] or [`MAX_HOURS`].
    pub truncated: bool,
}

impl App {
    /// Stored results of `check_id` from `from_ms` to `to_ms` (Unix ms):
    /// raw results, or hourly roll-ups before raw retention (31 days) or
    /// when `tier` asks for them. Cut at [`MAX_RESULTS`] and [`MAX_HOURS`].
    pub async fn monitoring_hub_results(
        self: &Arc<Self>,
        check_id: String,
        from_ms: i64,
        to_ms: i64,
        tier: ResultsTier,
    ) -> CmdResult<ResultsView> {
        if from_ms >= to_ms {
            return Err(invalid("The start must be before the end"));
        }
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Uptime).await?;
            let mut view = ResultsView {
                check_id: check_id.clone(),
                tier,
                results: Vec::new(),
                hours: Vec::new(),
                truncated: false,
            };
            let request = HubRequest::ResultsRead(ResultsRead {
                check_id,
                from_ms,
                to_ms,
                tier,
            });
            stream(&hub, request, Need::Uptime, |chunk: ResultsChunk| {
                view.tier = chunk.tier;
                view.results.extend(chunk.results);
                view.hours.extend(chunk.hours);
                let full = view.results.len() > MAX_RESULTS || view.hours.len() > MAX_HOURS;
                view.truncated |= full;
                !full
            })
            .await?;
            view.results.truncate(MAX_RESULTS);
            view.hours.truncate(MAX_HOURS);
            view.results.iter_mut().for_each(tidy_result);
            Ok(view)
        })
        .await
    }

    /// One page of incidents, newest first: of `check_id`, or of every
    /// check. Ask again with `before_id` set to the answer's
    /// `next_before_id` while it is there.
    pub async fn monitoring_hub_incidents(
        self: &Arc<Self>,
        check_id: Option<String>,
        before_id: Option<i64>,
        limit: u32,
    ) -> CmdResult<IncidentsPage> {
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Uptime).await?;
            let query = IncidentsQuery {
                check_id,
                before_id,
                limit: limit.clamp(1, MAX_INCIDENTS_PER_PAGE),
            };
            let mut page: IncidentsPage =
                call(&hub, HubRequest::Incidents(query), Need::Uptime).await?;
            page.incidents.truncate(MAX_INCIDENTS_PER_PAGE as usize);
            page.incidents.iter_mut().for_each(tidy_incident);
            Ok(page)
        })
        .await
    }

    /// Uptime of `check_id` from `from_ms` to `to_ms` as the hub counts it
    /// from its stored results (`percent` is up time over the time outside
    /// maintenance; no data counts against it).
    pub async fn monitoring_hub_availability(
        self: &Arc<Self>,
        check_id: String,
        from_ms: i64,
        to_ms: i64,
    ) -> CmdResult<AvailabilityAnswer> {
        if from_ms >= to_ms {
            return Err(invalid("The start must be before the end"));
        }
        let app = self.clone();
        self.run(async move {
            let hub = open(&app, Need::Uptime).await?;
            let query = AvailabilityQuery {
                check_id,
                from_ms,
                to_ms,
            };
            call(&hub, HubRequest::Availability(query), Need::Uptime).await
        })
        .await
    }
}
