//! The zip of an artifact bundle, read from memory with the `zip` crate
//! behind monitor-core's [`BundleArchive`].
//!
//! Before the crate reads the central directory, the end record is checked
//! here: one disk, no ZIP64, at most `MAX_BUNDLE_FILES + 1` entries and a
//! directory that lies inside the file, so a hostile directory cannot make
//! the reader allocate for millions of entries. Only stored and deflated,
//! unencrypted entries are read, and every read stops one byte past what
//! the caller allows.

use std::io::{Cursor, Read};

use senvakara_monitor_core::sourcemap::upload::{
    ArchiveEntry, BundleArchive, BundleError, MAX_BUNDLE_FILES,
};
use zip::{CompressionMethod, ZipArchive};

/// Signature of the end of central directory record.
const END_RECORD: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
/// Signature of the ZIP64 end of central directory locator.
const ZIP64_LOCATOR: [u8; 4] = [0x50, 0x4b, 0x06, 0x07];
/// Bytes of the end record without its comment, and of the ZIP64 locator.
const END_RECORD_LEN: usize = 22;
const ZIP64_LOCATOR_LEN: usize = 20;

fn unreadable(reason: &str) -> BundleError {
    BundleError::Archive(reason.to_owned())
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// Checks the end record of `bytes`: the last one whose comment runs
/// exactly to the end of the file.
///
/// Fails with [`BundleError::TooManyFiles`] past the entry cap and with
/// [`BundleError::Archive`] for anything else.
pub(crate) fn check_end_record(bytes: &[u8]) -> Result<(), BundleError> {
    let not_zip = || unreadable("the bundle is not a zip");
    let last = bytes
        .len()
        .checked_sub(END_RECORD_LEN)
        .ok_or_else(not_zip)?;
    let first = last.saturating_sub(usize::from(u16::MAX));
    let at = (first..=last)
        .rev()
        .find(|&at| {
            bytes.get(at..at + 4) == Some(END_RECORD.as_slice())
                && u16_at(bytes, at + 20).map(usize::from) == Some(last - at)
        })
        .ok_or_else(not_zip)?;
    let field = |offset| u16_at(bytes, at + offset).ok_or_else(not_zip);
    let (disk, directory_disk) = (field(4)?, field(6)?);
    let (on_disk, total) = (field(8)?, field(10)?);
    let size = u32_at(bytes, at + 12).ok_or_else(not_zip)?;
    let offset = u32_at(bytes, at + 16).ok_or_else(not_zip)?;
    let zip64_locator = at
        .checked_sub(ZIP64_LOCATOR_LEN)
        .and_then(|locator| bytes.get(locator..locator + 4))
        == Some(ZIP64_LOCATOR.as_slice());
    if zip64_locator || total == u16::MAX || size == u32::MAX || offset == u32::MAX {
        return Err(unreadable("ZIP64 bundles are not accepted"));
    }
    if disk != 0 || directory_disk != 0 || on_disk != total {
        return Err(unreadable("multi-disk bundles are not accepted"));
    }
    if usize::from(total) > MAX_BUNDLE_FILES + 1 {
        return Err(BundleError::TooManyFiles);
    }
    let end = u64::from(offset) + u64::from(size);
    if end > at as u64 {
        return Err(unreadable("the bundle's directory lies outside it"));
    }
    Ok(())
}

/// A bundle zip held in memory.
pub(crate) struct ZipBundle<'a> {
    archive: ZipArchive<Cursor<&'a [u8]>>,
    entries: Vec<ArchiveEntry>,
}

impl<'a> ZipBundle<'a> {
    /// Opens `bytes` and reads its directory.
    ///
    /// Fails as [`check_end_record`] does, when the crate cannot read the
    /// directory, and for an encrypted entry or one neither stored nor
    /// deflated.
    pub(crate) fn open(bytes: &'a [u8]) -> Result<Self, BundleError> {
        check_end_record(bytes)?;
        let mut archive = ZipArchive::new(Cursor::new(bytes))
            .map_err(|_| unreadable("the bundle's zip directory is malformed"))?;
        let mut entries = Vec::with_capacity(archive.len());
        for index in 0..archive.len() {
            let file = archive
                .by_index_raw(index)
                .map_err(|_| unreadable("a bundle entry is malformed"))?;
            if file.encrypted() {
                return Err(unreadable("the bundle has an encrypted entry"));
            }
            if !matches!(
                file.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            ) {
                return Err(unreadable("a bundle entry is neither stored nor deflated"));
            }
            let name = file
                .name()
                .map_err(|_| unreadable("a bundle entry name is not readable"))?;
            entries.push(ArchiveEntry {
                name: name.into_owned(),
                compressed_size: file.compressed_size(),
                uncompressed_size: file.size(),
            });
        }
        Ok(Self { archive, entries })
    }
}

impl BundleArchive for ZipBundle<'_> {
    fn entries(&self) -> Vec<ArchiveEntry> {
        self.entries.clone()
    }

    fn read(&mut self, name: &str, max: usize) -> Result<Vec<u8>, BundleError> {
        let file = self
            .archive
            .by_name(name)
            .map_err(|_| unreadable("a bundle entry cannot be opened"))?;
        let mut out = Vec::new();
        let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
        file.take(limit)
            .read_to_end(&mut out)
            .map_err(|_| unreadable("a bundle entry does not inflate or fails its CRC-32"))?;
        if out.len() > max {
            return Err(BundleError::TooLarge);
        }
        Ok(out)
    }
}
