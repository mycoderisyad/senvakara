//! Upload state of source maps (MON-IMPL-50): each project's upload
//! token digest and the chunks waiting for their assemble request.

use rusqlite::{params, OptionalExtension};

use super::{HubStore, Result};

/// How long an uploaded chunk waits for its assemble request.
const CHUNK_TTL_MS: i64 = 60 * 60 * 1000;
/// How long a failed assembly is remembered for the client's polls.
const ERROR_TTL_MS: i64 = 24 * 60 * 60 * 1000;

impl HubStore {
    /// Sets the project's upload token, replacing the one it had.
    pub(crate) fn set_upload_token(
        &self,
        project_id: i64,
        digest: &[u8; 32],
        now_ms: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO upload_tokens (project_id, digest, created_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT (project_id) DO UPDATE
             SET digest = excluded.digest, created_ms = excluded.created_ms",
            params![project_id, digest.as_slice(), now_ms],
        )?;
        Ok(())
    }

    /// Every project's token digest; a malformed row is skipped.
    pub(crate) fn upload_digests(&self) -> Result<Vec<(i64, [u8; 32])>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT project_id, digest FROM upload_tokens")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (project_id, digest) = row?;
            if let Ok(digest) = <[u8; 32]>::try_from(digest.as_slice()) {
                out.push((project_id, digest));
            }
        }
        Ok(out)
    }

    pub(crate) fn has_upload_token(&self, project_id: i64) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM upload_tokens WHERE project_id = ?1",
                [project_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Drops chunks past [`CHUNK_TTL_MS`] and failed bundles past a day.
    pub(crate) fn expire_uploads(&self, now_ms: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM upload_chunks WHERE received_ms < ?1",
            [now_ms.saturating_sub(CHUNK_TTL_MS)],
        )?;
        self.conn.execute(
            "DELETE FROM bundles WHERE state = 'error' AND created_ms < ?1",
            [now_ms.saturating_sub(ERROR_TTL_MS)],
        )?;
        Ok(())
    }

    /// Bytes of chunks waiting for assembly, all projects together.
    pub(crate) fn pending_chunk_bytes(&self) -> Result<u64> {
        let bytes: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(size), 0) FROM upload_chunks",
            [],
            |row| row.get(0),
        )?;
        Ok(bytes.max(0) as u64)
    }

    /// Stores a chunk; one already stored is kept as it is.
    pub(crate) fn put_chunk(
        &self,
        project_id: i64,
        checksum: &str,
        bytes: &[u8],
        now_ms: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO upload_chunks (project_id, checksum, received_ms, size, bytes)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (project_id, checksum) DO NOTHING",
            params![project_id, checksum, now_ms, bytes.len() as i64, bytes],
        )?;
        Ok(())
    }

    /// The size of a stored chunk, `None` when it is not stored.
    pub(crate) fn chunk_size(&self, project_id: i64, checksum: &str) -> Result<Option<u64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT size FROM upload_chunks WHERE project_id = ?1 AND checksum = ?2",
                params![project_id, checksum],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .map(|size| size.max(0) as u64))
    }

    /// Appends a stored chunk to `out`; false when it is not stored.
    pub(crate) fn append_chunk(
        &self,
        project_id: i64,
        checksum: &str,
        out: &mut Vec<u8>,
    ) -> Result<bool> {
        let bytes: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT bytes FROM upload_chunks WHERE project_id = ?1 AND checksum = ?2",
                params![project_id, checksum],
                |row| row.get(0),
            )
            .optional()?;
        Ok(bytes.map(|bytes| out.extend_from_slice(&bytes)).is_some())
    }

    pub(crate) fn drop_chunks(&self, project_id: i64, checksums: &[String]) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare_cached("DELETE FROM upload_chunks WHERE project_id = ?1 AND checksum = ?2")?;
        for checksum in checksums {
            stmt.execute(params![project_id, checksum])?;
        }
        Ok(())
    }
}
