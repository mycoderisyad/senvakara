//! Source maps (MON-IMPL-50): assembled bundles and their maps, the
//! lookups of symbolication, and eviction by oldest release. Tokens and
//! pending chunks are in `uploads.rs`.

use rusqlite::{params, OptionalExtension};
use senvakara_monitor_core::protocol::{ReleaseMaps, SourceMapRow};
use senvakara_monitor_core::sourcemap::upload::BundleStatus;

use super::{HubStore, HubStoreError, Result};

/// Minified file URLs listed per map in `hub.sourcemaps.list`.
const FILES_PER_ROW: i64 = 16;

/// A bundle about to be stored.
pub(crate) struct NewBundle<'a> {
    pub(crate) project_id: i64,
    pub(crate) checksum: &'a str,
    pub(crate) release: Option<&'a str>,
    pub(crate) dist: Option<&'a str>,
    pub(crate) now_ms: i64,
}

/// One map of a bundle about to be stored.
pub(crate) struct NewMap<'a> {
    pub(crate) debug_id: Option<String>,
    pub(crate) url: &'a str,
    pub(crate) minified: &'a [String],
    pub(crate) body: Vec<u8>,
}

impl HubStore {
    /// What the hub knows of a bundle checksum.
    pub(crate) fn bundle_status(
        &self,
        project_id: i64,
        checksum: &str,
    ) -> Result<Option<BundleStatus>> {
        let row: Option<(String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT state, detail FROM bundles WHERE project_id = ?1 AND checksum = ?2",
                params![project_id, checksum],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(row.map(|(state, detail)| match state.as_str() {
            "ok" => BundleStatus::Ok,
            _ => BundleStatus::Error(detail.unwrap_or_default()),
        }))
    }

    /// Remembers a failed assembly, replacing what was known of it.
    pub(crate) fn record_bundle_error(&self, bundle: &NewBundle<'_>, detail: &str) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM bundles WHERE project_id = ?1 AND checksum = ?2",
            params![bundle.project_id, bundle.checksum],
        )?;
        tx.execute(
            "INSERT INTO bundles (project_id, checksum, release, dist, state, detail, created_ms)
             VALUES (?1, ?2, ?3, ?4, 'error', ?5, ?6)",
            params![
                bundle.project_id,
                bundle.checksum,
                bundle.release,
                bundle.dist,
                detail,
                bundle.now_ms
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Stores an assembled bundle with its maps in one transaction; returns
    /// the bundle's id. A map that fails to arrive (`Err` of `maps`, a
    /// redacted reason) rolls everything back and is returned as
    /// [`HubStoreError::Bad`].
    pub(crate) fn store_bundle<'a>(
        &self,
        bundle: &NewBundle<'_>,
        maps: impl Iterator<Item = std::result::Result<NewMap<'a>, String>>,
    ) -> Result<i64> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM bundles WHERE project_id = ?1 AND checksum = ?2",
            params![bundle.project_id, bundle.checksum],
        )?;
        tx.execute(
            "INSERT INTO bundles (project_id, checksum, release, dist, state, created_ms)
             VALUES (?1, ?2, ?3, ?4, 'ok', ?5)",
            params![
                bundle.project_id,
                bundle.checksum,
                bundle.release,
                bundle.dist,
                bundle.now_ms
            ],
        )?;
        let bundle_id = tx.last_insert_rowid();
        for map in maps {
            let map = map.map_err(HubStoreError::Bad)?;
            tx.execute(
                "INSERT INTO source_maps
                 (bundle_id, project_id, debug_id, release, dist, url, size, created_ms, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    bundle_id,
                    bundle.project_id,
                    map.debug_id,
                    bundle.release,
                    bundle.dist,
                    map.url,
                    map.body.len() as i64,
                    bundle.now_ms,
                    map.body
                ],
            )?;
            let map_id = tx.last_insert_rowid();
            // The fallback needs a release; without one only the debug id
            // finds the map.
            if let Some(release) = bundle.release {
                for url in map.minified {
                    tx.execute(
                        "INSERT OR IGNORE INTO source_map_files
                         (map_id, project_id, release, dist, url) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![
                            map_id,
                            bundle.project_id,
                            release,
                            bundle.dist.unwrap_or_default(),
                            url
                        ],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(bundle_id)
    }

    /// Bytes of every stored map, all projects together.
    pub(crate) fn map_bytes(&self) -> Result<u64> {
        let bytes: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(size), 0) FROM source_maps",
            [],
            |row| row.get(0),
        )?;
        Ok(bytes.max(0) as u64)
    }

    /// Deletes the oldest release, all projects together, until the maps
    /// fit in `cap` bytes; returns the bundles deleted. A release is ranked
    /// by its newest upload; each upload without a release ranks alone.
    /// Bundle `keep` is never deleted.
    pub(crate) fn evict_maps(&self, cap: u64, keep: i64) -> Result<u32> {
        let mut deleted = 0;
        while self.map_bytes()? > cap {
            let oldest: Option<(i64, Option<String>, i64)> = self
                .conn
                .query_row(
                    "SELECT project_id, release, MIN(id) FROM bundles
                     WHERE state = 'ok' AND id != ?1
                     GROUP BY project_id, CASE WHEN release IS NULL
                         THEN 'b' || id ELSE 'r' || release END
                     ORDER BY MAX(created_ms), MAX(id) LIMIT 1",
                    [keep],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((project_id, release, first)) = oldest else {
                break;
            };
            let removed = match release {
                Some(release) => self.conn.execute(
                    "DELETE FROM bundles WHERE state = 'ok' AND id != ?1
                     AND project_id = ?2 AND release = ?3",
                    params![keep, project_id, release],
                )?,
                None => self
                    .conn
                    .execute("DELETE FROM bundles WHERE id = ?1", [first])?,
            };
            if removed == 0 {
                break;
            }
            deleted += removed as u32;
        }
        Ok(deleted)
    }

    /// Whether the project has any stored map.
    pub(crate) fn has_maps(&self, project_id: i64) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM source_maps WHERE project_id = ?1 LIMIT 1",
                [project_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// The newest map of the project with debug id `debug_id` (lowercase
    /// hyphenated): its row id.
    pub(crate) fn map_by_debug_id(&self, project_id: i64, debug_id: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM source_maps WHERE project_id = ?1 AND debug_id = ?2
                 ORDER BY id DESC LIMIT 1",
                params![project_id, debug_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The newest map of the project's `release` and `dist` (`""` for
    /// none) for the first of `urls` that has one: its row id.
    pub(crate) fn map_by_file(
        &self,
        project_id: i64,
        release: &str,
        dist: &str,
        urls: &[String],
    ) -> Result<Option<i64>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT map_id FROM source_map_files
             WHERE project_id = ?1 AND release = ?2 AND dist = ?3 AND url = ?4
             ORDER BY map_id DESC LIMIT 1",
        )?;
        for url in urls {
            let found: Option<i64> = stmt
                .query_row(params![project_id, release, dist, url], |row| row.get(0))
                .optional()?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    /// The bytes of map `id`, `None` when it is gone.
    pub(crate) fn map_body(&self, id: i64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row("SELECT body FROM source_maps WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?)
    }

    /// The project's maps per release, newest upload first.
    pub(crate) fn release_maps(&self, project_id: i64) -> Result<Vec<ReleaseMaps>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT COALESCE(b.release, ''), COUNT(DISTINCT b.id), COUNT(m.id),
                    COALESCE(SUM(m.size), 0), MAX(b.created_ms)
             FROM bundles b LEFT JOIN source_maps m ON m.bundle_id = b.id
             WHERE b.project_id = ?1 AND b.state = 'ok'
             GROUP BY COALESCE(b.release, '')
             ORDER BY MAX(b.created_ms) DESC, MAX(b.id) DESC",
        )?;
        let rows = stmt.query_map([project_id], |row| {
            Ok(ReleaseMaps {
                release: row.get(0)?,
                bundles: row.get::<_, i64>(1)?.clamp(0, u32::MAX.into()) as u32,
                maps: row.get::<_, i64>(2)?.clamp(0, u32::MAX.into()) as u32,
                bytes: row.get::<_, i64>(3)?.max(0) as u64,
                last_upload_ms: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Up to `limit` maps of the project's `release` (`""` for none),
    /// newest first.
    pub(crate) fn maps_of_release(
        &self,
        project_id: i64,
        release: &str,
        limit: usize,
    ) -> Result<Vec<SourceMapRow>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, bundle_id, debug_id, release, dist, url, size, created_ms
             FROM source_maps WHERE project_id = ?1 AND COALESCE(release, '') = ?2
             ORDER BY id DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![project_id, release, limit as i64], |row| {
            Ok(SourceMapRow {
                id: row.get(0)?,
                bundle_id: row.get(1)?,
                debug_id: row.get(2)?,
                release: row.get(3)?,
                dist: row.get(4)?,
                url: row.get(5)?,
                files: Vec::new(),
                size: row.get::<_, i64>(6)?.max(0) as u64,
                uploaded_ms: row.get(7)?,
            })
        })?;
        let mut maps = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut files = self.conn.prepare_cached(
            "SELECT url FROM source_map_files WHERE map_id = ?1 ORDER BY url LIMIT ?2",
        )?;
        for map in &mut maps {
            let urls = files.query_map(params![map.id, FILES_PER_ROW], |row| row.get(0))?;
            map.files = urls.collect::<rusqlite::Result<_>>()?;
        }
        Ok(maps)
    }

    /// Deletes every map of the project's `release` (`""` for none);
    /// returns the bundles deleted.
    pub(crate) fn delete_release_maps(&self, project_id: i64, release: &str) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM bundles WHERE project_id = ?1 AND state = 'ok'
             AND COALESCE(release, '') = ?2",
            params![project_id, release],
        )?)
    }
}
