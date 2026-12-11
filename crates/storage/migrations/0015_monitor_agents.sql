-- Schema v15: the desktop's side of each host's monitoring agent
-- (MON-IMPL-40, ADR-044, ADR-048). One row per host whose agent answered
-- at least once: the cursor of `events.since`, so an event is read once
-- across launches, and the rule set last pushed with `rules.put` (its
-- version and the SHA-256 of its content, so an unchanged set is not pushed
-- again). The per-host write secret is not here, nor its hash: crates/app
-- keeps the secret in the OS credential store under a name derived from the
-- host id.
CREATE TABLE monitor_agents (
    host_id TEXT PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE,
    events_cursor INTEGER NOT NULL DEFAULT 0 CHECK(events_cursor >= 0),
    rules_version INTEGER NOT NULL DEFAULT 0 CHECK(rules_version >= 0),
    -- SHA-256 (hex) of the JSON of the rules last pushed; NULL before the
    -- first push.
    rules_sha256 TEXT,
    -- The agent's version as it last answered, and when (Unix ms).
    agent_version TEXT,
    seen_ms INTEGER
);
