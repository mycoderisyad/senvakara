//! Caps on what one error event from the hub may carry to the UI.
//!
//! The hub already cuts events to its size cap; this cuts each text again
//! so one long field cannot fill a view, and counts lists of frames,
//! breadcrumbs and tags. Nothing is parsed or interpreted.

use senvakara_monitor_core::envelope::{Event, Frame};
use senvakara_monitor_core::sourcemap::Original;

use super::text::{tidy, tidy_list, tidy_opt, FIELD, LONG, SHORT};

/// Most frames kept per stack trace.
pub(crate) const MAX_FRAMES: usize = 250;
/// Most exceptions kept per event.
pub(crate) const MAX_EXCEPTIONS: usize = 10;
/// Most breadcrumbs kept per event.
pub(crate) const MAX_BREADCRUMBS: usize = 100;
/// Most tags kept per event.
pub(crate) const MAX_TAGS: usize = 100;
/// Most lines of context around a frame.
const CONTEXT_LINES: usize = 10;

fn tidy_original(original: &mut Original) {
    tidy_opt(&mut original.source, FIELD);
    tidy_opt(&mut original.name, SHORT);
    tidy_opt(&mut original.context_line, FIELD);
    tidy_list(&mut original.pre_context, CONTEXT_LINES, FIELD);
    tidy_list(&mut original.post_context, CONTEXT_LINES, FIELD);
}

fn tidy_frame(frame: &mut Frame) {
    tidy_opt(&mut frame.filename, FIELD);
    tidy_opt(&mut frame.abs_path, FIELD);
    tidy_opt(&mut frame.module, SHORT);
    tidy_opt(&mut frame.function, SHORT);
    tidy_opt(&mut frame.context_line, FIELD);
    tidy_list(&mut frame.pre_context, CONTEXT_LINES, FIELD);
    tidy_list(&mut frame.post_context, CONTEXT_LINES, FIELD);
    if let Some(original) = &mut frame.original {
        tidy_original(original);
    }
}

/// Keeps the innermost frames (the end of the list, where the error was
/// raised) when there are too many.
fn tidy_frames(frames: &mut Vec<Frame>) -> bool {
    let cut = frames.len() > MAX_FRAMES;
    if cut {
        frames.drain(..frames.len() - MAX_FRAMES);
    }
    frames.iter_mut().for_each(tidy_frame);
    cut
}

/// Cuts every text of `event` and the length of its lists. Returns
/// whether a list lost entries.
pub(crate) fn tidy_event(event: &mut Event) -> bool {
    let mut cut = false;
    tidy(&mut event.event_id, 64);
    tidy(&mut event.platform, 64);
    for field in [
        &mut event.logger,
        &mut event.transaction,
        &mut event.server_name,
        &mut event.release,
        &mut event.dist,
        &mut event.environment,
    ] {
        tidy_opt(field, SHORT);
    }
    if let Some(message) = &mut event.message {
        message.formatted = super::text::plain(&message.formatted, LONG);
        tidy_opt(&mut message.template, FIELD);
    }
    cut |= event.exceptions.len() > MAX_EXCEPTIONS;
    event.exceptions.truncate(MAX_EXCEPTIONS);
    for exception in &mut event.exceptions {
        tidy_opt(&mut exception.ty, SHORT);
        if let Some(value) = &mut exception.value {
            *value = super::text::plain(value, LONG);
        }
        tidy_opt(&mut exception.module, SHORT);
        if let Some(mechanism) = &mut exception.mechanism {
            tidy_opt(&mut mechanism.ty, 64);
        }
        cut |= tidy_frames(&mut exception.frames);
    }
    cut |= tidy_frames(&mut event.stacktrace);
    cut |= event.breadcrumbs.len() > MAX_BREADCRUMBS;
    if event.breadcrumbs.len() > MAX_BREADCRUMBS {
        let extra = event.breadcrumbs.len() - MAX_BREADCRUMBS;
        event.breadcrumbs.drain(..extra);
    }
    for crumb in &mut event.breadcrumbs {
        tidy_opt(&mut crumb.ty, 64);
        tidy_opt(&mut crumb.category, SHORT);
        tidy_opt(&mut crumb.message, FIELD);
    }
    if let Some(request) = &mut event.request {
        tidy_opt(&mut request.method, 16);
        tidy_opt(&mut request.url, FIELD);
        tidy_opt(&mut request.query_string, FIELD);
        for (name, value) in request.headers.iter_mut().chain(request.env.iter_mut()) {
            tidy(name, 128);
            tidy(value, FIELD);
        }
    }
    if let Some(user) = &mut event.user {
        for field in [
            &mut user.id,
            &mut user.username,
            &mut user.email,
            &mut user.ip_address,
        ] {
            tidy_opt(field, SHORT);
        }
    }
    cut |= event.tags.len() > MAX_TAGS;
    event.tags.truncate(MAX_TAGS);
    for (name, value) in &mut event.tags {
        tidy(name, 128);
        tidy(value, SHORT);
    }
    tidy_list(&mut event.fingerprint, 16, SHORT);
    if let Some(sdk) = &mut event.sdk {
        tidy(&mut sdk.name, 128);
        tidy_opt(&mut sdk.version, 64);
    }
    cut
}
