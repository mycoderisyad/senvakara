//! `POST .../artifactbundle/assemble/`: the request, the states and the pure
//! step that decides the answer.
//!
//! Documented (Sentry API reference, "Assemble an Artifact Bundle", read on
//! 2026-12-11): the request fields `projects` (ids or slugs), `checksum` (SHA-1 of the whole bundle),
//! `chunks` (SHA-1 of each chunk, in order; empty to poll), `version` and
//! `dist` (which requires `version`); missing chunks are uploaded and the
//! request sent again; resending is safe; polling ends at `ok` or `error`.
//! Not documented, written from the known shape of the answer: the states
//! `not_found`, `created` and `assembling`, and the `missingChunks` and
//! `detail` fields.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::super::capped::CappedVec;
use super::{
    sha1_hex, sha1_of, UploadError, MAX_ASSEMBLE_BODY, MAX_ASSEMBLE_CHUNKS, MAX_BUNDLE_SIZE,
    MAX_PROJECTS,
};

/// Bytes of a project slug.
const MAX_PROJECT: usize = 64;
/// Bytes of a release (`version`).
const MAX_VERSION: usize = 200;
/// Bytes of a `dist`.
const MAX_DIST: usize = 64;
/// Bytes of the `detail` of an error answer.
const MAX_DETAIL: usize = 256;

#[derive(Deserialize)]
struct RawRequest {
    checksum: String,
    chunks: CappedVec<String, MAX_ASSEMBLE_CHUNKS>,
    projects: CappedVec<String, MAX_PROJECTS>,
    version: Option<String>,
    dist: Option<String>,
}

/// A checked assemble request; checksums in lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembleRequest {
    /// SHA-1 of the whole bundle.
    pub checksum: String,
    /// SHA-1 of each chunk, in bundle order; empty when the client polls.
    pub chunks: Vec<String>,
    /// Project ids or slugs, at least one. The hub checks their shape
    /// only: its upload token decides the project.
    pub projects: Vec<String>,
    /// The release the bundle belongs to, if any.
    pub version: Option<String>,
    /// The release's distribution, if any; only with `version`.
    pub dist: Option<String>,
}

/// Reads an assemble request body.
///
/// Fails with [`UploadError::TooLarge`] over [`MAX_ASSEMBLE_BODY`], and
/// with [`UploadError::BadAssembleRequest`] when it is not the JSON object
/// above, a checksum is not 40 hex digits, there are more than
/// [`MAX_ASSEMBLE_CHUNKS`] chunks or [`MAX_PROJECTS`] projects or none, a
/// project is not a slug of 1 to 64 bytes, `version` is over 200 bytes,
/// `dist` over 64, a text holds a control character, or `dist` comes
/// without `version`.
pub fn parse_assemble_request(body: &[u8]) -> Result<AssembleRequest, UploadError> {
    if body.len() > MAX_ASSEMBLE_BODY {
        return Err(UploadError::TooLarge);
    }
    let bad = UploadError::BadAssembleRequest;
    // Over a cap or of the wrong shape, the request is refused the same way.
    let raw: RawRequest = serde_json::from_slice(body).map_err(|_| bad)?;
    let checksum = sha1_hex(&raw.checksum).ok_or(bad)?;
    let chunks = raw
        .chunks
        .0
        .iter()
        .map(|chunk| sha1_hex(chunk).ok_or(bad))
        .collect::<Result<Vec<_>, _>>()?;
    let slug = |text: &String| {
        (1..=MAX_PROJECT).contains(&text.len())
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    if raw.projects.0.is_empty() || !raw.projects.0.iter().all(slug) {
        return Err(bad);
    }
    let text = |value: Option<String>, max: usize| -> Result<Option<String>, UploadError> {
        match value.filter(|value| !value.is_empty()) {
            Some(value) if value.len() > max || value.chars().any(char::is_control) => Err(bad),
            other => Ok(other),
        }
    };
    let version = text(raw.version, MAX_VERSION)?;
    let dist = text(raw.dist, MAX_DIST)?;
    if dist.is_some() && version.is_none() {
        return Err(bad);
    }
    Ok(AssembleRequest {
        checksum,
        chunks,
        projects: raw.projects.0,
        version,
        dist,
    })
}

/// The state of a bundle in an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssembleState {
    /// Unknown bundle, or chunks are missing (listed in the answer).
    NotFound,
    /// Every chunk is stored; assembly starts now.
    Created,
    /// Assembly is running.
    Assembling,
    /// Assembled and stored.
    Ok,
    /// Assembly failed; `detail` says why.
    Error,
}

