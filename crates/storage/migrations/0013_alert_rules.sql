-- Schema v13: alert rules and their state per subject (ADR-048,
-- MON-IMPL-29). The rule itself is stored as JSON written by crates/app
-- (senvakara-monitor-core's Rule); the columns beside it are what the
-- database needs to list, cascade and seed. A rule covers one component,
-- or one host inside one app (the host rules of ADR-048).

CREATE TABLE monitor_rules (
    id TEXT PRIMARY KEY,
    app_id TEXT NOT NULL REFERENCES monitor_apps(id) ON DELETE CASCADE,
    component_id TEXT REFERENCES monitor_components(id) ON DELETE CASCADE,
    host_id TEXT REFERENCES hosts(id) ON DELETE CASCADE,
    -- `default` (from the table of default rules) or `user`.
    origin TEXT NOT NULL CHECK(origin IN ('default','user')),
    -- The row of the default table; NULL for a user rule.
    default_key TEXT,
    -- Rises with every edit of the definition; a mute is not an edit.
    version INTEGER NOT NULL DEFAULT 1,
    -- The rule-wide timed mute, also inside rule_json.
    muted_until_ms INTEGER,
    rule_json TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX idx_monitor_rules_app ON monitor_rules(app_id);

-- Which default rules were ever given to a subject of an app. A default is
-- created only when its seed row is new, so a component gets its defaults
-- exactly once, also when the app backfills components added before v13;
-- removing a default keeps its seed with removed = 1, so it never returns
-- by itself. `subject` is the component id, or the host id for host rules.
CREATE TABLE monitor_rule_seeds (
    app_id TEXT NOT NULL REFERENCES monitor_apps(id) ON DELETE CASCADE,
    subject TEXT NOT NULL,
    default_key TEXT NOT NULL,
    rule_id TEXT NOT NULL,
    component_id TEXT REFERENCES monitor_components(id) ON DELETE CASCADE,
    host_id TEXT REFERENCES hosts(id) ON DELETE CASCADE,
    removed INTEGER NOT NULL DEFAULT 0 CHECK(removed IN (0,1)),
    PRIMARY KEY(app_id, subject, default_key)
);

-- Where each rule stands for each subject (senvakara-monitor-core's
-- RuleState as JSON), so an alert continues after a restart.
CREATE TABLE monitor_rule_states (
    rule_id TEXT NOT NULL REFERENCES monitor_rules(id) ON DELETE CASCADE,
    subject TEXT NOT NULL,
    state_json TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    PRIMARY KEY(rule_id, subject)
);
