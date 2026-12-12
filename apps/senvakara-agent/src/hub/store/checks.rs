//! The check set and each check's state.

use rusqlite::{params, OptionalExtension, Row};
use senvakara_monitor_core::protocol::{CheckSpec, Target};
use senvakara_monitor_core::uptime::{CheckResult, HeartbeatState, Outcome, Tracker};
use sha2::{Digest, Sha256};

use super::{HubStore, HubStoreError, Result};

/// One check as stored, with its state.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StoredCheck {
    /// Without the heartbeat token.
    pub(crate) spec: CheckSpec,
    pub(crate) token_sha256: Option<[u8; 32]>,
    pub(crate) tracker: Tracker,
    pub(crate) heartbeat: Option<HeartbeatState>,
    pub(crate) days_left: Option<i64>,
}

/// Why a check set was not stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PutRefused {
    /// The hub holds this newer version.
    Older(u64),
    /// A new heartbeat came without a token.
    NoToken(String),
}

const COLUMNS: &str = "spec, token_sha256, tracker, heartbeat, days_left, paused";

/// SHA-256 of a heartbeat token.
pub(crate) fn token_hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

pub(crate) fn json_error(what: &str) -> HubStoreError {
    HubStoreError::Bad(format!("a stored {what} is not valid"))
}

/// One `checks` row as read: spec, token hash, tracker, heartbeat state,
/// days left and the paused flag.
type Raw = (
    String,
    Option<Vec<u8>>,
    String,
    Option<String>,
    Option<i64>,
    bool,
);

fn from_row(row: &Row<'_>) -> rusqlite::Result<Raw> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn parse((spec, token, tracker, heartbeat, days_left, paused): Raw) -> Result<StoredCheck> {
    let mut spec: CheckSpec = serde_json::from_str(&spec).map_err(|_| json_error("check"))?;
    // The column is the flag's one home (migration 0004).
    spec.paused = paused;
    Ok(StoredCheck {
        spec,
        token_sha256: token.and_then(|bytes| bytes.try_into().ok()),
        tracker: serde_json::from_str(&tracker).map_err(|_| json_error("check state"))?,
        heartbeat: match heartbeat {
            Some(text) => {
                Some(serde_json::from_str(&text).map_err(|_| json_error("heartbeat state"))?)
            }
            None => None,
        },
        days_left,
    })
}

impl HubStore {
    /// Replaces the check set with `checks` at `version`. A check that
    /// keeps its id and kind keeps its state and history; a removed check
    /// loses both. Heartbeat tokens are stored as their SHA-256. A
    /// heartbeat that is resumed is given a whole period from now, so the
    /// silence of its pause does not count against it.
    ///
    /// The set must already be valid (`checks::spec::set_problem`).
    pub(crate) fn put_checks(
        &mut self,
        version: u64,
        checks: &[CheckSpec],
        now_ms: i64,
    ) -> Result<std::result::Result<(), PutRefused>> {
        let held = self.checks_version()?;
        if version < held {
            return Ok(Err(PutRefused::Older(held)));
        }
        let before = self.stored_checks()?;
        let tx = self.conn.transaction()?;
        for check in checks {
            let old = before.iter().find(|old| old.spec.id == check.id);
            let same_kind = old.is_some_and(|old| old.spec.target.kind() == check.target.kind());
            let mut spec = check.clone();
            spec.paused = false;
            let mut token_sha256 = None;
            if let Target::Heartbeat { token, .. } = &mut spec.target {
                token_sha256 = match (token.take(), old) {
                    (Some(token), _) => Some(token_hash(&token)),
                    (None, Some(old)) if same_kind => old.token_sha256,
                    (None, _) => return Ok(Err(PutRefused::NoToken(check.id.clone()))),
                };
            }
            let kept = old.filter(|_| same_kind);
            let tracker = kept.map_or_else(Tracker::new, |old| old.tracker.clone());
            let resumed = kept.is_some_and(|old| old.spec.paused) && !check.paused;
            let heartbeat = match &spec.target {
                Target::Heartbeat { .. } => Some(
                    kept.filter(|_| !resumed)
                        .and_then(|old| old.heartbeat.clone())
                        .unwrap_or_else(|| HeartbeatState::new(now_ms)),
                ),
                _ => None,
            };
            let days_left = kept.and_then(|old| old.days_left);
            if old.is_some() && !same_kind {
                // A new kind is a new check: its history says nothing now.
                tx.execute("DELETE FROM checks WHERE id = ?1", [&check.id])?;
            }
            tx.execute(
                "INSERT INTO checks
                     (id, spec, token_sha256, tracker, heartbeat, days_left, paused)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (id) DO UPDATE SET spec = excluded.spec,
                     token_sha256 = excluded.token_sha256, heartbeat = excluded.heartbeat,
                     paused = excluded.paused",
                params![
                    check.id,
                    to_json(&spec),
                    token_sha256.map(|hash| hash.to_vec()),
                    to_json(&tracker),
                    heartbeat.as_ref().map(to_json),
                    days_left,
                    check.paused,
                ],
            )?;
        }
        for old in &before {
            if !checks.iter().any(|check| check.id == old.spec.id) {
                tx.execute("DELETE FROM checks WHERE id = ?1", [&old.spec.id])?;
            }
        }
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('checks_version', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [i64::try_from(version).unwrap_or(i64::MAX)],
        )?;
        tx.commit()?;
        Ok(Ok(()))
    }

