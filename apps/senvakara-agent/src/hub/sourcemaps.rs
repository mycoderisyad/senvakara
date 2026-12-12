//! Source maps on the errors hub (MON-IMPL-50): upload tokens, chunks and
//! assembly of the bundles the bundler plugins upload, the bounded map
//! store, symbolication of accepted events, and the `hub.sourcemaps.*`
//! methods.
//!
//! Uploads come through the intake listener (`intake/upload.rs`) with the
//! project's upload token, a secret the hub keeps only as a SHA-256: the
//! DSN's public key sits in every browser bundle and must not be enough to
//! store maps. A bundle is assembled as soon as its last chunk is there,
//! within the assemble request, so the client sees `ok` or `error` at once.
//! Nothing of a refused bundle is stored, and a missing or broken map never
//! stops an event: its frames stay as sent.

mod archive;
mod lookup;

pub(crate) use lookup::MapCache;

use senvakara_monitor_core::envelope::Event;
use senvakara_monitor_core::protocol::{
    ErrorCode, ErrorReply, SourceMapsList, UploadToken, MAX_MAPS_PER_LIST,
};
use senvakara_monitor_core::sourcemap::upload::{
    assemble_step, new_upload_token, read_bundle_with, token_matches, verify_bundle,
    AssembleRequest, AssembleResponse, AssembleState, BundleArchive, BundleError, BundleMap, Chunk,
    UploadError, MAX_BUNDLE_SIZE,
};
use senvakara_monitor_core::sourcemap::{symbolicate_event, SymbolicatedEvent};

use self::archive::ZipBundle;
use self::lookup::ProjectMaps;
use super::store::{HubStoreError, NewBundle, NewMap};
use super::uptime::store_failed;
use super::{log, Hub};

/// Bytes of chunks waiting for assembly, all projects together: room for
/// two bundles at the cap.
const MAX_PENDING_CHUNKS: u64 = 2 * MAX_BUNDLE_SIZE as u64;
/// Bytes of a release or dist taken from a bundle's manifest, as the
/// assemble request allows.
const MAX_RELEASE: usize = 200;
const MAX_DIST: usize = 64;

/// Why chunks were not stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChunksRefused {
    /// Too many chunks wait for assembly already.
    Full,
    /// The store failed.
    Store,
}

/// A map read and checked, without its bytes: they are read again from
/// the zip while storing, so only one map is in memory at a time.
struct Checked {
    map: BundleMap,
    size: usize,
}

fn random_token() -> Result<(String, [u8; 32]), ErrorReply> {
    let mut bytes = [0u8; 32];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| ErrorReply::new(ErrorCode::Internal, "no random numbers"))?;
    Ok(new_upload_token(bytes))
}

fn answer(state: AssembleState, detail: Option<String>) -> AssembleResponse {
    AssembleResponse {
        state,
        missing_chunks: Vec::new(),
        detail,
    }
}

/// A release or dist from a manifest when it is plain text within `max`
/// bytes; anything else is ignored.
fn manifest_text(value: Option<&str>, max: usize) -> Option<&str> {
    value
        .filter(|text| !text.is_empty() && text.len() <= max && !text.chars().any(char::is_control))
}

impl Hub {
    /// A new upload token for the project, replacing its old one
    /// (`hub.sourcemaps.token`).
    pub(crate) fn issue_upload_token(&self, project_id: i64) -> Result<UploadToken, ErrorReply> {
        let (token, digest) = random_token()?;
        let store = self.store.lock().unwrap();
        store
            .project(project_id)
            .map_err(store_failed)?
            .ok_or_else(|| ErrorReply::new(ErrorCode::NotFound, "no such project"))?;
        store
            .set_upload_token(project_id, &digest, self.now_ms())
            .map_err(store_failed)?;
        Ok(UploadToken {
            project_id,
            upload_token: token,
        })
    }

    /// The project an upload token belongs to. Every stored digest is
    /// compared, in constant time each, whatever matched first.
    pub(crate) fn upload_project(&self, token: &str) -> Option<i64> {
        let digests = match self.store.lock().unwrap().upload_digests() {
            Ok(digests) => digests,
            Err(error) => {
                log(format_args!("cannot read the upload tokens: {error}"));
                return None;
            }
        };
        let mut found = None;
        for (project_id, digest) in &digests {
            if token_matches(token, digest) {
                found = Some(*project_id);
            }
        }
        found
    }

