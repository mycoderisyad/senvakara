//! Artifact bundles: a zip with a `manifest.json` that lists the files, the
//! type of each, its headers (among them `debug-id` and `sourcemap`) and
//! its URL.
//!
//! This crate does no I/O, so the zip itself is read by the caller through
//! [`BundleArchive`] (the hub uses the `zip` crate). Everything else is
//! checked here: entry names (no absolute path, no `..`), counts, declared
//! and actual sizes, the manifest, and every source map, which is parsed
//! before it is accepted.
//!
//! The Sentry developer documentation ("Symbolicator") says an artifact
//! bundle is an ordinary source bundle of minified sources and maps, found
//! by the debug ids of its files or else by file URL, release and dist. The
//! manifest layout itself is not in the published documentation (see the
//! `upload` module docs); unknown fields are ignored, and only `files` with
//! each file's `type` is required.

use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;

use super::super::capped::{is_over_cap, CappedMap};
use super::super::{DebugId, SourceMap, SourceMapError};
use super::url::resolve_url;
use super::{
    MAX_BUNDLE_FILE, MAX_BUNDLE_FILES, MAX_BUNDLE_UNCOMPRESSED, MAX_COMPRESSION_RATIO, MAX_MANIFEST,
};

/// The manifest's entry name.
const MANIFEST: &str = "manifest.json";
/// Bytes of an entry name, of a URL and of a header value.
const MAX_NAME: usize = 1024;
/// Headers of one file.
const MAX_HEADERS: usize = 16;
/// Inflated bytes below which an entry's compression ratio is not judged:
/// a small file of repeated bytes may shrink further than a map would.
const RATIO_FLOOR: u64 = 64 * 1024;

/// One entry of the zip's central directory as the caller read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    /// The entry name.
    pub name: String,
    /// Bytes as stored in the zip.
    pub compressed_size: u64,
    /// Bytes once inflated, as the zip declares them.
    pub uncompressed_size: u64,
}

/// The zip of a bundle, read by the caller (the hub's I/O layer).
pub trait BundleArchive {
    /// Every entry of the central directory, directories included.
    fn entries(&self) -> Vec<ArchiveEntry>;

    /// The inflated content of entry `name`. Must stop and fail once more
    /// than `max` bytes come out, whatever size the zip declares, and fail
    /// when the CRC-32 does not match.
    fn read(&mut self, name: &str, max: usize) -> Result<Vec<u8>, BundleError>;
}

/// The kind of a bundle file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileType {
    /// Generated JavaScript.
    MinifiedSource,
    /// A source map.
    SourceMap,
    /// An original source file.
    Source,
    /// A React Native indexed RAM bundle.
    IndexedRamBundle,
    /// Anything else; kept out of the store.
    #[serde(other)]
    Other,
}

/// One file of the manifest.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ManifestFile {
    /// The file's URL as the application serves it, such as `~/main.js`.
    #[serde(default)]
    pub url: String,
    /// Its kind.
    #[serde(rename = "type")]
    pub ty: FileType,
    /// Headers such as `debug-id` and `sourcemap`, keys in lowercase.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

/// The manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// Files by entry name.
    pub files: BTreeMap<String, ManifestFile>,
    /// The release, if the bundle names one.
    pub release: Option<String>,
    /// The dist, if the bundle names one.
    pub dist: Option<String>,
}

#[derive(Deserialize)]
struct RawManifest {
    files: CappedMap<ManifestFile, MAX_BUNDLE_FILES>,
    release: Option<String>,
    dist: Option<String>,
}

/// A source map of a bundle, parsed and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleMap {
    /// The debug id: the file's `debug-id` header, else the map's own;
    /// `None` when neither has one, and the map can then only be found by
    /// release and file URL.
    pub debug_id: Option<DebugId>,
    /// Entry name in the zip.
    pub path: String,
    /// The URL of the manifest.
    pub url: String,
    /// URLs of the bundle's minified files whose map this is: named by
    /// their `sourcemap` header (resolved against their URL), else by
    /// their URL with `.map` added. In manifest order.
    pub minified: Vec<String>,
    /// The map as uploaded, for the store.
    pub bytes: Vec<u8>,
}

/// What a bundle holds for the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactBundle {
    /// The manifest.
    pub manifest: Manifest,
    /// Its source maps, in manifest order.
    pub maps: Vec<BundleMap>,
}