    /// The version of the stored check set; 0 before the first push.
    pub(crate) fn checks_version(&self) -> Result<u64> {
        Ok(self.meta("checks_version")?.unwrap_or(0).max(0) as u64)
    }

    /// Every check, by id.
    pub(crate) fn stored_checks(&self) -> Result<Vec<StoredCheck>> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!("SELECT {COLUMNS} FROM checks ORDER BY id"))?;
        let rows = stmt.query_map([], from_row)?;
        let mut checks = Vec::new();
        for row in rows {
            checks.push(parse(row?)?);
        }
        Ok(checks)
    }

    pub(crate) fn stored_check(&self, id: &str) -> Result<Option<StoredCheck>> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!("SELECT {COLUMNS} FROM checks WHERE id = ?1"))?;
        stmt.query_row([id], from_row)
            .optional()?
            .map(parse)
            .transpose()
    }

    /// Stores one result and the state it left (tracker, heartbeat, days
    /// left). The caller holds the transaction that covers both.
    pub(crate) fn save_result(
        &self,
        id: &str,
        result: &CheckResult,
        state: &StoredCheck,
    ) -> Result<()> {
        let (outcome, reason) = match &result.outcome {
            Outcome::Up => (0, None),
            Outcome::Down { reason } => (1, Some(reason.as_str())),
            Outcome::NotRun { reason } => (2, Some(reason.as_str())),
        };
        self.conn.execute(
            "INSERT OR REPLACE INTO results (check_id, at_ms, outcome, response_ms, reason)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, result.at_ms, outcome, result.response_ms, reason],
        )?;
        self.save_state(id, state)
    }

    /// Stores the state of check `id`: tracker, heartbeat, days left.
    pub(crate) fn save_state(&self, id: &str, state: &StoredCheck) -> Result<()> {
        self.conn.execute(
            "UPDATE checks SET tracker = ?2, heartbeat = ?3, days_left = ?4 WHERE id = ?1",
            params![
                id,
                to_json(&state.tracker),
                state.heartbeat.as_ref().map(to_json),
                state.days_left,
            ],
        )?;
        Ok(())
    }

    /// Every heartbeat check's id and token hash.
    pub(crate) fn heartbeat_tokens(&self) -> Result<Vec<(String, [u8; 32])>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, token_sha256 FROM checks WHERE token_sha256 IS NOT NULL")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
        })?;
        let mut tokens = Vec::new();
        for row in rows {
            let (id, hash) = row?;
            if let Ok(hash) = <[u8; 32]>::try_from(hash) {
                tokens.push((id, hash));
            }
        }
        Ok(tokens)
    }
}

pub(super) fn to_json<T: serde::Serialize>(value: &T) -> String {
    // The types stored here always serialise; an empty object would only
    // ever be read back as invalid and reported.
    serde_json::to_string(value).unwrap_or_else(|_| "{}".to_owned())
}