    /// The project's maps per release, and those of `release` when asked
    /// (`hub.sourcemaps.list`).
    pub(crate) fn source_maps(
        &self,
        project_id: i64,
        release: Option<&str>,
    ) -> Result<SourceMapsList, ErrorReply> {
        let store = self.store.lock().unwrap();
        store
            .project(project_id)
            .map_err(store_failed)?
            .ok_or_else(|| ErrorReply::new(ErrorCode::NotFound, "no such project"))?;
        let mut maps = match release {
            Some(release) => store
                .maps_of_release(project_id, release, MAX_MAPS_PER_LIST + 1)
                .map_err(store_failed)?,
            None => Vec::new(),
        };
        let truncated = maps.len() > MAX_MAPS_PER_LIST;
        maps.truncate(MAX_MAPS_PER_LIST);
        Ok(SourceMapsList {
            project_id,
            releases: store.release_maps(project_id).map_err(store_failed)?,
            maps,
            truncated,
            total_bytes: store.map_bytes().map_err(store_failed)?,
            cap_bytes: self.config.sourcemaps_cap_bytes,
            has_token: store.has_upload_token(project_id).map_err(store_failed)?,
            event_bytes: Some(store.event_bytes(project_id).map_err(store_failed)?),
        })
    }

    /// Deletes every map of one release (`hub.sourcemaps.delete`).
    pub(crate) fn delete_source_maps(
        &self,
        project_id: i64,
        release: &str,
    ) -> Result<SourceMapsList, ErrorReply> {
        let removed = self
            .store
            .lock()
            .unwrap()
            .delete_release_maps(project_id, release)
            .map_err(store_failed)?;
        if removed == 0 {
            return Err(ErrorReply::new(
                ErrorCode::NotFound,
                "no maps of that release in that project",
            ));
        }
        self.source_maps(project_id, None)
    }

