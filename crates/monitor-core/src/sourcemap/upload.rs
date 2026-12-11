//! The pure part of the upload contract the Sentry bundler plugins speak,
//! so a build keeps its plugin setup and stores maps on the hub by debug id
//! (MONITORING.md §7, "Source maps").
//!
//! The plugins hand the upload to `sentry-cli`, which talks to three
//! endpoints of the configured URL (Sentry API reference, "Retrieve Chunk
//! Upload Options", "Upload File Chunks", "Assemble an Artifact Bundle",
//! all three marked experimental):
//!
//! 1. `GET /api/0/organizations/{org}/chunk-upload/`: the options
//!    ([`ChunkUploadOptions`]).
//! 2. `POST` to the same path, or to the URL the options give:
//!    `multipart/form-data`, the field `file` repeated per chunk, up to
//!    `chunksPerRequest` of them, each part named after the SHA-1 of its
//!    uncompressed content ([`parse_chunk_upload`]). A chunk may be
//!    compressed with a codec the options list, named by `Content-Encoding`;
//!    the hub lists none.
//! 3. `POST /api/0/organizations/{org}/artifactbundle/assemble/`: the
//!    projects (ids or slugs), the bundle's SHA-1, its chunks' SHA-1 in
//!    order (empty to poll), and optionally the release (`version`) and
//!    `dist`, which needs `version` ([`AssembleRequest`]). Missing chunks
//!    are uploaded and the request sent again; resending is safe; polling
//!    ends at `ok` or `error` ([`assemble_step`]).
//!
//! The assembled bundle is a zip with a `manifest.json` that lists its
//! files, their type, headers and debug ids ([`read_bundle`]).
//!
//! Checked against the published pages on 2026-12-11: everything in the
//! list above, bearer authentication with an auth token, and that the
//! options give "the URL and limits ... such as the chunk size, the number
//! of chunks per request, and the supported compression". Not in them
//! (their response schemas are empty): the field names of the options
//! answer, every assemble state but `ok` and `error`, `missingChunks` and
//! `detail`, the success answer of a chunk upload, and the manifest
//! layout. Those are written from the shape the tools are known to use and
//! must be checked by running the real plugin against the hub.
//!
//! Every request is bounded by the constants below, checked before work.
//! They are the hub's own and smaller than what Sentry announces, so that
//! two intake workers stay within the agent's memory: four chunks of 2 MiB
//! per request, a bundle of 32 MiB that inflates to at most 128 MiB.

mod assemble;
mod bundle;
mod multipart;
mod options;
mod token;
mod url;

pub use assemble::{
    assemble_step, parse_assemble_request, verify_bundle, AssembleRequest, AssembleResponse,
    AssembleState, BundleStatus,
};
pub use bundle::{
    check_entry_name, parse_manifest, read_bundle, read_bundle_with, ArchiveEntry, ArtifactBundle,
    BundleArchive, BundleError, BundleMap, FileType, Manifest, ManifestFile,
};
pub use multipart::{boundary, parse_chunk_upload, Chunk};
pub use options::{ChunkUploadOptions, ACCEPT, HASH_ALGORITHM};
pub use token::{bearer_token, new_upload_token, token_matches, UPLOAD_TOKEN_PREFIX};
pub use url::{resolve_url, split_origin};

use sha1::{Digest, Sha1};

/// Bytes of one chunk; the options tell the client to cut at this size.
pub const MAX_CHUNK_SIZE: usize = 2 * 1024 * 1024;
/// Chunks in one upload request.
pub const MAX_CHUNKS_PER_REQUEST: usize = 4;
/// Bytes of an upload request body: the chunks plus room for the multipart
/// framing.
pub const MAX_REQUEST_SIZE: usize = MAX_CHUNKS_PER_REQUEST * MAX_CHUNK_SIZE + 64 * 1024;
/// Uploads the client may run at once.
pub const CONCURRENCY: u32 = 2;
/// Bytes of an assembled bundle (the zip as uploaded): the cap of one
/// upload.
pub const MAX_BUNDLE_SIZE: usize = 32 * 1024 * 1024;
/// Chunks named in one assemble request.
pub const MAX_ASSEMBLE_CHUNKS: usize = 256;
/// Bytes of an assemble request body.
pub const MAX_ASSEMBLE_BODY: usize = 64 * 1024;
/// Projects named in one assemble request.
pub const MAX_PROJECTS: usize = 16;
/// Files listed in a bundle's manifest and entries in its zip (the
/// manifest itself not counted).
pub const MAX_BUNDLE_FILES: usize = 10_000;
/// Bytes of one file of a bundle once inflated; also the cap of a map.
pub const MAX_BUNDLE_FILE: usize = super::MAX_MAP_BYTES;
/// Bytes of all files of a bundle once inflated, the zip-bomb cap.
pub const MAX_BUNDLE_UNCOMPRESSED: usize = 128 * 1024 * 1024;
/// Inflated bytes per stored byte any one entry of a bundle may reach, the
/// ratio part of the zip-bomb cap. Source maps compress well, but not past
/// this.
pub const MAX_COMPRESSION_RATIO: u64 = 200;
/// Bytes of `manifest.json`.
pub const MAX_MANIFEST: usize = 8 * 1024 * 1024;

