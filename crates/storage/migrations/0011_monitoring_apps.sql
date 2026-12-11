-- Schema v11: apps and their components for the Monitoring section
-- (ADR-043, MON-IMPL-11). An app is a named group of components; a
-- component is one monitored thing (a container, a Compose project, a
-- systemd unit, a bare process, a web server site, later endpoints,
-- provider deployments and the like). Ids are TEXT like every other table.
--
-- `kind` and the names in `monitor_component_sources` are the stable names
-- of senvakara-monitor-core's ComponentKind and Source, checked by the app
-- and by crates/storage (COMPONENT_KINDS, COMPONENT_SOURCES), not by CHECK,
-- so a new kind needs no table rebuild. `locator` says where the component
-- is (unit name, container id, Compose project, `port:<n>` or
-- `comm:<name>`, `nginx:<server name>`); it is checked against a strict
-- character set by the app and never holds a command line, a secret or a
-- token.
CREATE TABLE monitor_apps (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

-- Deleting an app deletes its components. Deleting a host deletes the
-- components on that host (a unit name or a container id means nothing
-- without its host); the app and its other components stay.
CREATE TABLE monitor_components (
    id TEXT PRIMARY KEY,
    app_id TEXT NOT NULL REFERENCES monitor_apps(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    host_id TEXT REFERENCES hosts(id) ON DELETE CASCADE,
    locator TEXT NOT NULL,
    -- 1 once the user confirmed it (ADR-043: a scan only proposes).
    confirmed INTEGER NOT NULL DEFAULT 1 CHECK(confirmed IN (0,1)),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

-- What fills a component with data: `agentless`, `agent`, `hub`,
-- `provider`.
CREATE TABLE monitor_component_sources (
    component_id TEXT NOT NULL REFERENCES monitor_components(id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    PRIMARY KEY(component_id, source)
);

-- One component per thing per app. A NULL host would make UNIQUE pass
-- twice, hence the expression.
CREATE UNIQUE INDEX idx_monitor_components_thing
    ON monitor_components(app_id, kind, COALESCE(host_id, ''), locator);
-- The host view and "already added" of a scan.
CREATE INDEX idx_monitor_components_host ON monitor_components(host_id, kind, locator);
