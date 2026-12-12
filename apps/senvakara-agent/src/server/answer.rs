//! Answers to the requests of protocol version 1, read from the store.
//! The rule requests are in `alerts.rs`, the log requests in `logs.rs`.

mod alerts;
mod logs;

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use senvakara_monitor_core::protocol::{
    to_payload, AgentInfo, ContainersAnswer, End, EndStatus, ErrorCode, ErrorReply, EventsPage,
    EventsSinceParams, Frame, Kind, Request, SeriesChunk, SeriesList, SeriesReadParams, StoreInfo,
    MAX_FRAME_LEN, MIN_FRAME_LEN, SUPPORTED,
};
use serde::Serialize;

use super::connection::Out;
use super::Context;
use crate::store::StoreError;

/// Rows read per page of a `series.read`; the store is locked for one page
/// at a time and a CANCEL is noticed between pages.
const ROWS_PER_PAGE: usize = 500;

/// Answers `request`. Chunks of a streamed answer are sent here; the last
/// frame (RESPONSE, ERROR or END) is returned for the caller to send.
///
/// Fails only when a chunk cannot be written, that is when the peer is
/// gone.
pub(super) fn answer<W: Write>(
    ctx: &Context,
    id: u32,
    request: Request,
    cancel: &AtomicBool,
    out: &Out<W>,
) -> io::Result<Frame> {
    let last = match request {
        Request::AgentInfo => agent_info(ctx).and_then(|info| response(id, &info)),
        Request::SeriesList => series_list(ctx).and_then(|list| response(id, &list)),
        Request::EventsSince(params) => {
            events_since(ctx, params).and_then(|page| response(id, &page))
        }
        Request::SeriesRead(params) => return read_series(ctx, id, &params, cancel, out),
        Request::RulesPut(params) => alerts::put(ctx, params).and_then(|a| response(id, &a)),
        Request::RulesGet => alerts::get(ctx).and_then(|a| response(id, &a)),
        Request::AlertAck(params) => alerts::ack(ctx, params).and_then(|a| response(id, &a)),
        Request::AlertMute(params) => alerts::mute(ctx, params).and_then(|a| response(id, &a)),
        Request::SourcesPut(params) => logs::put(ctx, params).and_then(|a| response(id, &a)),
        Request::SourcesGet => logs::get(ctx).and_then(|a| response(id, &a)),
        Request::LogsRecent(params) => logs::recent(ctx, &params).and_then(|a| response(id, &a)),
        Request::LogsSearch(params) => return logs::search(ctx, id, &params, cancel, out),
        Request::ContainersList => containers(ctx).and_then(|a| response(id, &a)),
        Request::Hub(request) => {
            // The hub runs as its own service (ADR-057): forwarded, after
            // the agent's own checks.
            let mut send = |frame: &Frame| out.send(frame);
            let secret = ctx.secret.as_ref();
            return crate::hub::forward(ctx.hub.as_deref(), secret, id, request, cancel, &mut send);
        }
    };
    Ok(last.unwrap_or_else(|reply| reply.to_frame(id)))
}

fn response<T: Serialize>(id: u32, value: &T) -> Result<Frame, ErrorReply> {
    let payload = to_json(value)?;
    if payload.len() + MIN_FRAME_LEN as usize > MAX_FRAME_LEN as usize {
        return Err(ErrorReply::new(
            ErrorCode::Internal,
            "the answer is larger than one frame",
        ));
    }
    Ok(Frame::new(Kind::Response, id, payload))
}

/// The containers seen through the Docker gate (MON-IMPL-47).
fn containers(ctx: &Context) -> Result<ContainersAnswer, ErrorReply> {
    let watch = ctx.containers.as_deref().ok_or_else(|| {
        ErrorReply::new(
            ErrorCode::UnknownMethod,
            "the container list needs the collector role on this agent",
        )
    })?;
    Ok(watch.answer())
}

fn store_failed(error: StoreError) -> ErrorReply {
    match error {
        StoreError::UnknownSeries(_) => ErrorReply::new(ErrorCode::NotFound, error.to_string()),
        other => ErrorReply::new(ErrorCode::Internal, format!("the store failed: {other}")),
    }
}

fn agent_info(ctx: &Context) -> Result<AgentInfo, ErrorReply> {
    // The hub service's roles, as it last told them, follow the agent's own.
    let mut roles = ctx.roles.clone();
    for role in ctx.hub.iter().flat_map(|hub| hub.roles()) {
        if !roles.contains(&role) {
            roles.push(role);
        }
    }
    let store = ctx.store.lock().unwrap();
    let bytes = store.size_bytes().map_err(store_failed)?;
    Ok(AgentInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        protocol: SUPPORTED,
        roles,
        uptime_secs: ctx.clock.now().saturating_sub(ctx.started_at).max(0) as u64,
        sample_interval_secs: ctx.sample_interval_secs,
        store: StoreInfo {
            bytes,
            cap_bytes: store.options().cap_bytes,
            series: store.series_count() as u32,
        },
    })
}

fn series_list(ctx: &Context) -> Result<SeriesList, ErrorReply> {
    let series = ctx.store.lock().unwrap().series().map_err(store_failed)?;
    Ok(SeriesList { series })
}

fn events_since(ctx: &Context, params: EventsSinceParams) -> Result<EventsPage, ErrorReply> {
    ctx.store
        .lock()
        .unwrap()
        .events_since(params.cursor, params.limit)
        .map_err(store_failed)
}

fn to_json<T: Serialize>(value: &T) -> Result<Vec<u8>, ErrorReply> {
    to_payload(value).map_err(|error| ErrorReply::new(ErrorCode::Internal, error.to_string()))
}

/// Streams the points of one series as CHUNK frames and returns the END.
fn read_series<W: Write>(
    ctx: &Context,
    id: u32,
    params: &SeriesReadParams,
    cancel: &AtomicBool,
    out: &Out<W>,
) -> io::Result<Frame> {
    if params.from > params.to {
        let reply = ErrorReply::new(ErrorCode::BadParams, "from is after to");
        return Ok(reply.to_frame(id));
    }
    let plan = match ctx.store.lock().unwrap().plan_read(params) {
        Ok(plan) => plan,
        Err(error) => return Ok(store_failed(error).to_frame(id)),
    };
    let mut after = None;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Ok(End::new(EndStatus::Cancelled, "cancelled").to_frame(id));
        }
        let page = ctx
            .store
            .lock()
            .unwrap()
            .read_page(&plan, after, ROWS_PER_PAGE);
        let page = match page {
            Ok(page) => page,
            Err(error) => {
                let end = End::new(EndStatus::Failed, format!("the store failed: {error}"));
                return Ok(end.to_frame(id));
            }
        };
        if !page.points.is_empty() {
            let chunk = SeriesChunk {
                tier: plan.tier(),
                step_secs: plan.step_secs(),
                points: page.points,
            };
            match to_json(&chunk) {
                Ok(payload) => out.send(&Frame::new(Kind::Chunk, id, payload))?,
                Err(reply) => {
                    return Ok(End::new(EndStatus::Failed, reply.message).to_frame(id));
                }
            }
        }
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(End::new(EndStatus::Complete, "").to_frame(id)),
        }
    }
}
