-- Hub store, schema 1: uptime checks (MON-IMPL-42 to 44). A file of its
-- own (hub.db beside metrics.db), so the metrics store's layout and
-- migrations stay as they are. Times are Unix milliseconds.

-- Small values: the version of the check set (checks_version) and the end
-- of the last hour rolled up (rolled_up_to_ms).
CREATE TABLE meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL) WITHOUT ROWID;

-- The checks the desktop pushed. spec is the CheckSpec as JSON without a
-- heartbeat token; token_sha256 is the SHA-256 of that token. tracker is
-- the uptime::Tracker as JSON, heartbeat the HeartbeatState. days_left is
-- the latest reading of a certificate check.
CREATE TABLE checks (
    id TEXT PRIMARY KEY,
    spec TEXT NOT NULL,
    token_sha256 BLOB UNIQUE,
    tracker TEXT NOT NULL,
    heartbeat TEXT,
    days_left INTEGER
) WITHOUT ROWID;

-- Every result, kept 31 days. outcome: 0 up, 1 down, 2 not run; reason is
-- set for down and not run.
CREATE TABLE results (
    check_id TEXT NOT NULL REFERENCES checks (id) ON DELETE CASCADE,
    at_ms INTEGER NOT NULL,
    outcome INTEGER NOT NULL,
    response_ms INTEGER,
    reason TEXT,
    PRIMARY KEY (check_id, at_ms)
) WITHOUT ROWID;

-- One row per check and hour, kept 400 days: result counts, response time
-- (min, max, sum and count of the results that had one) and the hour's
-- uptime::availability in milliseconds, so a long-range percentage is a
-- sum of whole hours.
CREATE TABLE results_hourly (
    check_id TEXT NOT NULL REFERENCES checks (id) ON DELETE CASCADE,
    hour_ms INTEGER NOT NULL,
    up INTEGER NOT NULL,
    down INTEGER NOT NULL,
    not_run INTEGER NOT NULL,
    rt_min INTEGER,
    rt_max INTEGER,
    rt_sum INTEGER NOT NULL,
    rt_count INTEGER NOT NULL,
    up_ms INTEGER NOT NULL,
    down_ms INTEGER NOT NULL,
    no_data_ms INTEGER NOT NULL,
    maintenance_ms INTEGER NOT NULL,
    PRIMARY KEY (check_id, hour_ms)
) WITHOUT ROWID;

-- Incidents opened and closed by the status window, kept 400 days after
-- they closed.
CREATE TABLE incidents (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    check_id TEXT NOT NULL REFERENCES checks (id) ON DELETE CASCADE,
    started_ms INTEGER NOT NULL,
    ended_ms INTEGER,
    cause TEXT NOT NULL,
    failed_checks INTEGER NOT NULL
);
CREATE INDEX incidents_by_check ON incidents (check_id, id);

-- Maintenance windows (uptime::MaintenanceWindow as JSON); check_id NULL
-- mutes every check.
CREATE TABLE maintenance (
    id INTEGER PRIMARY KEY,
    check_id TEXT REFERENCES checks (id) ON DELETE CASCADE,
    spec TEXT NOT NULL,
    label TEXT NOT NULL
);
