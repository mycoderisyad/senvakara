-- Schema v8: GitHub accounts the app signed in to through the GitHub App
-- device flow (ADR-032, point 2). The app uses one account today; the table
-- is keyed by GitHub's user id so more can come later. Tokens never live
-- here: `access_ref` and `refresh_ref` are opaque keys into the OS
-- credential store (ADR-009, SECURITY §5). Expiries are UNIX seconds.
CREATE TABLE github_accounts (
    id TEXT PRIMARY KEY,
    login TEXT NOT NULL,
    user_id INTEGER NOT NULL UNIQUE,
    access_ref TEXT NOT NULL,
    refresh_ref TEXT,
    expires_at INTEGER,
    refresh_expires_at INTEGER,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
