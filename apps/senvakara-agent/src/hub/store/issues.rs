//! Issues and their events: storing one scrubbed event, the per-issue
//! event cap, the per-project quota and the reads of the issue views.

use rusqlite::{params, OptionalExtension, Row};
use senvakara_monitor_core::envelope::{Event, Level};
use senvakara_monitor_core::grouping::{Action, Grouping, Issue, IssueState, Notice};
use senvakara_monitor_core::protocol::{EventFull, EventSummary, IssueRow, IssueSort};

use super::checks::{json_error, to_json};
use super::{HubStore, Result};

/// Events kept per issue besides its first.
pub(crate) const EVENTS_PER_ISSUE: i64 = 30;
/// Days an event is kept; an issue's first event stays.
pub(crate) const EVENT_DAYS: i64 = 90;
/// Events deleted per round when a quota or the cap is exceeded.
const PRUNE_BATCH: i64 = 100;
/// Rounds of quota pruning per stored event.
const MAX_QUOTA_ROUNDS: u32 = 32;

/// One event ready to store.
pub(crate) struct NewEvent<'a> {
    pub(crate) project_id: i64,
    pub(crate) grouping: &'a Grouping,
    pub(crate) event: &'a Event,
    /// The event as JSON, already within the size cap.
    pub(crate) body: &'a str,
    pub(crate) trimmed: &'a [String],
    pub(crate) received_ms: i64,
}

/// Which issues of a project a list reads, in which order.
pub(crate) struct IssueFilter<'a> {
    pub(crate) state: Option<IssueState>,
    pub(crate) sort: IssueSort,
    /// Lowercase text the title or culprit must contain.
    pub(crate) text: Option<&'a str>,
}

fn state_word(state: IssueState) -> &'static str {
    match state {
        IssueState::Unresolved => "unresolved",
        IssueState::Resolved => "resolved",
        IssueState::Ignored => "ignored",
    }
}

fn level_word(level: Level) -> &'static str {
    match level {
        Level::Fatal => "fatal",
        Level::Error => "error",
        Level::Warning => "warning",
        Level::Info => "info",
        Level::Debug => "debug",
    }
}

fn level_of(word: &str) -> Level {
    match word {
        "fatal" => Level::Fatal,
        "warning" => Level::Warning,
        "info" => Level::Info,
        "debug" => Level::Debug,
        _ => Level::Error,
    }
}

