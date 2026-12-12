//! Maps for symbolication: found in `hub.db` by debug id, or by the event's
//! release, dist and the frame's file, and kept parsed in a small cache so
//! a burst of events from one build parses its map once.

use std::collections::VecDeque;
use std::sync::Arc;

use senvakara_monitor_core::sourcemap::upload::split_origin;
use senvakara_monitor_core::sourcemap::{DebugId, MapStore, SourceMap, SourceMapError};

use super::super::store::HubStoreError;
use super::super::{log, Hub};

/// Parsed maps kept, and the bytes of their sources together.
const CACHED_MAPS: usize = 8;
const CACHED_BYTES: usize = 64 * 1024 * 1024;
/// Maps one event may read and parse past the cache. An event names up to
/// 100 images and 100 files, each map up to 32 MiB; more maps than the
/// cache holds would only push each other out. Frames past this keep
/// their raw location.
const PARSES_PER_EVENT: usize = CACHED_MAPS;

/// Recently used parsed maps by row id, the most recent first. Row ids are
/// never reused, so a deleted map is simply never asked for again.
#[derive(Default)]
pub(crate) struct MapCache {
    entries: VecDeque<(i64, usize, Arc<SourceMap>)>,
}

impl MapCache {
    fn get(&mut self, id: i64) -> Option<Arc<SourceMap>> {
        let at = self.entries.iter().position(|(found, _, _)| *found == id)?;
        let entry = self.entries.remove(at)?;
        let map = entry.2.clone();
        self.entries.push_front(entry);
        Some(map)
    }

    fn put(&mut self, id: i64, bytes: usize, map: Arc<SourceMap>) {
        if bytes > CACHED_BYTES {
            return;
        }
        self.entries.push_front((id, bytes, map));
        let mut total = 0;
        let mut keep = 0;
        for (_, size, _) in &self.entries {
            if keep == CACHED_MAPS || total + size > CACHED_BYTES {
                break;
            }
            total += size;
            keep += 1;
        }
        self.entries.truncate(keep);
    }
}

/// The maps of one project, for one event.
pub(crate) struct ProjectMaps<'a> {
    pub(crate) hub: &'a Hub,
    pub(crate) project_id: i64,
    /// The event's release; without one only debug ids find maps.
    pub(crate) release: Option<&'a str>,
    /// The event's dist, `""` for none.
    pub(crate) dist: &'a str,
    /// Maps read and parsed for this event, at most
    /// [`PARSES_PER_EVENT`].
    pub(crate) parsed: usize,
}

impl ProjectMaps<'_> {
    /// The parsed map of row `found`. A store failure counts as no map, so
    /// the event is stored with its raw frames; so does a map past
    /// [`PARSES_PER_EVENT`] that is not cached.
    fn load(&mut self, found: Result<Option<i64>, HubStoreError>) -> Fetched {
        let id = match found {
            Ok(Some(id)) => id,
            Ok(None) => return Ok(None),
            Err(error) => {
                log(format_args!("cannot look up a source map: {error}"));
                return Ok(None);
            }
        };
        if let Some(map) = self.hub.map_cache.lock().unwrap().get(id) {
            return Ok(Some(map));
        }
        if self.parsed >= PARSES_PER_EVENT {
            return Ok(None);
        }
        // Counted before the read: a map that fails to parse cost as much.
        self.parsed += 1;
        let body = match self.hub.store.lock().unwrap().map_body(id) {
            Ok(Some(body)) => body,
            Ok(None) => return Ok(None),
            Err(error) => {
                log(format_args!("cannot read source map {id}: {error}"));
                return Ok(None);
            }
        };
        let map = Arc::new(SourceMap::parse(&body)?);
        self.hub
            .map_cache
            .lock()
            .unwrap()
            .put(id, body.len(), map.clone());
        Ok(Some(map))
    }
}

type Fetched = Result<Option<Arc<SourceMap>>, SourceMapError>;

impl MapStore for ProjectMaps<'_> {
    fn source_map(&mut self, id: &DebugId) -> Fetched {
        let found = self
            .hub
            .store
            .lock()
            .unwrap()
            .map_by_debug_id(self.project_id, &id.to_string());
        self.load(found)
    }

    fn source_map_for_file(&mut self, path: &str) -> Fetched {
        let Some(release) = self.release else {
            return Ok(None);
        };
        let found = self.hub.store.lock().unwrap().map_by_file(
            self.project_id,
            release,
            self.dist,
            &file_urls(path),
        );
        self.load(found)
    }
}

/// The URLs a bundle may name a frame's file by, best first: the path as
/// sent, without its query, then its path after `~`, which stands for any
/// scheme and host.
pub(crate) fn file_urls(path: &str) -> Vec<String> {
    let mut urls = vec![path.to_owned()];
    let bare = path.split(['?', '#']).next().unwrap_or_default();
    if bare != path {
        urls.push(bare.to_owned());
    }
    let (origin, rest) = split_origin(bare);
    if origin != "~" && rest.starts_with('/') {
        urls.push(format!("~{rest}"));
    }
    urls
}