    /// Stores uploaded chunks. Resending a chunk is safe.
    pub(crate) fn put_chunks(
        &self,
        project_id: i64,
        chunks: &[Chunk<'_>],
    ) -> Result<(), ChunksRefused> {
        let now_ms = self.now_ms();
        let store = self.store.lock().unwrap();
        let stored = (|| -> Result<bool, HubStoreError> {
            store.expire_uploads(now_ms)?;
            let incoming: u64 = chunks.iter().map(|chunk| chunk.bytes.len() as u64).sum();
            if store.pending_chunk_bytes()? + incoming > MAX_PENDING_CHUNKS {
                return Ok(false);
            }
            for chunk in chunks {
                store.put_chunk(project_id, &chunk.checksum, chunk.bytes, now_ms)?;
            }
            Ok(true)
        })();
        match stored {
            Ok(true) => Ok(()),
            Ok(false) => Err(ChunksRefused::Full),
            Err(error) => {
                log(format_args!("cannot store upload chunks: {error}"));
                Err(ChunksRefused::Store)
            }
        }
    }

    /// Answers an assemble request: the state of a known bundle, the chunks
    /// still missing, or, when every chunk is there, the bundle assembled
    /// and stored now (`ok`) or refused with its reason (`error`).
    pub(crate) fn assemble(&self, project_id: i64, request: &AssembleRequest) -> AssembleResponse {
        let now_ms = self.now_ms();
        let step = {
            let store = self.store.lock().unwrap();
            let known = store
                .expire_uploads(now_ms)
                .and_then(|()| store.bundle_status(project_id, &request.checksum));
            let known = match known {
                Ok(known) => known,
                Err(error) => {
                    log(format_args!("cannot read a bundle's state: {error}"));
                    let detail = "the hub store failed".to_owned();
                    return answer(AssembleState::Error, Some(detail));
                }
            };
            assemble_step(request, known.as_ref(), |chunk| {
                matches!(store.chunk_size(project_id, chunk), Ok(Some(_)))
            })
        };
        if step.state != AssembleState::Created {
            return step;
        }
        match self.assemble_now(project_id, request, now_ms) {
            Ok(()) => answer(AssembleState::Ok, None),
            Err(detail) => {
                let bundle = NewBundle {
                    project_id,
                    checksum: &request.checksum,
                    release: request.version.as_deref(),
                    dist: request.dist.as_deref(),
                    now_ms,
                };
                if let Err(error) = self
                    .store
                    .lock()
                    .unwrap()
                    .record_bundle_error(&bundle, &detail)
                {
                    log(format_args!("cannot record a failed bundle: {error}"));
                }
                answer(AssembleState::Error, Some(detail))
            }
        }
    }

    /// Puts the chunks together, checks the bundle and stores its maps;
    /// the chunks are dropped whatever the outcome. Fails with a sentence
    /// for the client.
    fn assemble_now(
        &self,
        project_id: i64,
        request: &AssembleRequest,
        now_ms: i64,
    ) -> Result<(), String> {
        let bytes = self.joined_chunks(project_id, &request.chunks);
        if let Err(error) = self
            .store
            .lock()
            .unwrap()
            .drop_chunks(project_id, &request.chunks)
        {
            log(format_args!("cannot drop assembled chunks: {error}"));
        }
        let bytes = bytes?;
        verify_bundle(&request.checksum, &[bytes.as_slice()]).map_err(|error| error.to_string())?;
        let mut zip = ZipBundle::open(&bytes).map_err(|error| error.to_string())?;
        let cap = self.config.sourcemaps_cap_bytes;
        let mut checked = Vec::new();
        let mut total: u64 = 0;
        let manifest = read_bundle_with(&mut zip, |mut map| {
            let size = map.bytes.len();
            total += size as u64;
            if total > cap {
                return Err(BundleError::TooLarge);
            }
            map.bytes = Vec::new();
            checked.push(Checked { map, size });
            Ok(())
        })
        .map_err(|error| match error {
            BundleError::TooLarge if total > cap => {
                "the bundle's maps are larger than the hub keeps (sourcemaps_cap_mb)".to_owned()
            }
            error => error.to_string(),
        })?;
        let release = request
            .version
            .as_deref()
            .or(manifest_text(manifest.release.as_deref(), MAX_RELEASE));
        let dist = match request.version {
            Some(_) => request.dist.as_deref(),
            None => manifest_text(manifest.dist.as_deref(), MAX_DIST),
        };
        let bundle = NewBundle {
            project_id,
            checksum: &request.checksum,
            release,
            dist: release.and(dist),
            now_ms,
        };
        let maps = checked.iter().map(|checked| {
            let body = zip
                .read(&checked.map.path, checked.size)
                .map_err(|error| error.to_string())?;
            if body.len() != checked.size {
                return Err(BundleError::SizeMismatch.to_string());
            }
            Ok(NewMap {
                debug_id: checked.map.debug_id.map(|id| id.to_string()),
                url: &checked.map.url,
                minified: &checked.map.minified,
                body,
            })
        });
        let store = self.store.lock().unwrap();
        let bundle_id = store.store_bundle(&bundle, maps).map_err(|error| {
            log(format_args!("cannot store a bundle: {error}"));
            "the hub could not store the bundle".to_owned()
        })?;
        match store.evict_maps(cap, bundle_id) {
            Ok(0) => {}
            Ok(evicted) => log(format_args!(
                "source map cap reached: {evicted} older bundles deleted"
            )),
            Err(error) => log(format_args!("cannot evict source maps: {error}")),
        }
        Ok(())
    }

    /// The chunks in request order, one after the other, sizes checked
    /// before any is read.
    fn joined_chunks(&self, project_id: i64, chunks: &[String]) -> Result<Vec<u8>, String> {
        let missing = || "a chunk of the bundle is no longer stored".to_owned();
        let too_large = || UploadError::BundleTooLarge.to_string();
        let store = self.store.lock().unwrap();
        let mut total: u64 = 0;
        for chunk in chunks {
            let size = store
                .chunk_size(project_id, chunk)
                .map_err(|_| missing())?
                .ok_or_else(missing)?;
            total = total.saturating_add(size);
            if total > MAX_BUNDLE_SIZE as u64 {
                return Err(too_large());
            }
        }
        let mut bytes = Vec::with_capacity(usize::try_from(total).unwrap_or_default());
        for chunk in chunks {
            if !store
                .append_chunk(project_id, chunk, &mut bytes)
                .map_err(|_| missing())?
            {
                return Err(missing());
            }
        }
        Ok(bytes)
    }

    /// Symbolicates an accepted event of `project_id` with the project's
    /// maps; `None` when the project has none, so events of projects
    /// without maps cost one query.
    pub(crate) fn symbolicate(&self, project_id: i64, event: &Event) -> Option<SymbolicatedEvent> {
        match self.store.lock().unwrap().has_maps(project_id) {
            Ok(true) => {}
            Ok(false) => return None,
            Err(error) => {
                log(format_args!("cannot look for source maps: {error}"));
                return None;
            }
        }
        let mut maps = ProjectMaps {
            hub: self,
            project_id,
            release: event.release.as_deref(),
            dist: event.dist.as_deref().unwrap_or_default(),
            parsed: 0,
        };
        Some(symbolicate_event(event, &mut maps))
    }
}

#[cfg(test)]
pub(crate) mod tests;
