-- Schema v17: which host is the monitoring hub of this installation
-- (MON-IMPL-45, 47, 49, 50; MONITORING.md §5.2, §8). At most one row:
-- the hub host, when it was chosen, the public address its intake is
-- published at (to write DSNs and heartbeat URLs) and the settings the
-- hub was last set up with (the `monitoring.hub` module's parameters as
-- JSON). Nothing secret: the hub's write secret is the agent's per-host
-- secret in the OS credential store; DSN keys are public; heartbeat and
-- upload tokens are shown once and never stored.
CREATE TABLE monitor_hub (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    chosen_ms INTEGER NOT NULL,
    public_url TEXT,
    options_json TEXT
);

-- Which web endpoint component an uptime check of the hub stands for, so
-- the endpoint's rules and the All apps view read the check's state. A
-- check is linked to at most one component; a component may have several
-- checks (an HTTP check and a certificate check). The links go with the
-- hub and with the component.
CREATE TABLE monitor_hub_checks (
    check_id TEXT PRIMARY KEY,
    hub_id INTEGER NOT NULL DEFAULT 1 REFERENCES monitor_hub(id) ON DELETE CASCADE,
    component_id TEXT NOT NULL REFERENCES monitor_components(id) ON DELETE CASCADE
);
