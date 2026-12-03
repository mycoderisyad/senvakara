-- Schema v9: Workflows run engine v2 (plan WF-PROD, ADR-035, ADR-036). A run
-- records how it was started (mode, parent run) and the graph it ran (ids and
-- references only, never secret values) with its hash; a step records the
-- attempt, why it failed, how long it took and which script ran. Step outputs
-- and host facts are small non-secret key/value data.
ALTER TABLE workflow_runs ADD COLUMN mode TEXT NOT NULL DEFAULT 'full'; -- full|dry_run|node|from_here|retry|action
-- A column added with REFERENCES must default to NULL while foreign keys are on.
ALTER TABLE workflow_runs ADD COLUMN parent_run_id TEXT REFERENCES workflow_runs(id) ON DELETE SET NULL;
ALTER TABLE workflow_runs ADD COLUMN graph_snapshot_json TEXT;
ALTER TABLE workflow_runs ADD COLUMN graph_sha256 TEXT;

-- Number of the last attempt; the row is the step's final state.
ALTER TABLE workflow_steps ADD COLUMN attempt INTEGER NOT NULL DEFAULT 1;
ALTER TABLE workflow_steps ADD COLUMN failure_kind TEXT;
ALTER TABLE workflow_steps ADD COLUMN duration_ms INTEGER;
ALTER TABLE workflow_steps ADD COLUMN host_id TEXT;
ALTER TABLE workflow_steps ADD COLUMN module_version INTEGER;
ALTER TABLE workflow_steps ADD COLUMN script_variant TEXT; -- base|apt|dnf
ALTER TABLE workflow_steps ADD COLUMN script_source TEXT; -- bundled|override
ALTER TABLE workflow_steps ADD COLUMN script_sha256 TEXT;

CREATE TABLE workflow_step_outputs (
    run_id TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (run_id, node_id, key)
);

CREATE TABLE host_facts (
    host_id TEXT PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE,
    probed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    machine_id_sha256 TEXT,
    facts_json TEXT NOT NULL
);

CREATE INDEX idx_workflow_steps_node ON workflow_steps(node_id, finished_at);
