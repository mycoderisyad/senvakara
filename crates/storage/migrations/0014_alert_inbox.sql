-- Schema v14: the alert inbox and the alert settings (ADR-048,
-- MON-IMPL-30, MON-IMPL-32). An inbox entry groups the alerts of one rule
-- in one app (senvakara-monitor-core's InboxEntry, as JSON); its events are
-- the transitions folded into it. An entry keeps its rule id without a
-- foreign key: it stays readable after the rule is removed.

CREATE TABLE monitor_inbox (
    id TEXT PRIMARY KEY,
    app_id TEXT NOT NULL REFERENCES monitor_apps(id) ON DELETE CASCADE,
    rule_id TEXT NOT NULL,
    rule_name TEXT NOT NULL,
    -- `info`, `warning` or `critical`: the loudest seen.
    severity TEXT NOT NULL CHECK(severity IN ('info','warning','critical')),
    -- 1 while a subject is still firing.
    open INTEGER NOT NULL CHECK(open IN (0,1)),
    first_ms INTEGER NOT NULL,
    last_ms INTEGER NOT NULL,
    acknowledged INTEGER NOT NULL DEFAULT 0 CHECK(acknowledged IN (0,1)),
    muted_until_ms INTEGER,
    -- 0 until the user saw the entry since it last changed.
    seen INTEGER NOT NULL DEFAULT 0 CHECK(seen IN (0,1)),
    entry_json TEXT NOT NULL,
    -- Where "Jump to cause" goes (a chart, a log, a deploy, an issue).
    target_json TEXT NOT NULL
);
CREATE INDEX idx_monitor_inbox_app ON monitor_inbox(app_id, open, last_ms);
CREATE INDEX idx_monitor_inbox_rule ON monitor_inbox(app_id, rule_id, last_ms);

-- The transitions of an entry, newest kept (crates/storage caps them).
CREATE TABLE monitor_inbox_events (
    entry_id TEXT NOT NULL REFERENCES monitor_inbox(id) ON DELETE CASCADE,
    at_ms INTEGER NOT NULL,
    event_json TEXT NOT NULL
);
CREATE INDEX idx_monitor_inbox_events_entry ON monitor_inbox_events(entry_id, at_ms);

-- The alert settings: one row. keep_in_tray: closing the window keeps the
-- app in the tray; generic_text: notifications name only the app and a
-- count; background_secs: the background poll interval (floor 30 s).
CREATE TABLE monitor_settings (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    keep_in_tray INTEGER NOT NULL DEFAULT 0 CHECK(keep_in_tray IN (0,1)),
    generic_text INTEGER NOT NULL DEFAULT 0 CHECK(generic_text IN (0,1)),
    background_secs INTEGER NOT NULL DEFAULT 60 CHECK(background_secs >= 30)
);
INSERT INTO monitor_settings(id) VALUES(1);

-- Apps watched in the background while the window is hidden; off unless
-- the user turns it on.
CREATE TABLE monitor_app_settings (
    app_id TEXT PRIMARY KEY REFERENCES monitor_apps(id) ON DELETE CASCADE,
    background INTEGER NOT NULL DEFAULT 0 CHECK(background IN (0,1))
);
