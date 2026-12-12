-- Schema v12: provider connections of the Monitoring section (ADR-046,
-- MON-IMPL-23). A connection is a token the user pasted for Vercel,
-- Cloudflare or Supabase. The token itself is never here, nor a hash of it:
-- it lives in the OS credential store under a name the app derives from the
-- connection id (`monitor-connection-<id>`). GitHub keeps its own account
-- (github_accounts, ADR-032) and has no row here.
CREATE TABLE monitor_connections (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL CHECK(provider IN ('vercel','cloudflare','supabase')),
    name TEXT NOT NULL,
    -- The team id (Vercel), account id (Cloudflare) or project ref
    -- (Supabase) the token is meant for; NULL for the token's own account.
    scope TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    -- The last check of the token, by the user or by a call that found it
    -- refused. NULL until the first check.
    checked_at TEXT,
    outcome TEXT CHECK(outcome IN ('ok','connect_again','missing_permission','unreachable')),
    -- Words for the outcome (the permissions missing, why it could not be
    -- reached); never a token, a header or a response body.
    note TEXT
);

-- Which connection a provider component reads through. Removing the
-- connection removes the link, not the component: the component then says
-- that it needs a connection. Deleting the component removes the link.
CREATE TABLE monitor_component_connections (
    component_id TEXT PRIMARY KEY REFERENCES monitor_components(id) ON DELETE CASCADE,
    connection_id TEXT NOT NULL REFERENCES monitor_connections(id) ON DELETE CASCADE
);
CREATE INDEX idx_monitor_component_connections_connection
    ON monitor_component_connections(connection_id);
