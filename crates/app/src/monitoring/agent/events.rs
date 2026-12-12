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

use std::sync::Arc;

use senvakara_monitor_core::protocol::{
    Event, EventsPage, EventsSinceParams, Request, MAX_EVENTS_PER_PAGE,
};
use senvakara_monitor_core::rules::Transition;

use super::client::{AgentClient, CALL_TIMEOUT};
use crate::monitoring::alerts;
use crate::App;

/// Pages read per sync at most (10 000 events).
pub(crate) const MAX_PAGES: usize = 20;

/// The rule transitions among `events`; a body that does not read as one
/// is skipped.
pub(crate) fn alert_transitions(events: &[Event]) -> Vec<Transition> {
    events
        .iter()
        .filter(|e| e.kind.starts_with("alert."))
        .filter_map(|e| serde_json::from_value(e.body.clone()).ok())
        .collect()
}

/// Reads the agent's events after the saved cursor and folds its
/// transitions into the inbox; `catch_up` sums up the notifications.
/// Returns how many transitions were folded. Fails with a sentence.
pub(crate) async fn catch_up(
    app: &Arc<App>,
    host_id: &str,
    client: &AgentClient,
    catch_up: bool,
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
        if page.dropped > 0 {
            crate::logging::warn(&format!(
                "monitoring agent: host {host_id} pruned {} events before they were read",
                page.dropped
            ));
        }
        let empty = page.events.is_empty();
        let transitions = alert_transitions(&page.events);
        if !transitions.is_empty() {
            let (app, host) = (app.clone(), host_id.to_string());
            folded += tokio::task::spawn_blocking(move || {
                alerts::fold_agent(&app, &host, transitions, catch_up)
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.message)?;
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