/// Why a bundle was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BundleError {
    /// The zip could not be read; the I/O layer's reason, already redacted.
    #[error("the bundle zip could not be read: {0}")]
    Archive(String),
    /// An entry name that is absolute, has `..`, `\`, a control character
    /// or an empty segment, or is over 1024 bytes.
    #[error("the bundle has an entry with an unsafe name")]
    UnsafeName,
    /// Two entries of one name.
    #[error("the bundle has two entries of one name")]
    DuplicateEntry,
    /// More than [`MAX_BUNDLE_FILES`] entries or manifest files.
    #[error("the bundle has more files than the hub accepts")]
    TooManyFiles,
    /// A file over [`MAX_BUNDLE_FILE`] or all over
    /// [`MAX_BUNDLE_UNCOMPRESSED`], declared or read, or a file over 64 KiB
    /// that declares more than [`MAX_COMPRESSION_RATIO`] times its stored
    /// size.
    #[error("the bundle inflates to more than the hub accepts")]
    TooLarge,
    /// An entry that inflated to another size than it declared.
    #[error("a bundle entry is not the size it declares")]
    SizeMismatch,
    /// No `manifest.json`, or one that is not the expected JSON.
    #[error("the bundle manifest is missing or malformed")]
    BadManifest,
    /// The manifest names a file the zip does not have.
    #[error("the bundle manifest names a missing file")]
    MissingFile,
    /// A `debug-id` header that is not a UUID, or one that differs from the
    /// map's own.
    #[error("a bundle file has a bad or conflicting debug id")]
    BadDebugId,
    /// A source map of the bundle does not parse.
    #[error("a source map in the bundle is invalid: {0}")]
    Map(SourceMapError),
}

/// Checks a zip entry name: relative, `/`-separated, no `.` or `..` or
/// empty segment (a trailing `/` of a directory aside), no `\`, `:`, NUL
/// or other control character, at most 1024 bytes.
///
/// Fails with [`BundleError::UnsafeName`].
pub fn check_entry_name(name: &str) -> Result<(), BundleError> {
    let body = name.strip_suffix('/').unwrap_or(name);
    let safe = !body.is_empty()
        && name.len() <= MAX_NAME
        && !body.starts_with('/')
        && !body
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':'))
        && body
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    safe.then_some(()).ok_or(BundleError::UnsafeName)
}

/// Reads a manifest. Fails with [`BundleError::TooLarge`] over
/// [`MAX_MANIFEST`], [`BundleError::TooManyFiles`] over
/// [`MAX_BUNDLE_FILES`] files, [`BundleError::UnsafeName`] for a bad file
/// name, and [`BundleError::BadManifest`] for anything else malformed: a
/// file without `type`, more than 16 headers, or a URL or header value over
/// 1024 bytes.
pub fn parse_manifest(bytes: &[u8]) -> Result<Manifest, BundleError> {
    if bytes.len() > MAX_MANIFEST {
        return Err(BundleError::TooLarge);
    }
    let raw: RawManifest = serde_json::from_slice(bytes).map_err(|error| {
        if is_over_cap(&error) {
            BundleError::TooManyFiles
        } else {
            BundleError::BadManifest
        }
    })?;
    let mut files = BTreeMap::new();
    for (name, mut file) in raw.files.0 {
        check_entry_name(&name)?;
        let long = |text: &str| text.len() > MAX_NAME;
        if file.headers.len() > MAX_HEADERS
            || long(&file.url)
            || file
                .headers
                .iter()
                .any(|(key, value)| long(key) || long(value))
        {
            return Err(BundleError::BadManifest);
        }
        file.headers = file
            .headers
            .into_iter()
            .map(|(key, value)| (key.to_ascii_lowercase(), value))
            .collect();
        files.insert(name, file);
    }
    Ok(Manifest {
        files,
        release: raw.release,
        dist: raw.dist,
    })
}

/// Reads a bundle: checks every entry, reads and checks the manifest, then
/// reads and parses each source map it lists. Minified and original
/// sources are not read: only maps are stored.
///
/// Fails with a [`BundleError`] on the first problem; nothing of a refused
/// bundle should be stored.
pub fn read_bundle(archive: &mut impl BundleArchive) -> Result<ArtifactBundle, BundleError> {
    let mut maps = Vec::new();
    let manifest = read_bundle_with(archive, |map| {
        maps.push(map);
        Ok(())
    })?;
    Ok(ArtifactBundle { manifest, maps })
}

