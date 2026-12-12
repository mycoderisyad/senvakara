//! Answers to the log requests (MON-IMPL-36). `sources.put` is a write
//! and checks the per-host secret first; `logs.search` streams CHUNKs.

use std::io::{self, Write};
use std::sync::atomic::AtomicBool;

use senvakara_monitor_core::protocol::{
    End, EndStatus, ErrorCode, ErrorReply, Frame, Kind, LogsChunk, LogsRecent, LogsRecentParams,
    LogsSearchParams, SourcesGetAnswer, SourcesPutAnswer, SourcesPutParams,
};

use super::super::connection::Out;
use super::super::Context;
use super::alerts::authorize;
use super::to_json;
use crate::follow::{search as plan_search, FollowError, Followers, SearchError};

pub(super) fn put(ctx: &Context, params: SourcesPutParams) -> Result<SourcesPutAnswer, ErrorReply> {
    authorize(ctx, &params.auth)?;
    followers(ctx)?
        .put(&ctx.store, params.version, params.sources)
        .map_err(refused)
}

pub(super) fn get(ctx: &Context) -> Result<SourcesGetAnswer, ErrorReply> {
    Ok(followers(ctx)?.get())
}

pub(super) fn recent(ctx: &Context, params: &LogsRecentParams) -> Result<LogsRecent, ErrorReply> {
    followers(ctx)?.recent(&params.source).map_err(refused)
}

/// Streams the matching lines of every asked source as CHUNKs and
/// returns the END.
pub(super) fn search<W: Write>(
    ctx: &Context,
    id: u32,
    params: &LogsSearchParams,
    cancel: &AtomicBool,
    out: &Out<W>,
) -> io::Result<Frame> {
    let followers = match followers(ctx) {
        Ok(followers) => followers,
        Err(reply) => return Ok(reply.to_frame(id)),
    };
    let plan = match plan_search(followers, params) {
        Ok(plan) => plan,
        Err(error) => {
            let code = match error {
                SearchError::UnknownSource(_) => ErrorCode::NotFound,
                SearchError::BadQuery(_) | SearchError::BadRange => ErrorCode::BadParams,
            };
            return Ok(ErrorReply::new(code, error.to_string()).to_frame(id));
        }
    };
    let mut send = |chunk: LogsChunk| match to_json(&chunk) {
        Ok(payload) => out.send(&Frame::new(Kind::Chunk, id, payload)),
        Err(reply) => Err(io::Error::other(reply.message)),
    };
    let complete = plan.run(followers, ctx.clock.now(), cancel, &mut send)?;
    Ok(if complete {
        End::new(EndStatus::Complete, "").to_frame(id)
    } else {
        End::new(EndStatus::Cancelled, "cancelled").to_frame(id)
    })
}

fn followers(ctx: &Context) -> Result<&Followers, ErrorReply> {
    ctx.follow.as_deref().ok_or_else(|| {
        ErrorReply::new(
            ErrorCode::UnknownMethod,
            "log sources need the collector role on this agent",
        )
    })
}

fn refused(error: FollowError) -> ErrorReply {
    let code = match &error {
        FollowError::Older { .. } | FollowError::Invalid(_) => ErrorCode::BadParams,
        FollowError::UnknownSource(_) => ErrorCode::NotFound,
        FollowError::Store(_) => ErrorCode::Internal,
    };
    ErrorReply::new(code, error.to_string())
}
