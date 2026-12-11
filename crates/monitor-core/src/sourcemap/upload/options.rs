//! The answer to `GET .../chunk-upload/`: where and how to upload chunks.
//!
//! The Sentry API reference ("Retrieve Chunk Upload Options", read on
//! 2026-12-11) says the answer gives the URL and limits for uploading file
//! chunks, such as the chunk size, the number of chunks per request and the
//! supported compression, and leaves its schema empty; "Upload File Chunks"
//! names `chunksPerRequest` and says chunks go to the URL of the options.
//! The other field names below are the ones the tools are known to read;
//! not confirmed by the documentation (see the module docs of `upload`).

use serde::{Deserialize, Serialize};

use super::{
    CONCURRENCY, MAX_BUNDLE_SIZE, MAX_CHUNKS_PER_REQUEST, MAX_CHUNK_SIZE, MAX_REQUEST_SIZE,
};

/// The hash that names chunks and bundles.
pub const HASH_ALGORITHM: &str = "sha1";
/// What the hub accepts for assembly: artifact bundles, keyed by debug id,
/// through the organization-level assemble endpoint. Not the release-file
/// uploads, debug information files or other kinds the tools also know.
pub const ACCEPT: &[&str] = &["artifact_bundles", "artifact_bundles_v2"];

/// The options answer, serialised with camelCase keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkUploadOptions {
    /// Absolute URL to post chunks to.
    pub url: String,
    /// Bytes per chunk.
    pub chunk_size: u64,
    /// Chunks per request.
    pub chunks_per_request: u64,
    /// Bytes of one assembled file.
    pub max_file_size: u64,
    /// Bytes of one upload request.
    pub max_request_size: u64,
    /// Requests the client may run at once.
    pub concurrency: u64,
    /// Always [`HASH_ALGORITHM`].
    pub hash_algorithm: String,
    /// Chunk encodings the hub reads: none, so a chunk is never inflated
    /// and its size is its size.
    pub compression: Vec<String>,
    /// [`ACCEPT`].
    pub accept: Vec<String>,
}

impl ChunkUploadOptions {
    /// The hub's answer, with `url` the absolute address of the chunk
    /// upload endpoint as the client reaches it (behind the TLS proxy).
    pub fn for_hub(url: &str) -> Self {
        Self {
            url: url.to_owned(),
            chunk_size: MAX_CHUNK_SIZE as u64,
            chunks_per_request: MAX_CHUNKS_PER_REQUEST as u64,
            max_file_size: MAX_BUNDLE_SIZE as u64,
            max_request_size: MAX_REQUEST_SIZE as u64,
            concurrency: u64::from(CONCURRENCY),
            hash_algorithm: HASH_ALGORITHM.to_owned(),
            compression: Vec::new(),
            accept: ACCEPT.iter().map(|&kind| kind.to_owned()).collect(),
        }
    }

    /// The JSON body of the answer.
    pub fn to_json(&self) -> String {
        // A struct of strings, numbers and lists always serialises.
        serde_json::to_string(self).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_states_the_caps_with_camel_case_keys() {
        let options =
            ChunkUploadOptions::for_hub("https://hub.example/api/0/organizations/o/chunk-upload/");
        let json: serde_json::Value = serde_json::from_str(&options.to_json()).unwrap();
        assert_eq!(json["chunkSize"], 2 * 1024 * 1024);
        assert_eq!(json["chunksPerRequest"], 4);
        assert_eq!(json["hashAlgorithm"], "sha1");
        assert_eq!(json["compression"], serde_json::json!([]));
        assert_eq!(json["accept"][0], "artifact_bundles");
        let back: ChunkUploadOptions = serde_json::from_value(json).unwrap();
        assert_eq!(back, options);
    }
}