/// [`read_bundle`], handing each map to `sink` as soon as it is read, so
/// that only one map is held at a time; returns the manifest. A map handed
/// over before a later problem is part of a refused bundle: the caller
/// stores in a transaction it rolls back on `Err`. An error of `sink`
/// stops the reading and is returned.
pub fn read_bundle_with(
    archive: &mut impl BundleArchive,
    mut sink: impl FnMut(BundleMap) -> Result<(), BundleError>,
) -> Result<Manifest, BundleError> {
    let entries = archive.entries();
    if entries.len() > MAX_BUNDLE_FILES + 1 {
        return Err(BundleError::TooManyFiles);
    }
    let mut sizes = BTreeMap::new();
    let mut declared: u64 = 0;
    for entry in &entries {
        check_entry_name(&entry.name)?;
        let ratio = entry
            .compressed_size
            .max(1)
            .saturating_mul(MAX_COMPRESSION_RATIO);
        if entry.uncompressed_size > MAX_BUNDLE_FILE as u64
            || (entry.uncompressed_size > RATIO_FLOOR && entry.uncompressed_size > ratio)
        {
            return Err(BundleError::TooLarge);
        }
        declared = declared.saturating_add(entry.uncompressed_size);
        if sizes
            .insert(entry.name.as_str(), entry.uncompressed_size)
            .is_some()
        {
            return Err(BundleError::DuplicateEntry);
        }
    }
    if declared > MAX_BUNDLE_UNCOMPRESSED as u64 {
        return Err(BundleError::TooLarge);
    }
    let mut budget = Budget {
        left: MAX_BUNDLE_UNCOMPRESSED,
    };
    let manifest_size = *sizes.get(MANIFEST).ok_or(BundleError::BadManifest)?;
    let manifest_bytes = budget.read(archive, MANIFEST, manifest_size, MAX_MANIFEST)?;
    let manifest = parse_manifest(&manifest_bytes)?;
    drop(manifest_bytes);
    let mut minified = minified_by_map(&manifest);
    for (path, file) in &manifest.files {
        let size = *sizes.get(path.as_str()).ok_or(BundleError::MissingFile)?;
        let header_id = match file
            .headers
            .get("debug-id")
            .or(file.headers.get("debug_id"))
        {
            Some(text) => Some(DebugId::parse(text).ok_or(BundleError::BadDebugId)?),
            None => None,
        };
        if file.ty != FileType::SourceMap {
            continue;
        }
        let bytes = budget.read(archive, path, size, MAX_BUNDLE_FILE)?;
        let map = SourceMap::parse(&bytes).map_err(BundleError::Map)?;
        let debug_id = match (header_id, map.debug_id()) {
            (Some(header), Some(own)) if header != own => return Err(BundleError::BadDebugId),
            (header, own) => header.or(own),
        };
        drop(map);
        sink(BundleMap {
            debug_id,
            path: path.clone(),
            url: file.url.clone(),
            minified: minified.remove(path.as_str()).unwrap_or_default(),
            bytes,
        })?;
    }
    Ok(manifest)
}

/// For each source map entry, the URLs of the minified files that name it.
fn minified_by_map(manifest: &Manifest) -> HashMap<&str, Vec<String>> {
    let maps_by_url: HashMap<&str, &str> = manifest
        .files
        .iter()
        .filter(|(_, file)| file.ty == FileType::SourceMap && !file.url.is_empty())
        .map(|(path, file)| (file.url.as_str(), path.as_str()))
        .collect();
    let mut out: HashMap<&str, Vec<String>> = HashMap::new();
    for file in manifest.files.values() {
        if file.ty != FileType::MinifiedSource || file.url.is_empty() {
            continue;
        }
        let named = file
            .headers
            .get("sourcemap")
            .or(file.headers.get("x-sourcemap"))
            .map(|reference| resolve_url(&file.url, reference));
        let found = named
            .into_iter()
            .chain([format!("{}.map", file.url)])
            .find_map(|url| maps_by_url.get(url.as_str()).copied());
        if let Some(path) = found {
            out.entry(path).or_default().push(file.url.clone());
        }
    }
    out
}

/// Bytes the bundle may still inflate to.
struct Budget {
    left: usize,
}

impl Budget {
    /// Reads entry `name`, declared `size` bytes, allowing no more than
    /// `max`, the declared size and what is left of the budget.
    fn read(
        &mut self,
        archive: &mut impl BundleArchive,
        name: &str,
        size: u64,
        max: usize,
    ) -> Result<Vec<u8>, BundleError> {
        let size = usize::try_from(size).map_err(|_| BundleError::TooLarge)?;
        if size > max || size > self.left {
            return Err(BundleError::TooLarge);
        }
        let bytes = archive.read(name, size)?;
        // The archive promised to stop at `size`; do not trust it.
        if bytes.len() != size {
            return Err(BundleError::SizeMismatch);
        }
        self.left -= size;
        Ok(bytes)
    }
}
