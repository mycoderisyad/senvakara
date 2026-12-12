//! Catching up with what a host's agent recorded (`events.since`, API.md
//! §12.8): the transitions of the rules it evaluates go into the inbox like
//! the desktop's own, from a cursor kept per host in the database, so an
//! alert that fired while the desktop was closed shows once and only once.
//!
//! Decisions:
//! - `alert.*` events go into the inbox; `hub.*` events (incidents and
//!   issues of a hub, `docs/API.md` §13.5) go to the alert engine through
//!   [`crate::monitoring::hub::fold_events`], from the same cursor;
//!   `collector.*` events are skipped (their screens read them on their
//!   own).
//! - The cursor is saved after each page is folded: a crash re-reads at
//!   most one page, never skips one.
//! - At most [`MAX_PAGES`] pages per sync; the rest waits for the next.
//! - The agent is trusted with its own host only: a transition of a rule
//!   that does not concern the host, or of a subject the desktop did not
//!   give it, is dropped, and its time is kept between [`OLDEST_MS`] ago
//!   and now.
//! - A page whose cursor goes back (unless the agent says its store was
//!   replaced) or past what the database keeps is refused before anything
//!   on it is folded; events outside the page's cursors are dropped.
//! - The notifier hears a sync once, at its end: a flood is summed up.

use std::collections::HashMap;
use std::sync::Arc;

use senvakara_monitor_core::protocol::{
    Event, EventsPage, EventsSinceParams, Request, MAX_EVENTS_PER_PAGE,
};
use senvakara_monitor_core::rules::{SubjectId, Transition};

use super::client::{AgentClient, CALL_TIMEOUT};
use super::rules::host_rules;
use crate::monitoring::alerts::{self, Heard};
use crate::monitoring::connections::now_ms;
use crate::App;

/// Pages read per sync at most (10 000 events).
pub(crate) const MAX_PAGES: usize = 20;

/// The oldest time an agent's transition keeps (30 days, as long as the
/// inbox keeps a closed entry).
const OLDEST_MS: i64 = 30 * 86_400_000;

/// The largest cursor the database keeps.
const MAX_CURSOR: u64 = i64::MAX as u64;

/// The rule transitions among `events`; a body that does not read as one
/// is skipped.
pub(crate) fn alert_transitions(events: &[Event]) -> Vec<Transition> {
    events
        .iter()
        .filter(|e| e.kind.starts_with("alert."))
        .filter_map(|e| serde_json::from_value(e.body.clone()).ok())
        .collect()
}

/// The transitions of `transitions` the agent of `host_id` may speak for:
/// rules that concern the host, for a subject the desktop gave it, at a
/// time between [`OLDEST_MS`] before `now_ms` and `now_ms`.
fn scoped(
    app: &App,
    host_id: &str,
    transitions: Vec<Transition>,
    now_ms: i64,
) -> Result<Vec<Transition>, String> {
    let rules: HashMap<String, Option<Vec<SubjectId>>> = {
        let db = app.state.db.lock().unwrap();
        host_rules(&db, host_id)
            .map_err(|e| e.message)?
            .into_iter()
            .map(|r| (r.rule.id.as_str().to_string(), r.subjects))
            .collect()
    };
    Ok(transitions
        .into_iter()
        .filter(|t| match rules.get(t.rule.as_str()) {
            Some(Some(subjects)) => subjects.contains(&t.subject),
            Some(None) => true,
            None => false,
        })
        .map(|mut t| {
            t.at_ms = t.at_ms.clamp(now_ms.saturating_sub(OLDEST_MS), now_ms);
            t
        })
        .collect())
}

/// Refuses a page whose cursor goes back from `cursor`, unless the agent
/// says its store was replaced, or past what the database keeps; drops the
/// events outside the page's cursors. Fails with a sentence.
fn checked(mut page: EventsPage, cursor: u64) -> Result<EventsPage, String> {
    if page.next_cursor > MAX_CURSOR {
        return Err(format!(
            "the agent's event cursor {} is past what this computer keeps",
            page.next_cursor
        ));
    }
    if page.next_cursor < cursor && !page.cursor_reset {
        return Err(format!(
            "the agent's event cursor went back from {cursor} to {}",
            page.next_cursor
        ));
    }
    let (reset, next) = (page.cursor_reset, page.next_cursor);
    page.events
        .retain(|e| (reset || e.seq > cursor) && e.seq <= next);
    Ok(page)
}

/// Reads the agent's events after the saved cursor and folds its
/// transitions into the inbox; the notifier hears them at the end, summed
/// up for a `catch_up` or a flood. Returns how many transitions were
/// folded. Fails with a sentence.
pub(crate) async fn catch_up(
    app: &Arc<App>,
    host_id: &str,
    client: &AgentClient,
    catch_up: bool,
) -> Result<usize, String> {
    let mut heard = Heard::default();
    let read = read_pages(app, host_id, client, catch_up, &mut heard).await;
    alerts::tell_agent(app, &heard, catch_up);
    read
}

async fn read_pages(
    app: &Arc<App>,
    host_id: &str,
    client: &AgentClient,
    catch_up: bool,
    heard: &mut Heard,
) -> Result<usize, String> {
    let mut cursor = app
        .state
        .db
        .lock()
        .unwrap()
        .agent_record(host_id)
        .ok()
        .flatten()
        .map_or(0, |r| r.events_cursor);
    let mut folded = 0;
    for _ in 0..MAX_PAGES {
        let ask = Request::EventsSince(EventsSinceParams {
            cursor,
            limit: MAX_EVENTS_PER_PAGE,
        });
        let page: EventsPage = client
            .call(&ask, CALL_TIMEOUT)
            .await
            .map_err(|e| e.sentence())?;
        let page = checked(page, cursor)?;
        if page.dropped > 0 {
            crate::logging::warn(&format!(
                "monitoring agent: host {host_id} pruned {} events before they were read",
                page.dropped
            ));
        }
        let empty = page.events.is_empty();
        let transitions = scoped(app, host_id, alert_transitions(&page.events), now_ms())?;
        if !transitions.is_empty() {
            let (app, host) = (app.clone(), host_id.to_string());
            let (count, more) =
                tokio::task::spawn_blocking(move || alerts::fold_agent(&app, &host, transitions))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.message)?;
            folded += count;
            heard.merge(more);
        }
        let hub_events: Vec<Event> = page
            .events
            .iter()
            .filter(|e| e.kind.starts_with("hub."))
            .cloned()
            .collect();
        if !hub_events.is_empty() {
            let (app, host) = (app.clone(), host_id.to_string());
            folded += tokio::task::spawn_blocking(move || {
                crate::monitoring::hub::fold_events(&app, &host, &hub_events, catch_up)
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.message)?;
        }
        let moved = page.next_cursor != cursor;
        if moved {
            app.state
                .db
                .lock()
                .unwrap()
                .save_agent_cursor(host_id, page.next_cursor)
                .map_err(|e| e.to_string())?;
            cursor = page.next_cursor;
        }
        if empty || !moved {
            break;
        }
    }
    Ok(folded)
}