fn issue_row(row: &Row<'_>) -> rusqlite::Result<(i64, i64, String)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

fn parse_issue((id, project_id, json): (i64, i64, String)) -> Result<IssueRow> {
    Ok(IssueRow {
        id,
        project_id,
        issue: serde_json::from_str(&json).map_err(|_| json_error("issue"))?,
    })
}

impl HubStore {
    /// Stores one event under its issue, opening the issue for a new hash;
    /// keeps the newest [`EVENTS_PER_ISSUE`] events plus the first, and
    /// the project within `quota` bytes. Returns the issue and what the
    /// event means for alerts.
    pub(crate) fn store_event(&self, new: &NewEvent<'_>, quota: u64) -> Result<(IssueRow, Notice)> {
        let tx = self.conn.unchecked_transaction()?;
        let found = self
            .conn
            .query_row(
                "SELECT id, project_id, issue FROM issues WHERE project_id = ?1 AND hash = ?2",
                params![new.project_id, new.grouping.hash],
                issue_row,
            )
            .optional()?;
        let (issue_id, issue, notice, opened) = match found {
            Some(raw) => {
                let mut row = parse_issue(raw)?;
                let notice = row.issue.record(new.event, new.received_ms);
                (row.id, row.issue, notice, false)
            }
            None => {
                let (issue, notice) = Issue::open(new.grouping, new.event, new.received_ms);
                self.conn.execute(
                    "INSERT INTO issues (project_id, hash, state, count, last_seen_ms, issue)
                     VALUES (?1, ?2, '', 0, 0, '{}')",
                    params![new.project_id, new.grouping.hash],
                )?;
                (self.conn.last_insert_rowid(), issue, notice, true)
            }
        };
        self.conn.execute(
            "UPDATE issues SET state = ?2, count = ?3, last_seen_ms = ?4, issue = ?5 WHERE id = ?1",
            params![
                issue_id,
                state_word(issue.state),
                i64::try_from(issue.count).unwrap_or(i64::MAX),
                issue.last_seen_ms,
                to_json(&issue)
            ],
        )?;
        if notice == Notice::Regression {
            self.conn.execute(
                "UPDATE issues SET regressed_ms = ?2, regressed_count = ?3 WHERE id = ?1",
                params![
                    issue_id,
                    new.received_ms,
                    i64::try_from(issue.count).unwrap_or(i64::MAX)
                ],
            )?;
        }
        self.conn.execute(
            "INSERT INTO events (issue_id, project_id, event_id, received_ms, level, release,
                                 environment, size, trimmed, body)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                issue_id,
                new.project_id,
                new.event.event_id,
                new.received_ms,
                level_word(new.event.level),
                new.event.release,
                new.event.environment,
                new.body.len() as i64,
                to_json(&new.trimmed),
                new.body
            ],
        )?;
        let event_row = self.conn.last_insert_rowid();
        if opened {
            self.conn.execute(
                "UPDATE issues SET first_event_id = ?2 WHERE id = ?1",
                params![issue_id, event_row],
            )?;
        }
        self.cap_issue(issue_id)?;
        let minute = new.received_ms.div_euclid(60_000) * 60_000;
        self.conn.execute(
            "INSERT INTO event_minutes (project_id, minute_ms, count) VALUES (?1, ?2, 1)
             ON CONFLICT (project_id, minute_ms) DO UPDATE SET count = count + 1",
            params![new.project_id, minute],
        )?;
        self.keep_quota(new.project_id, issue_id, quota)?;
        tx.commit()?;
        let row = IssueRow {
            id: issue_id,
            project_id: new.project_id,
            issue,
        };
        Ok((row, notice))
    }

    /// Deletes the events of `issue_id` past the newest
    /// [`EVENTS_PER_ISSUE`], never its first.
    fn cap_issue(&self, issue_id: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM events WHERE issue_id = ?1
               AND id <> COALESCE((SELECT first_event_id FROM issues WHERE id = ?1), -1)
               AND id < (SELECT id FROM events WHERE issue_id = ?1
                         ORDER BY id DESC LIMIT 1 OFFSET ?2)",
            params![issue_id, EVENTS_PER_ISSUE - 1],
        )?;
        Ok(())
    }

    /// Bytes the project's stored events take; its quota also counts its
    /// issue rows ([`Self::issue_bytes`]).
    pub(crate) fn event_bytes(&self, project_id: i64) -> Result<u64> {
        let used: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(size), 0) FROM events WHERE project_id = ?1",
            [project_id],
            |row| row.get(0),
        )?;
        Ok(u64::try_from(used).unwrap_or(0))
    }

    /// Bytes the project's issue rows take. `octet_length` reads only the
    /// record headers, not the JSON itself.
    fn issue_bytes(&self, project_id: i64) -> Result<u64> {
        let used: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(octet_length(issue)), 0) FROM issues WHERE project_id = ?1",
            [project_id],
            |row| row.get(0),
        )?;
        Ok(u64::try_from(used).unwrap_or(0))
    }

    /// Deletes from the project while its events and issue rows take more
    /// than `quota` bytes, oldest first: events other than first events,
    /// then resolved and ignored issues with their events, then first
    /// events, then open issues. Never the issue `keep`, which the event
    /// being stored belongs to.
    fn keep_quota(&self, project_id: i64, keep: i64, quota: u64) -> Result<()> {
        for _ in 0..MAX_QUOTA_ROUNDS {
            if self.event_bytes(project_id)? + self.issue_bytes(project_id)? <= quota {
                return Ok(());
            }
            if self.drop_oldest_events(Some(project_id), false)? == 0
                && self.drop_oldest_issues(Some(project_id), Some(keep), false)? == 0
                && self.drop_oldest_events(Some(project_id), true)? == 0
                && self.drop_oldest_issues(Some(project_id), Some(keep), true)? == 0
            {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Deletes the [`PRUNE_BATCH`] issues of `project_id` (or of every
    /// project) seen least recently, with their events: resolved and
    /// ignored ones only unless `open` is set, and never `keep`.
    pub(crate) fn drop_oldest_issues(
        &self,
        project_id: Option<i64>,
        keep: Option<i64>,
        open: bool,
    ) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM issues WHERE id IN (
                 SELECT id FROM issues
                 WHERE (?1 IS NULL OR project_id = ?1) AND id <> COALESCE(?2, -1)
                   AND (?3 OR state <> 'unresolved')
                 ORDER BY last_seen_ms, id LIMIT ?4)",
            params![project_id, keep, open, PRUNE_BATCH],
        )?)
    }

    /// Deletes the oldest [`PRUNE_BATCH`] events of `project_id` (or of
    /// every project), first events only when `firsts` is set.
    pub(crate) fn drop_oldest_events(
        &self,
        project_id: Option<i64>,
        firsts: bool,
    ) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM events WHERE id IN (
                 SELECT id FROM events
                 WHERE (?1 IS NULL OR project_id = ?1)
                   AND (?2 OR id NOT IN (SELECT first_event_id FROM issues
                                         WHERE first_event_id IS NOT NULL))
                 ORDER BY id LIMIT ?3)",
            params![project_id, firsts, PRUNE_BATCH],
        )?)
    }

    /// Events past [`EVENT_DAYS`] (first events stay) and counters older
    /// than an hour.
    pub(crate) fn prune_events(&self, now_ms: i64) -> Result<usize> {
        let removed = self.conn.execute(
            "DELETE FROM events WHERE received_ms < ?1
               AND id NOT IN (SELECT first_event_id FROM issues WHERE first_event_id IS NOT NULL)",
            [now_ms - EVENT_DAYS * super::DAY_MS],
        )?;
        self.conn.execute(
            "DELETE FROM event_minutes WHERE minute_ms < ?1",
            [now_ms - super::HOUR_MS],
        )?;
        Ok(removed)
    }

    /// Up to `limit` issues of a project after `after` (the sort key and id
    /// of the previous page's last issue), skipping `offset` first, and only
    /// those whose title or culprit contains `text` (already lowercase;
    /// SQLite's `lower` folds ASCII letters only, so only those match
    /// without case). The text is a bound parameter, never part of the SQL.
    pub(crate) fn issues_page(
        &self,
        project_id: i64,
        filter: &IssueFilter<'_>,
        after: Option<(i64, i64)>,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<IssueRow>> {
        let key = match filter.sort {
            IssueSort::LastSeen => "last_seen_ms",
            IssueSort::Count => "count",
        };
        let (after_key, after_id) = after.unwrap_or((i64::MAX, i64::MAX));
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT id, project_id, issue FROM issues
             WHERE project_id = ?1 AND (?2 IS NULL OR state = ?2)
               AND ({key}, id) < (?3, ?4)
               AND (?6 IS NULL
                    OR instr(lower(json_extract(issue, '$.title')), ?6) > 0
                    OR instr(lower(json_extract(issue, '$.culprit')), ?6) > 0)
             ORDER BY {key} DESC, id DESC LIMIT ?5 OFFSET ?7"
        ))?;
        let rows = stmt.query_map(
            params![
                project_id,
                filter.state.map(state_word),
                after_key,
                after_id,
                limit,
                filter.text,
                offset
            ],
            issue_row,
        )?;
        let mut issues = Vec::new();
        for row in rows {
            issues.push(parse_issue(row?)?);
        }
        Ok(issues)
    }

    pub(crate) fn issue(&self, id: i64) -> Result<Option<IssueRow>> {
        self.conn
            .query_row(
                "SELECT id, project_id, issue FROM issues WHERE id = ?1",
                [id],
                issue_row,
            )
            .optional()?
            .map(parse_issue)
            .transpose()
    }

    /// Applies a user action; `None` when there is no such issue.
    pub(crate) fn set_issue_state(&self, id: i64, action: Action) -> Result<Option<IssueRow>> {
        let Some(mut row) = self.issue(id)? else {
            return Ok(None);
        };
        row.issue.apply(action);
        self.conn.execute(
            "UPDATE issues SET state = ?2, issue = ?3 WHERE id = ?1",
            params![id, state_word(row.issue.state), to_json(&row.issue)],
        )?;
        Ok(Some(row))
    }

    /// The newest `count` events of an issue, newest first, then its first
    /// event when it is not among them.
    pub(crate) fn event_summaries(&self, issue_id: i64, count: u32) -> Result<Vec<EventSummary>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT e.id, e.event_id, e.received_ms, e.level, e.release, e.environment, e.size,
                    e.id = COALESCE(i.first_event_id, -1)
             FROM events e JOIN issues i ON i.id = e.issue_id
             WHERE e.issue_id = ?1
               AND (e.id IN (SELECT id FROM events WHERE issue_id = ?1
                             ORDER BY id DESC LIMIT ?2)
                    OR (?2 > 0 AND e.id = i.first_event_id))
             ORDER BY e.id DESC",
        )?;
        let rows = stmt.query_map(params![issue_id, count], |row| {
            Ok(EventSummary {
                id: row.get(0)?,
                event_id: row.get(1)?,
                received_ms: row.get(2)?,
                level: level_of(&row.get::<_, String>(3)?),
                release: row.get(4)?,
                environment: row.get(5)?,
                size: row.get::<_, i64>(6)?.max(0) as u64,
                first: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// One event in full; `None` when it was pruned or never existed.
    pub(crate) fn event_full(&self, id: i64) -> Result<Option<EventFull>> {
        let found = self
            .conn
            .query_row(
                "SELECT issue_id, project_id, received_ms, trimmed, body FROM events WHERE id = ?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((issue_id, project_id, received_ms, trimmed, body)) = found else {
            return Ok(None);
        };
        Ok(Some(EventFull {
            id,
            issue_id,
            project_id,
            received_ms,
            trimmed: serde_json::from_str(&trimmed).map_err(|_| json_error("event"))?,
            event: serde_json::from_str(&body).map_err(|_| json_error("event"))?,
        }))
    }

    /// Per project: events received since `since_ms`, the newest issue's
    /// id, and the newest regression's issue id and count.
    pub(crate) fn error_signals(&self, since_ms: i64) -> Result<Vec<ErrorSignals>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT p.id,
                    (SELECT COALESCE(SUM(count), 0) FROM event_minutes m
                     WHERE m.project_id = p.id AND m.minute_ms >= ?1),
                    (SELECT id FROM issues i WHERE i.project_id = p.id
                     ORDER BY id DESC LIMIT 1),
                    (SELECT id || ':' || regressed_count FROM issues i
                     WHERE i.project_id = p.id AND regressed_ms IS NOT NULL
                     ORDER BY regressed_ms DESC, id DESC LIMIT 1)
             FROM projects p ORDER BY p.id",
        )?;
        let rows = stmt.query_map([since_ms], |row| {
            Ok(ErrorSignals {
                project_id: row.get(0)?,
                events: row.get(1)?,
                newest_issue: row.get(2)?,
                newest_regression: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    #[cfg(test)]
    pub(crate) fn event_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))?)
    }
}

/// The `errors.*` signals of one project.
pub(crate) struct ErrorSignals {
    pub(crate) project_id: i64,
    pub(crate) events: i64,
    pub(crate) newest_issue: Option<i64>,
    pub(crate) newest_regression: Option<String>,
}
