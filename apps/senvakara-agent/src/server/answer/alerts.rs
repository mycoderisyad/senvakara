//! Answers to the rule requests (MON-IMPL-37). Writes check the per-host
//! secret before anything else.

use senvakara_monitor_core::protocol::{
    AlertAckParams, AlertChangeAnswer, AlertMuteParams, ErrorCode, ErrorReply, RulesGetAnswer,
    RulesPutAnswer, RulesPutParams, WriteAuth,
};

use super::super::Context;
use crate::rules::{Rules, RulesError};

pub(super) fn put(ctx: &Context, params: RulesPutParams) -> Result<RulesPutAnswer, ErrorReply> {
    authorize(ctx, &params.auth)?;
    rules(ctx)?
        .put(&ctx.store, params.version, params.rules)
        .map_err(refused)
}

pub(super) fn get(ctx: &Context) -> Result<RulesGetAnswer, ErrorReply> {
    Ok(rules(ctx)?.get())
}

pub(super) fn ack(ctx: &Context, params: AlertAckParams) -> Result<AlertChangeAnswer, ErrorReply> {
    authorize(ctx, &params.auth)?;
    let now = ctx.clock.now().saturating_mul(1000);
    let changed = rules(ctx)?
        .acknowledge(&ctx.store, &params.rule, params.subject.as_ref(), now)
        .map_err(refused)?;
    Ok(AlertChangeAnswer { changed })
}

pub(super) fn mute(
    ctx: &Context,
    params: AlertMuteParams,
) -> Result<AlertChangeAnswer, ErrorReply> {
    authorize(ctx, &params.auth)?;
    let now = ctx.clock.now().saturating_mul(1000);
    let changed = rules(ctx)?
        .mute(
            &ctx.store,
            &params.rule,
            params.subject.as_ref(),
            params.until_ms,
            now,
        )
        .map_err(refused)?;
    Ok(AlertChangeAnswer { changed })
}

/// Refuses a write whose secret does not match, or every write when the
/// agent has no secret.
pub(super) fn authorize(ctx: &Context, auth: &WriteAuth) -> Result<(), ErrorReply> {
    match &ctx.secret {
        Some(hash) if hash.matches(&auth.secret) => Ok(()),
        _ => Err(ErrorReply::new(
            ErrorCode::Unauthorized,
            "the secret does not match this host's",
        )),
    }
}

fn rules(ctx: &Context) -> Result<&Rules, ErrorReply> {
    ctx.rules.as_deref().ok_or_else(|| {
        ErrorReply::new(
            ErrorCode::UnknownMethod,
            "rules need the collector role on this agent",
        )
    })
}

fn refused(error: RulesError) -> ErrorReply {
    let code = match &error {
        RulesError::Older { .. } | RulesError::Invalid(_) => ErrorCode::BadParams,
        RulesError::UnknownRule(_) => ErrorCode::NotFound,
        RulesError::Store(_) => ErrorCode::Internal,
    };
    ErrorReply::new(code, error.to_string())
}