/// An upload endpoint of the plugins' contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    /// `GET .../chunk-upload/`: the options.
    ChunkUploadOptions,
    /// `POST .../chunk-upload/`: chunks.
    ChunkUpload,
    /// `POST .../artifactbundle/assemble/`.
    Assemble,
}

/// A recognised upload request line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadRoute {
    /// Which endpoint.
    pub endpoint: Endpoint,
    /// The organization slug of the path. The hub has no organizations: it
    /// is checked for shape and otherwise ignored; the token decides.
    pub org: String,
}

/// The upload endpoint `method` and `path` (with or without a query and a
/// trailing slash) name, `None` for anything else. The slug is 1 to 64 of
/// ASCII letters, digits, `-` and `_`.
pub fn upload_route(method: &str, path: &str) -> Option<UploadRoute> {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let path = path.strip_suffix('/').unwrap_or(path);
    let rest = path.strip_prefix("/api/0/organizations/")?;
    let (org, tail) = rest.split_once('/')?;
    let slug_ok = (1..=64).contains(&org.len())
        && org
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if !slug_ok {
        return None;
    }
    let endpoint = match (method, tail) {
        ("GET", "chunk-upload") => Endpoint::ChunkUploadOptions,
        ("POST", "chunk-upload") => Endpoint::ChunkUpload,
        ("POST", "artifactbundle/assemble") => Endpoint::Assemble,
        _ => return None,
    };
    Some(UploadRoute {
        endpoint,
        org: org.to_owned(),
    })
}

/// Why an upload request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UploadError {
    /// The body is over its cap.
    #[error("the request body is larger than the hub accepts")]
    TooLarge,
    /// The content type is not `multipart/form-data` with a valid boundary.
    #[error("the request is not multipart/form-data with a boundary")]
    NotMultipart,
    /// The multipart body does not follow RFC 7578 framing, or ends early.
    #[error("the multipart body is malformed")]
    BadMultipart,
    /// More than [`MAX_CHUNKS_PER_REQUEST`] parts.
    #[error("the request carries more chunks than the hub accepts")]
    TooManyChunks,
    /// A part over [`MAX_CHUNK_SIZE`].
    #[error("a chunk is larger than the hub accepts")]
    ChunkTooLarge,
    /// A part not named `file`, or whose file name is not a SHA-1.
    #[error("a chunk is not a file part named by its SHA-1")]
    BadChunkName,
    /// A chunk whose content does not hash to its name.
    #[error("a chunk does not match its SHA-1")]
    ChunkChecksumMismatch,
    /// The assemble body is not the expected JSON object, a list is over its
    /// cap, a checksum is not 40 hex digits, or `dist` comes without
    /// `version`.
    #[error("the assemble request is malformed")]
    BadAssembleRequest,
    /// The assembled chunks do not hash to the bundle checksum.
    #[error("the assembled bundle does not match its SHA-1")]
    BundleChecksumMismatch,
    /// The assembled bundle is over [`MAX_BUNDLE_SIZE`].
    #[error("the bundle is larger than the hub accepts")]
    BundleTooLarge,
}

/// The SHA-1 of `bytes` in lowercase hex: the name of a chunk, and the
/// checksum of a bundle, as the client computes them.
pub fn checksum(bytes: &[u8]) -> String {
    sha1_of(&[bytes])
}

/// `text` as a SHA-1 in lowercase hex, `None` unless it is 40 hex digits.
fn sha1_hex(text: &str) -> Option<String> {
    (text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| text.to_ascii_lowercase())
}

/// The SHA-1 of `parts` one after the other, in lowercase hex.
fn sha1_of(parts: &[&[u8]]) -> String {
    let mut hasher = Sha1::new();
    for part in parts {
        hasher.update(part);
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
