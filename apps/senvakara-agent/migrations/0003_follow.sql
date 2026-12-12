-- Agent store, schema 3 (MON-IMPL-36): the log sources the desktop
-- configured and where each follower stands, so a restart resumes without
-- losing or repeating a line. Lines themselves are never stored.

-- The whole source list as the desktop sent it (JSON list of
-- protocol::LogSource), with its version; one row.
CREATE TABLE source_set (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    version INTEGER NOT NULL,
    body TEXT NOT NULL
);

-- The position after the last line counted (JSON of follow::Saved), and
-- the Unix time it was saved. Written in the same transaction as the
-- counts of the lines before it.
CREATE TABLE positions (
    source TEXT PRIMARY KEY,
    position TEXT NOT NULL,
    saved_at INTEGER NOT NULL
) WITHOUT ROWID;