/// What the hub knows of a bundle checksum, kept by the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleStatus {
    /// Assembly is running.
    Assembling,
    /// Assembled and stored.
    Ok,
    /// Assembly failed, with a plain-text reason for the client.
    Error(String),
}

/// The answer body, serialised with camelCase keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssembleResponse {
    /// The state.
    pub state: AssembleState,
    /// Chunks still to upload, each once, in request order.
    pub missing_chunks: Vec<String>,
    /// Why assembly failed.
    pub detail: Option<String>,
}

impl AssembleResponse {
    fn new(state: AssembleState) -> Self {
        Self {
            state,
            missing_chunks: Vec::new(),
            detail: None,
        }
    }

    /// The JSON body of the answer.
    pub fn to_json(&self) -> String {
        // A struct of strings and lists always serialises.
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// The answer to `request`, given what the hub knows of its checksum and
/// which chunks it has stored. Pure: the caller stores, assembles and keeps
/// the status. Resending a request is safe: a bundle that is assembling or
/// stored answers with that state and starts nothing.
///
/// - known `Ok` or `Assembling`: that state;
/// - known `Error` and a poll (no chunks): `error` with its detail;
/// - unknown and a poll: `not_found` with no missing chunks;
/// - otherwise, each listed chunk not stored is missing: `not_found` with
///   them, or `created` when none is (the caller then assembles; after an
///   error this retries).
pub fn assemble_step(
    request: &AssembleRequest,
    known: Option<&BundleStatus>,
    is_stored: impl Fn(&str) -> bool,
) -> AssembleResponse {
    match known {
        Some(BundleStatus::Ok) => return AssembleResponse::new(AssembleState::Ok),
        Some(BundleStatus::Assembling) => return AssembleResponse::new(AssembleState::Assembling),
        Some(BundleStatus::Error(detail)) if request.chunks.is_empty() => {
            let mut answer = AssembleResponse::new(AssembleState::Error);
            answer.detail = Some(cut(detail));
            return answer;
        }
        _ if request.chunks.is_empty() => return AssembleResponse::new(AssembleState::NotFound),
        _ => {}
    }
    let mut seen = HashSet::new();
    let missing: Vec<String> = request
        .chunks
        .iter()
        .filter(|chunk| seen.insert(chunk.as_str()) && !is_stored(chunk))
        .cloned()
        .collect();
    if missing.is_empty() {
        AssembleResponse::new(AssembleState::Created)
    } else {
        let mut answer = AssembleResponse::new(AssembleState::NotFound);
        answer.missing_chunks = missing;
        answer
    }
}

/// Checks the bundle put together from `chunks`, in request order, against
/// its `checksum`.
///
/// Fails with [`UploadError::BundleTooLarge`] over [`MAX_BUNDLE_SIZE`]
/// (checked before hashing) and with
/// [`UploadError::BundleChecksumMismatch`] when the SHA-1 differs.
pub fn verify_bundle(checksum: &str, chunks: &[&[u8]]) -> Result<(), UploadError> {
    let total = chunks
        .iter()
        .try_fold(0usize, |sum, chunk| sum.checked_add(chunk.len()));
    if total.is_none_or(|total| total > MAX_BUNDLE_SIZE) {
        return Err(UploadError::BundleTooLarge);
    }
    if sha1_hex(checksum).is_none_or(|checksum| checksum != sha1_of(chunks)) {
        return Err(UploadError::BundleChecksumMismatch);
    }
    Ok(())
}

fn cut(text: &str) -> String {
    let mut end = MAX_DETAIL.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default().to_owned()
}
