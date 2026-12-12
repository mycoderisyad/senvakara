-- Agent store, schema 1 (MON-IMPL-34). One row per timestamp per tier, the
-- values of every series packed into one blob (MON-SPIKE-07); the blob
-- layout is in src/store/packed.rs and docs/DATABASE.md.

-- Series ids are never reused, so a blob that still holds the id of a
-- forgotten series cannot be read as another series.
CREATE TABLE series (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL
);

-- Samples as collected (15 s by default), kept 48 h.
CREATE TABLE raw (ts INTEGER PRIMARY KEY, v BLOB NOT NULL);

-- One-minute roll-ups, kept 14 days.
CREATE TABLE m1 (ts INTEGER PRIMARY KEY, v BLOB NOT NULL);

-- Fifteen-minute roll-ups, kept 180 days.
CREATE TABLE m15 (ts INTEGER PRIMARY KEY, v BLOB NOT NULL);

-- Roll-up progress: the start of the first bucket not rolled up yet.
CREATE TABLE meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL) WITHOUT ROWID;

-- What the agent recorded for the desktop to catch up on; seq is the
-- cursor of events.since.
CREATE TABLE events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    ts INTEGER NOT NULL,
    kind TEXT NOT NULL,
    body TEXT NOT NULL
);
