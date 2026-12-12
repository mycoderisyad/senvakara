-- Hub store, schema 2: error intake (MON-IMPL-46 to 48). Times are Unix
-- milliseconds.

-- Projects the desktop created; ids are what DSNs and envelope paths use.
CREATE TABLE projects (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    created_ms INTEGER NOT NULL
);

-- Public keys: 32 lowercase hex digits each, at most 10 per project.
CREATE TABLE project_keys (
    public_key TEXT PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    created_ms INTEGER NOT NULL
) WITHOUT ROWID;

-- One row per grouping hash and project. issue is the grouping::Issue as
-- JSON; state, count and last_seen_ms repeat it for filtering and
-- sorting. first_event_id is the event kept longest.
-- regressed_ms and regressed_count are set when a resolved issue happened
-- again (the errors.newest_regression signal). Issue rows count toward the
-- project's quota (MON-IMPL-51): over it, resolved and ignored issues go
-- before first events and open issues; the size cap of hub.db removes
-- resolved and ignored issues only. Otherwise they go with their project.
CREATE TABLE issues (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    hash TEXT NOT NULL,
    state TEXT NOT NULL,
    count INTEGER NOT NULL,
    last_seen_ms INTEGER NOT NULL,
    issue TEXT NOT NULL,
    first_event_id INTEGER,
    regressed_ms INTEGER,
    regressed_count INTEGER,
    UNIQUE (project_id, hash)
);
CREATE INDEX issues_by_last_seen ON issues (project_id, last_seen_ms);
CREATE INDEX issues_by_count ON issues (project_id, count);

-- Stored events, scrubbed: the newest 30 of each issue plus its first,
-- within the project's quota, at most 90 days (the first event stays).
-- body is the envelope::Event as JSON, at most 256 KiB; trimmed lists the
-- optional parts removed to fit (JSON array); level, release and
-- environment repeat it for the event list.
CREATE TABLE events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    issue_id INTEGER NOT NULL REFERENCES issues (id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL,
    event_id TEXT NOT NULL,
    received_ms INTEGER NOT NULL,
    level TEXT NOT NULL,
    release TEXT,
    environment TEXT,
    size INTEGER NOT NULL,
    trimmed TEXT NOT NULL,
    body TEXT NOT NULL
);
CREATE INDEX events_by_issue ON events (issue_id, id);
CREATE INDEX events_by_project ON events (project_id, id);

-- Events received per project and minute, kept an hour, for the
-- errors.events_5m signal.
CREATE TABLE event_minutes (
    project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    minute_ms INTEGER NOT NULL,
    count INTEGER NOT NULL,
    PRIMARY KEY (project_id, minute_ms)
) WITHOUT ROWID;
