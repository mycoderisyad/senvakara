//! Params and answers of the source map methods of the hub (MON-IMPL-50,
//! `docs/API.md` §13).
//!
//! A build uploads maps to the intake listener with the bundler plugins and
//! the project's upload token; the desktop issues the token and lists and
//! deletes what is stored here. Map URLs and release names come from the
//! uploading build: plain text, never markup, never a path.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::protocol::{Redacted, WriteAuth};

/// Most maps one `hub.sourcemaps.list` names.
pub const MAX_MAPS_PER_LIST: usize = 500;

/// Params of `hub.sourcemaps.token`: a new upload token for the project,
/// replacing the one it had.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadTokenNew {
    pub auth: WriteAuth,
    pub project_id: i64,
}

/// Answer to `hub.sourcemaps.token`. The token is shown once: the hub
/// keeps only its SHA-256. The build sets it as the plugin's `authToken`,
/// the hub's public address as its `url`, and any organization and
/// project names: the token alone decides the project. Its `Debug` never
/// prints the token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadToken {
    pub project_id: i64,
    pub upload_token: String,
}

impl fmt::Debug for UploadToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UploadToken")
            .field("project_id", &self.project_id)
            .field("upload_token", &Redacted)
            .finish()
    }
}

/// Params of `hub.sourcemaps.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceMapsQuery {
    pub project_id: i64,
    /// Also list the maps of this release; `""` for maps uploaded without
    /// one. Only the per-release totals when absent.
    #[serde(default)]
    pub release: Option<String>,
}

/// Answer to `hub.sourcemaps.list` and `hub.sourcemaps.delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceMapsList {
    pub project_id: i64,
    /// Per release, newest upload first.
    pub releases: Vec<ReleaseMaps>,
    /// The maps of the release asked for, newest first, at most
    /// [`MAX_MAPS_PER_LIST`].
    pub maps: Vec<SourceMapRow>,
    /// Whether `maps` was cut at [`MAX_MAPS_PER_LIST`].
    pub truncated: bool,
    /// Bytes of every stored map of the hub, all projects together.
    pub total_bytes: u64,
    /// The hub's cap on `total_bytes` (`sourcemaps_cap_mb`); past it the
    /// oldest release goes first.
    pub cap_bytes: u64,
    /// Whether the project has an upload token.
    pub has_token: bool,
    /// Bytes the project's stored events take, as its quota
    /// (`errors_project_quota_mb`) counts them. Absent from a hub older
    /// than this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_bytes: Option<u64>,
}

/// The maps of one release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseMaps {
    /// `""` for maps uploaded without a release.
    pub release: String,
    /// Assembled uploads.
    pub bundles: u32,
    pub maps: u32,
    pub bytes: u64,
    pub last_upload_ms: i64,
}

/// One stored map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceMapRow {
    pub id: i64,
    pub bundle_id: i64,
    /// Lowercase hyphenated UUID; absent for a map found only by release
    /// and file.
    pub debug_id: Option<String>,
    pub release: Option<String>,
    pub dist: Option<String>,
    /// The map's URL in the bundle, such as `~/_next/static/chunks/a.js.map`.
    pub url: String,
    /// Minified files that name this map, at most 16.
    pub files: Vec<String>,
    pub size: u64,
    pub uploaded_ms: i64,
}

/// Params of `hub.sourcemaps.delete`: every map of one release of the
/// project; `""` for the maps uploaded without a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceMapsDelete {
    pub auth: WriteAuth,
    pub project_id: i64,
    pub release: String,
}
