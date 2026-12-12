-- Schema v16: log and access-log files the user named for a component
-- (MON-IMPL-17, 19, 40), so the Logs and Access tabs need not send them
-- with every call. `kind` is `log` (read as a log source) or `access`
-- (read as an nginx or Caddy access log, and searched as a log too). The
-- path is checked by crates/app with the log readers' own validators
-- before it is stored; crates/storage checks its length and characters.
CREATE TABLE monitor_named_files (
    component_id TEXT NOT NULL REFERENCES monitor_components(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('log','access')),
    path TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    PRIMARY KEY(component_id, kind, path)
);
