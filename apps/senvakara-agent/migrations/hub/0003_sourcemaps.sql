-- Hub store, schema 3: source maps (MON-IMPL-50). Times are Unix
-- milliseconds.

-- The upload token of each project: only its SHA-256, never the token.
CREATE TABLE upload_tokens (
    project_id INTEGER PRIMARY KEY REFERENCES projects (id) ON DELETE CASCADE,
    digest BLOB NOT NULL,
    created_ms INTEGER NOT NULL
);

-- Chunks uploaded for a bundle not yet assembled, by SHA-1 (lowercase hex)
-- and project. Removed once assembled, and after an hour.
CREATE TABLE upload_chunks (
    project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    checksum TEXT NOT NULL,
    received_ms INTEGER NOT NULL,
    size INTEGER NOT NULL,
    bytes BLOB NOT NULL,
    PRIMARY KEY (project_id, checksum)
) WITHOUT ROWID;

-- Assembled bundles by SHA-1 and project: state is 'ok' or 'error' (with
-- detail), what the assemble endpoint answers when asked again. An error
-- row has no maps and goes after a day. release and dist are the request's
-- version and dist, else the manifest's.
CREATE TABLE bundles (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    checksum TEXT NOT NULL,
    release TEXT,
    dist TEXT,
    state TEXT NOT NULL,
    detail TEXT,
    created_ms INTEGER NOT NULL,
    UNIQUE (project_id, checksum)
);

-- Source maps of assembled bundles, as uploaded (at most 32 MiB each). A
-- map without a debug id is found by release, dist and file URL only.
-- release and dist repeat the bundle's. Past sourcemaps_cap_mb, all maps
-- together, the oldest release goes first.
CREATE TABLE source_maps (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    bundle_id INTEGER NOT NULL REFERENCES bundles (id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL,
    debug_id TEXT,
    release TEXT,
    dist TEXT,
    url TEXT NOT NULL,
    size INTEGER NOT NULL,
    created_ms INTEGER NOT NULL,
    body BLOB NOT NULL
);
CREATE INDEX source_maps_by_debug_id ON source_maps (project_id, debug_id);
CREATE INDEX source_maps_by_bundle ON source_maps (bundle_id);

-- The minified files each map is for, by URL as the bundle names it (a
-- full URL or a `~/` path), for the release fallback.
CREATE TABLE source_map_files (
    map_id INTEGER NOT NULL REFERENCES source_maps (id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL,
    release TEXT NOT NULL,
    dist TEXT NOT NULL,
    url TEXT NOT NULL,
    PRIMARY KEY (project_id, release, dist, url, map_id)
) WITHOUT ROWID;
CREATE INDEX source_map_files_by_map ON source_map_files (map_id);
