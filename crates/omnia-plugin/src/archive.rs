//! Hardened `.oplugin` ZIP archive and directory loader, canonical SHA-256 digests, and
//! deterministic `.oplugin` packer (`EK3`, `ED8`, `EINV9`, `EINV10`).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crc32fast::Hasher as Crc32Hasher;
use flate2::read::DeflateDecoder;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use sha2::{Digest, Sha256};
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, PreparedZipFile, ZipWriter};

use crate::error::PluginError;
use crate::manifest::{ManifestOptions, PluginLevel, PluginManifest};

/// Relative path of the plugin manifest at the root of every plugin source (`ED8`).
pub const MANIFEST_PATH: &str = "plugin.toml";

/// Maximum compressed `.oplugin` size for Level 0 and Level 1 plugins (`EK3`: 16 MiB).
pub const MAX_ARCHIVE_STANDARD: u64 = 16 * 1024 * 1024;
/// Maximum uncompressed total bytes for Level 0 and Level 1 plugins (`EK3`: 64 MiB).
pub const MAX_TOTAL_STANDARD: u64 = 64 * 1024 * 1024;
/// Maximum uncompressed size of a single entry for Level 0 and Level 1 plugins (`EK3`: 32 MiB).
pub const MAX_ENTRY_STANDARD: u64 = 32 * 1024 * 1024;

/// Maximum compressed `.oplugin` size for Level 2 sidecar plugins (`EK3`: 128 MiB).
pub const MAX_ARCHIVE_SIDECAR: u64 = 128 * 1024 * 1024;
/// Maximum uncompressed total bytes for Level 2 sidecar plugins (`EK3`: 512 MiB).
pub const MAX_TOTAL_SIDECAR: u64 = 512 * 1024 * 1024;
/// Maximum uncompressed size of a single entry for Level 2 sidecar plugins (`EK3`).
pub const MAX_ENTRY_SIDECAR: u64 = MAX_TOTAL_SIDECAR;

/// Maximum entry count in any plugin archive or directory (`EK3`: 1,024).
pub const MAX_ENTRIES: usize = 1_024;
/// Maximum uncompressed-to-compressed expansion ratio (`EK3`: 100:1).
pub const MAX_RATIO: u64 = 100;
/// Maximum number of path components in a relative plugin path (`EK3`: 8).
pub const MAX_PATH_DEPTH: usize = 8;
/// Maximum byte length of a single relative plugin path (`EINV10`: 4 KiB).
pub const MAX_PATH_BYTES: usize = 4_096;
/// Maximum total raw path bytes indexed across all entries in a plugin (`EINV10`: 1 MiB).
pub const MAX_TOTAL_PATH_BYTES: usize = 1024 * 1024;
/// Maximum allowed `plugin.toml` manifest size in bytes (256 KiB).
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

const TREE_HASH_DOMAIN: &[u8] = b"omnia-plugin-tree-v1\0";

/// Bounded archive and directory safety limits (`EK3`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArchiveLimits {
    pub max_compressed: u64,
    pub max_uncompressed_total: u64,
    pub max_entry_uncompressed: u64,
    pub max_entries: usize,
    pub max_ratio: u64,
    pub max_path_depth: usize,
}

impl ArchiveLimits {
    /// Limits for Level 0 (Bundle) and Level 1 (Wasm) plugins (`EK3`).
    pub const STANDARD: Self = Self {
        max_compressed: MAX_ARCHIVE_STANDARD,
        max_uncompressed_total: MAX_TOTAL_STANDARD,
        max_entry_uncompressed: MAX_ENTRY_STANDARD,
        max_entries: MAX_ENTRIES,
        max_ratio: MAX_RATIO,
        max_path_depth: MAX_PATH_DEPTH,
    };

    /// Limits for Level 2 (Sidecar) plugins carrying native binaries (`EK3`).
    pub const SIDECAR: Self = Self {
        max_compressed: MAX_ARCHIVE_SIDECAR,
        max_uncompressed_total: MAX_TOTAL_SIDECAR,
        max_entry_uncompressed: MAX_ENTRY_SIDECAR,
        max_entries: MAX_ENTRIES,
        max_ratio: MAX_RATIO,
        max_path_depth: MAX_PATH_DEPTH,
    };

    /// Clamps any caller-supplied limits to the absolute `EK3` upper ceiling before any I/O.
    pub const fn clamp_to_ek3(self) -> Self {
        self.tighten(Self::SIDECAR)
    }

    const fn tighten(self, other: Self) -> Self {
        Self {
            max_compressed: min_u64(self.max_compressed, other.max_compressed),
            max_uncompressed_total: min_u64(
                self.max_uncompressed_total,
                other.max_uncompressed_total,
            ),
            max_entry_uncompressed: min_u64(
                self.max_entry_uncompressed,
                other.max_entry_uncompressed,
            ),
            max_entries: min_usize(self.max_entries, other.max_entries),
            max_ratio: min_u64(self.max_ratio, other.max_ratio),
            max_path_depth: min_usize(self.max_path_depth, other.max_path_depth),
        }
    }
}

const fn min_u64(a: u64, b: u64) -> u64 {
    if a < b { a } else { b }
}

const fn min_usize(a: usize, b: usize) -> usize {
    if a < b { a } else { b }
}

/// Options controlling archive safety limits and manifest policy when opening a [`PluginSource`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadOptions {
    /// Upper ceiling for `EK3` limits (always clamped to [`ArchiveLimits::SIDECAR`] before I/O
    /// and tightened to the manifest's level limits once `plugin.toml` is parsed).
    pub limits: ArchiveLimits,
    /// Manifest validation policy (rejects reserved `omnia.*` / `org.omnia.*` IDs by default).
    pub manifest: ManifestOptions,
}

impl Default for LoadOptions {
    fn default() -> Self {
        Self {
            limits: ArchiveLimits::SIDECAR,
            manifest: ManifestOptions::default(),
        }
    }
}

impl LoadOptions {
    /// Options enforcing standard Level 0 / Level 1 limits (`EK3`) and rejecting reserved IDs.
    pub const fn standard() -> Self {
        Self {
            limits: ArchiveLimits::STANDARD,
            manifest: ManifestOptions {
                allow_reserved_ids: false,
            },
        }
    }

    /// Sets the caller-supplied `EK3` limit ceiling (still clamped to `EK3` maxima before I/O).
    pub const fn with_limits(mut self, limits: ArchiveLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Opts in to loading plugins with reserved `omnia.*` or `org.omnia.*` IDs (`EK2`).
    pub const fn with_allow_reserved_ids(mut self, allow: bool) -> Self {
        self.manifest.allow_reserved_ids = allow;
        self
    }
}

/// Lowercase hexadecimal SHA-256 digest used for `.oplugin` archives and directory trees (`ED7`, `EINV8`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sha256Digest(pub [u8; 32]);

impl Sha256Digest {
    /// Parses a 64-character lowercase hexadecimal SHA-256 digest.
    pub fn from_hex(hex: &str) -> Option<Self> {
        let bytes = hex.as_bytes();
        if bytes.len() != 64 {
            return None;
        }
        let nibble = |b: u8| -> Option<u8> {
            match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                _ => None,
            }
        };
        let (pairs, remainder) = bytes.as_chunks::<2>();
        debug_assert!(remainder.is_empty());
        let mut out = [0u8; 32];
        for (slot, &[hi, lo]) in out.iter_mut().zip(pairs) {
            *slot = (nibble(hi)? << 4) | nibble(lo)?;
        }
        Some(Self(out))
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hex(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for Sha256Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl Serialize for Sha256Digest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Sha256Digest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_hex(&raw)
            .ok_or_else(|| de::Error::custom("expected 64 lowercase hexadecimal characters"))
    }
}

/// Computes the raw SHA-256 digest of a byte slice.
pub fn sha256_bytes(bytes: &[u8]) -> Sha256Digest {
    Sha256Digest(Sha256::digest(bytes).into())
}

/// Whether a [`PluginSource`] is backed by an unpacked directory or a `.oplugin` ZIP archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PluginSourceKind {
    Directory,
    ZipArchive,
}

#[derive(Clone, Copy, Debug)]
enum ZipMethod {
    Stored,
    Deflated,
}

#[derive(Clone, Copy, Debug)]
struct ZipEntry {
    data_offset: u64,
    compressed: u64,
    crc32: u32,
    method: ZipMethod,
}

#[derive(Debug)]
struct Entry {
    size: u64,
    zip: Option<ZipEntry>,
}

#[derive(Debug)]
enum ZipSnapshot {
    Bytes {
        raw: Arc<[u8]>,
        archive_digest: Sha256Digest,
    },
    TempFile {
        file: Mutex<File>,
        len: u64,
        archive_digest: Sha256Digest,
    },
}

impl ZipSnapshot {
    fn len(&self) -> u64 {
        match self {
            Self::Bytes { raw, .. } => raw.len() as u64,
            Self::TempFile { len, .. } => *len,
        }
    }

    fn archive_digest(&self) -> Sha256Digest {
        match self {
            Self::Bytes { archive_digest, .. } | Self::TempFile { archive_digest, .. } => {
                *archive_digest
            }
        }
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), PluginError> {
        let end = offset
            .checked_add(buf.len() as u64)
            .ok_or_else(|| invalid_zip("ZIP offset overflow"))?;
        if end > self.len() {
            return Err(invalid_zip("unexpected EOF in ZIP archive"));
        }
        match self {
            Self::Bytes { raw, .. } => {
                let start =
                    usize::try_from(offset).map_err(|_| invalid_zip("ZIP offset overflow"))?;
                let end = usize::try_from(end).map_err(|_| invalid_zip("ZIP offset overflow"))?;
                buf.copy_from_slice(&raw[start..end]);
                Ok(())
            }
            Self::TempFile { file, .. } => {
                let mut guard = file.lock().expect("staged archive mutex poisoned");
                guard.seek(SeekFrom::Start(offset))?;
                guard.read_exact(buf)?;
                Ok(())
            }
        }
    }

    fn slice_reader(&self, offset: u64, len: u64) -> SnapshotSliceReader<'_> {
        SnapshotSliceReader {
            snapshot: self,
            offset,
            remaining: len,
        }
    }
}

struct SnapshotSliceReader<'a> {
    snapshot: &'a ZipSnapshot,
    offset: u64,
    remaining: u64,
}

impl Read for SnapshotSliceReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let to_read = (buf.len() as u64).min(self.remaining) as usize;
        self.snapshot
            .read_exact_at(self.offset, &mut buf[..to_read])
            .map_err(|error| match error {
                PluginError::Io(io_err) => io_err,
                other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
            })?;
        self.offset = self.offset.saturating_add(to_read as u64);
        self.remaining -= to_read as u64;
        Ok(to_read)
    }
}

#[derive(Debug)]
enum SourceBacking {
    Directory(os_dir::AnchoredDir),
    Archive(ZipSnapshot),
}

/// Indexed, read-only plugin source backed by either an anchored directory handle or an immutable
/// staged `.oplugin` ZIP snapshot (`ED8`, `EK3`, `EINV9`, `EINV10`).
///
/// Opening a source validates all `EK3` limits before allocating entry payloads (including single-
/// pass ZIP central-directory parsing and bounded-scratch verification of every Deflate stream)
/// and parses `plugin.toml` into a canonical [`PluginManifest`]. Individual files are read on
/// demand within their indexed size and expansion-ratio reservations.
#[derive(Debug)]
pub struct PluginSource {
    backing: SourceBacking,
    manifest: PluginManifest,
    files: BTreeMap<String, Entry>,
    limits: ArchiveLimits,
}

/// Summary returned by [`pack_oplugin`], [`pack_oplugin_with_options`], and [`pack_oplugin_bytes`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackSummary {
    pub manifest: PluginManifest,
    pub archive_digest: Sha256Digest,
    pub tree_digest: Sha256Digest,
    pub file_count: usize,
    pub archive_bytes: u64,
}

impl PluginSource {
    /// Opens either an unpacked plugin directory or a `.oplugin` ZIP archive on disk.
    pub fn open(path: &Path) -> Result<Self, PluginError> {
        Self::open_with_options(path, LoadOptions::default())
    }

    /// Opens an unpacked plugin directory or `.oplugin` ZIP archive on disk with explicit options.
    pub fn open_with_options(path: &Path, options: LoadOptions) -> Result<Self, PluginError> {
        let path = std::path::absolute(path)?;
        match os_dir::open_root_entry(&path)? {
            os_dir::OpenedRoot::Directory(dir) => Self::index_directory(dir, options),
            os_dir::OpenedRoot::RegularFile { file, len } => {
                if path.extension().and_then(|ext| ext.to_str()) != Some("oplugin") {
                    return Err(PluginError::InvalidContainer("expected .oplugin archive"));
                }
                Self::stage_and_index_file(file, len, options)
            }
        }
    }

    /// Opens an unpacked plugin directory on disk, refusing symlinks and Windows junctions inside
    /// or at the root (`EINV10`).
    pub fn open_dir(path: &Path) -> Result<Self, PluginError> {
        Self::open_dir_with_options(path, LoadOptions::default())
    }

    /// Opens an unpacked plugin directory on disk with explicit [`LoadOptions`].
    pub fn open_dir_with_options(path: &Path, options: LoadOptions) -> Result<Self, PluginError> {
        let path = std::path::absolute(path)?;
        let dir = os_dir::AnchoredDir::open(&path)?;
        Self::index_directory(dir, options)
    }

    /// Opens a `.oplugin` ZIP archive file on disk, enforcing `EK3` limits before allocation.
    pub fn open_oplugin(path: &Path) -> Result<Self, PluginError> {
        Self::open_oplugin_with_options(path, LoadOptions::default())
    }

    /// Opens a `.oplugin` ZIP archive file on disk with an explicit upper limit ceiling.
    ///
    /// Caller-supplied limits are always clamped to `EK3` maxima before reading any bytes, and
    /// tightened to the manifest's level limits once `plugin.toml` is parsed.
    pub fn open_oplugin_with_limits(
        path: &Path,
        limits: ArchiveLimits,
    ) -> Result<Self, PluginError> {
        Self::open_oplugin_with_options(path, LoadOptions::default().with_limits(limits))
    }

    /// Opens a `.oplugin` ZIP archive file on disk with explicit [`LoadOptions`].
    pub fn open_oplugin_with_options(
        path: &Path,
        options: LoadOptions,
    ) -> Result<Self, PluginError> {
        let path = std::path::absolute(path)?;
        if path.extension().and_then(|ext| ext.to_str()) != Some("oplugin") {
            return Err(PluginError::InvalidContainer("expected .oplugin archive"));
        }
        let (file, len) = os_dir::open_regular_file_path(&path)?;
        Self::stage_and_index_file(file, len, options)
    }

    /// Opens a `.oplugin` ZIP stream within standard Level 0 / Level 1 `EK3` limits (16 MiB
    /// compressed, 64 MiB uncompressed).
    pub fn from_zip(reader: impl Read) -> Result<Self, PluginError> {
        Self::from_zip_with_options(reader, LoadOptions::standard())
    }

    /// Opens a `.oplugin` ZIP stream with an explicit `EK3` limit ceiling (for example
    /// [`ArchiveLimits::SIDECAR`] for Level 2 streams).
    ///
    /// Caller-supplied limits are always clamped to `EK3` maxima before reading any bytes, and
    /// streams exceeding 16 MiB spill to a private temporary snapshot so RAM never exceeds 16 MiB
    /// before `plugin.toml` confirms Level 2.
    pub fn from_zip_with_limits(
        reader: impl Read,
        limits: ArchiveLimits,
    ) -> Result<Self, PluginError> {
        Self::from_zip_with_options(reader, LoadOptions::default().with_limits(limits))
    }

    /// Opens a `.oplugin` ZIP stream with explicit [`LoadOptions`].
    pub fn from_zip_with_options(
        reader: impl Read,
        options: LoadOptions,
    ) -> Result<Self, PluginError> {
        let ceiling = options.limits.clamp_to_ek3();
        let snapshot = stage_zip_snapshot(reader, ceiling.max_compressed)?;
        Self::index_staged_snapshot(snapshot, ceiling, options.manifest)
    }

    fn stage_and_index_file(
        file: File,
        file_len: u64,
        options: LoadOptions,
    ) -> Result<Self, PluginError> {
        let ceiling = options.limits.clamp_to_ek3();
        if file_len > ceiling.max_compressed {
            return Err(PluginError::ArchiveTooLarge {
                limit: ceiling.max_compressed,
                actual: file_len,
            });
        }
        let snapshot = stage_zip_snapshot(file, ceiling.max_compressed)?;
        Self::index_staged_snapshot(snapshot, ceiling, options.manifest)
    }

    fn index_staged_snapshot(
        snapshot: ZipSnapshot,
        ceiling: ArchiveLimits,
        manifest_options: ManifestOptions,
    ) -> Result<Self, PluginError> {
        let scanned = parse_zip_index(&snapshot, ceiling)?;
        let manifest_entry = scanned
            .files
            .get(MANIFEST_PATH)
            .ok_or_else(|| PluginError::MissingEntry(MANIFEST_PATH.into()))?;
        if manifest_entry.size > MAX_MANIFEST_BYTES {
            return Err(PluginError::EntryTooLarge {
                path: MANIFEST_PATH.into(),
                limit: MAX_MANIFEST_BYTES,
                actual: manifest_entry.size,
            });
        }
        let manifest_zip = manifest_entry
            .zip
            .expect("ZIP manifest entry must carry zip metadata");
        let manifest_limits = ArchiveLimits {
            max_entry_uncompressed: min_u64(ceiling.max_entry_uncompressed, MAX_MANIFEST_BYTES),
            ..ceiling
        };
        let manifest_bytes = read_zip_entry_verified(
            &snapshot,
            manifest_zip,
            MANIFEST_PATH,
            manifest_entry.size,
            manifest_limits,
        )?;
        let manifest = PluginManifest::parse_with_options(
            utf8(MANIFEST_PATH, &manifest_bytes)?,
            manifest_options,
        )?;

        let dir_paths: Vec<&str> = scanned
            .directories
            .iter()
            .map(|(path, _)| path.as_str())
            .collect();
        let effective = enforce_level_limits(
            &manifest,
            ceiling,
            Some(snapshot.len()),
            scanned.total_uncompressed,
            scanned.total_entries,
            &scanned.files,
            &dir_paths,
        )?;

        // Verify every directory entry (0 bytes + CRC + no trailing deflate bytes) and every
        // Deflated file entry using only an 8 KiB stack scratch buffer (zero payload buffering) so
        // padded bombs or corrupt deflate streams fail `open*` before any large allocation.
        for (dir_path, dir_zip) in &scanned.directories {
            let mut discard = |_chunk: &[u8]| {};
            stream_zip_entry_verified(&snapshot, *dir_zip, dir_path, 0, effective, &mut discard)?;
        }
        for (path, entry) in &scanned.files {
            if path == MANIFEST_PATH {
                continue;
            }
            let zip = entry.zip.expect("ZIP entry must carry zip metadata");
            if matches!(zip.method, ZipMethod::Deflated) {
                let mut discard = |_chunk: &[u8]| {};
                stream_zip_entry_verified(
                    &snapshot,
                    zip,
                    path,
                    entry.size,
                    effective,
                    &mut discard,
                )?;
            }
        }

        Ok(Self {
            backing: SourceBacking::Archive(snapshot),
            manifest,
            files: scanned.files,
            limits: effective,
        })
    }

    fn index_directory(
        root: os_dir::AnchoredDir,
        options: LoadOptions,
    ) -> Result<Self, PluginError> {
        let ceiling = options.limits.clamp_to_ek3();
        let scanned = scan_directory(&root, ceiling)?;
        let manifest_entry = scanned
            .files
            .get(MANIFEST_PATH)
            .ok_or_else(|| PluginError::MissingEntry(MANIFEST_PATH.into()))?;
        if manifest_entry.size > MAX_MANIFEST_BYTES {
            return Err(PluginError::EntryTooLarge {
                path: MANIFEST_PATH.into(),
                limit: MAX_MANIFEST_BYTES,
                actual: manifest_entry.size,
            });
        }
        let manifest_file = root.open_file(MANIFEST_PATH)?;
        let manifest_bytes = read_file_entry(
            manifest_file,
            MANIFEST_PATH,
            manifest_entry.size,
            MAX_MANIFEST_BYTES,
        )?;
        let manifest = PluginManifest::parse_with_options(
            utf8(MANIFEST_PATH, &manifest_bytes)?,
            options.manifest,
        )?;
        let dir_paths: Vec<&str> = scanned.directories.iter().map(String::as_str).collect();
        let effective = enforce_level_limits(
            &manifest,
            ceiling,
            None,
            scanned.total_uncompressed,
            scanned.total_entries,
            &scanned.files,
            &dir_paths,
        )?;
        Ok(Self {
            backing: SourceBacking::Directory(root),
            manifest,
            files: scanned.files,
            limits: effective,
        })
    }

    /// Returns whether this source is an unpacked directory or a `.oplugin` ZIP archive.
    pub fn kind(&self) -> PluginSourceKind {
        match &self.backing {
            SourceBacking::Directory(_) => PluginSourceKind::Directory,
            SourceBacking::Archive(_) => PluginSourceKind::ZipArchive,
        }
    }

    /// Returns the validated, canonical [`PluginManifest`] parsed from `plugin.toml`.
    pub fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    /// Returns the effective `EK3` limits enforced on this source.
    pub const fn limits(&self) -> ArchiveLimits {
        self.limits
    }

    /// Returns all indexed file paths in strict bytewise lexicographical order with `/` separators
    /// (`EINV9`).
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// Returns `true` if `path` is an indexed file in this source.
    pub fn contains(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    /// Returns the number of indexed regular files.
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Returns the indexed uncompressed byte size of `path`, if present.
    pub fn entry_size(&self, path: &str) -> Option<u64> {
        self.files.get(path).map(|entry| entry.size)
    }

    /// Reads one file within its indexed size and expansion-ratio reservation.
    pub fn read(&self, path: &str) -> Result<Vec<u8>, PluginError> {
        check_relative_path(path, self.limits.max_path_depth)?;
        let entry = self
            .files
            .get(path)
            .ok_or_else(|| PluginError::MissingEntry(path.into()))?;
        match (&self.backing, entry.zip) {
            (SourceBacking::Directory(root), None) => {
                let file = root.open_file(path)?;
                read_file_entry(file, path, entry.size, self.limits.max_entry_uncompressed)
            }
            (SourceBacking::Archive(snapshot), Some(zip)) => {
                read_zip_entry_verified(snapshot, zip, path, entry.size, self.limits)
            }
            _ => unreachable!("entries are indexed with their source backing"),
        }
    }

    /// Streams one file's validated bytes into `sink` without buffering the whole entry in memory.
    fn stream_entry(&self, path: &str, sink: &mut impl FnMut(&[u8])) -> Result<u64, PluginError> {
        check_relative_path(path, self.limits.max_path_depth)?;
        let entry = self
            .files
            .get(path)
            .ok_or_else(|| PluginError::MissingEntry(path.into()))?;
        match (&self.backing, entry.zip) {
            (SourceBacking::Directory(root), None) => {
                let file = root.open_file(path)?;
                stream_file_bounded(
                    file,
                    path,
                    entry.size,
                    self.limits.max_entry_uncompressed,
                    sink,
                )
            }
            (SourceBacking::Archive(snapshot), Some(zip)) => {
                stream_zip_entry_verified(snapshot, zip, path, entry.size, self.limits, sink)
            }
            _ => unreachable!("entries are indexed with their source backing"),
        }
    }

    /// Verifies that every entry point and bundle asset declared in `plugin.toml` exists (`ED8`).
    pub fn verify_layout(&self) -> Result<(), PluginError> {
        if !self.files.contains_key(MANIFEST_PATH) {
            return Err(PluginError::MissingEntry(MANIFEST_PATH.into()));
        }
        let bundles = &self.manifest.contributions.bundles;
        for path in bundles
            .parts
            .iter()
            .chain(&bundles.themes)
            .chain(&bundles.templates)
            .chain(&bundles.keymaps)
        {
            if !self.files.contains_key(path) {
                return Err(PluginError::MissingEntry(path.clone()));
            }
        }
        if let Some(wasm_path) = self.manifest.wasm_module_path()
            && !self.files.contains_key(wasm_path)
        {
            return Err(PluginError::MissingEntry(wasm_path.to_owned()));
        }
        if let Some(sidecar) = &self.manifest.sidecar {
            for (target, exe) in &sidecar.targets {
                let path = format!("bin/{target}/{exe}");
                if !self.files.contains_key(&path) {
                    return Err(PluginError::MissingEntry(path));
                }
            }
        }
        Ok(())
    }

    /// Verifies the declared layout and streams every indexed file to check size, actual deflate
    /// consumption ratio and CRC integrity, returning the canonical [`Sha256Digest`] of the entire
    /// plugin tree.
    pub fn verify_all(&self) -> Result<Sha256Digest, PluginError> {
        self.verify_layout()?;
        self.tree_digest()
    }

    /// Returns the raw SHA-256 digest of the immutable staged `.oplugin` archive bytes, or
    /// `Ok(None)` when backed by an unpacked directory.
    pub fn archive_digest(&self) -> Result<Option<Sha256Digest>, PluginError> {
        match &self.backing {
            SourceBacking::Directory(_) => Ok(None),
            SourceBacking::Archive(snapshot) => Ok(Some(snapshot.archive_digest())),
        }
    }

    /// Computes the canonical, order-independent SHA-256 digest over every file in the plugin
    /// tree (`EINV9`).
    ///
    /// Produces the exact same digest whether loaded from an unpacked directory or a packed
    /// `.oplugin` archive regardless of OS, timestamps, ZIP entry order or compression method.
    pub fn tree_digest(&self) -> Result<Sha256Digest, PluginError> {
        let mut hasher = Sha256::new();
        hasher.update(TREE_HASH_DOMAIN);
        hasher.update((self.files.len() as u64).to_le_bytes());
        for (path, entry) in &self.files {
            hasher.update((path.len() as u64).to_le_bytes());
            hasher.update(path.as_bytes());
            hasher.update(entry.size.to_le_bytes());
            self.stream_entry(path, &mut |chunk| hasher.update(chunk))?;
        }
        Ok(Sha256Digest(hasher.finalize().into()))
    }

    /// Computes the canonical SHA-256 digest of a directory subtree (for example
    /// `"bin/linux-x86_64"` for Level 2 sidecar pinning, `ED7`, `EINV8`).
    ///
    /// File paths are hashed relative to `prefix`, so `source.subtree_digest("bin/linux-x86_64")`
    /// produces the exact same digest as [`hash_directory_tree`] on the staged cache directory
    /// `<cache_dir>/omnia/trusted-bin/<sha256>/`.
    pub fn subtree_digest(&self, prefix: &str) -> Result<Sha256Digest, PluginError> {
        let prefix = prefix.trim_end_matches('/');
        check_relative_path(prefix, self.limits.max_path_depth)?;
        let dir_prefix = format!("{prefix}/");
        let matched: Vec<(&str, &str, u64)> = self
            .files
            .iter()
            .filter_map(|(path, entry)| {
                let rel = path.strip_prefix(&dir_prefix)?;
                Some((path.as_str(), rel, entry.size))
            })
            .collect();
        if matched.is_empty() {
            return Err(PluginError::MissingEntry(prefix.to_owned()));
        }
        let mut hasher = Sha256::new();
        hasher.update(TREE_HASH_DOMAIN);
        hasher.update((matched.len() as u64).to_le_bytes());
        for (full_path, rel_path, size) in matched {
            hasher.update((rel_path.len() as u64).to_le_bytes());
            hasher.update(rel_path.as_bytes());
            hasher.update(size.to_le_bytes());
            self.stream_entry(full_path, &mut |chunk| hasher.update(chunk))?;
        }
        Ok(Sha256Digest(hasher.finalize().into()))
    }
}

/// Computes the canonical SHA-256 digest of any regular directory tree on disk (`ED7`, `EINV8`,
/// `EINV9`), using handle-anchored traversal that refuses symlinks/junctions and enforces `EK3`
/// path/count/size limits.
///
/// The encoding matches [`PluginSource::tree_digest`] and [`PluginSource::subtree_digest`] byte
/// for byte.
pub fn hash_directory_tree(dir: &Path) -> Result<Sha256Digest, PluginError> {
    let root_path = std::path::absolute(dir)?;
    let root = os_dir::AnchoredDir::open(&root_path)?;
    let limits = ArchiveLimits::SIDECAR;
    let scanned = scan_directory(&root, limits)?;
    if scanned.files.is_empty() {
        return Err(PluginError::MissingEntry(root_path.display().to_string()));
    }
    let mut hasher = Sha256::new();
    hasher.update(TREE_HASH_DOMAIN);
    hasher.update((scanned.files.len() as u64).to_le_bytes());
    for (path, entry) in &scanned.files {
        hasher.update((path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update(entry.size.to_le_bytes());
        let file = root.open_file(path)?;
        stream_file_bounded(
            file,
            path,
            entry.size,
            limits.max_entry_uncompressed,
            &mut |chunk| hasher.update(chunk),
        )?;
    }
    Ok(Sha256Digest(hasher.finalize().into()))
}

/// Packs a validated plugin directory into a deterministic `.oplugin` ZIP archive (`ED8`, `EINV9`).
///
/// Rejects reserved plugin IDs (`EK2`) by default and refuses to overwrite an existing output
/// path or follow links.
pub fn pack_oplugin(dir: &Path, out_path: &Path) -> Result<PackSummary, PluginError> {
    pack_oplugin_with_options(dir, out_path, LoadOptions::default())
}

/// Packs a validated plugin directory into a deterministic `.oplugin` ZIP archive under explicit
/// [`LoadOptions`] (enforcing caller-supplied clamped limits and reserved-ID policy through both
/// packing and post-pack verification).
pub fn pack_oplugin_with_options(
    dir: &Path,
    out_path: &Path,
    options: LoadOptions,
) -> Result<PackSummary, PluginError> {
    if out_path.extension().and_then(|ext| ext.to_str()) != Some("oplugin") {
        return Err(PluginError::InvalidContainer(
            "output extension must be .oplugin",
        ));
    }
    let source = PluginSource::open_dir_with_options(dir, options)?;
    let (bytes, summary) = pack_oplugin_bytes(&source)?;
    write_pack(out_path, &bytes)?;
    Ok(summary)
}

/// Deterministically packs an open [`PluginSource`] into `.oplugin` ZIP bytes (`EINV9`), honoring
/// the source's effective (clamped) `ArchiveLimits`.
pub fn pack_oplugin_bytes(source: &PluginSource) -> Result<(Vec<u8>, PackSummary), PluginError> {
    source.verify_layout()?;
    let limits = source
        .limits
        .clamp_to_ek3()
        .tighten(source.manifest.level.archive_limits());
    let executables: BTreeSet<String> = source
        .manifest
        .sidecar
        .as_ref()
        .map(|s| {
            s.targets
                .iter()
                .map(|(target, exe)| format!("bin/{target}/{exe}"))
                .collect()
        })
        .unwrap_or_default();

    let mut writer = ZipWriter::new(ArchiveBuffer::new(limits.max_compressed));
    for path in source.paths() {
        let bytes = source.read(path)?;
        let mode = if executables.contains(path) {
            0o755
        } else {
            0o644
        };
        let options = SimpleFileOptions::default()
            .last_modified_time(DateTime::default())
            .unix_permissions(mode);
        let mut file = PreparedZipFile::from_data(
            path,
            options.compression_method(CompressionMethod::Deflated),
            &bytes,
        )?;
        if file.compressed_size() >= file.uncompressed_size()
            || file.uncompressed_size() > file.compressed_size().saturating_mul(limits.max_ratio)
        {
            file = PreparedZipFile::from_data(
                path,
                options.compression_method(CompressionMethod::Stored),
                &bytes,
            )?;
        }
        writer
            .add_prepared_file(file)
            .map_err(|error| pack_error(error, limits.max_compressed))?;
    }
    let bytes = writer
        .finish()
        .map_err(|error| pack_error(error, limits.max_compressed))?
        .into_inner();
    let archive_bytes = bytes.len() as u64;
    let archive_digest = sha256_bytes(&bytes);
    let reopen_opts = LoadOptions::default()
        .with_limits(limits)
        .with_allow_reserved_ids(source.manifest.id.is_reserved());
    let reopened = PluginSource::from_zip_with_options(bytes.as_slice(), reopen_opts)?;
    let tree_digest = reopened.verify_all()?;
    let summary = PackSummary {
        manifest: reopened.manifest,
        archive_digest,
        tree_digest,
        file_count: reopened.files.len(),
        archive_bytes,
    };
    Ok((bytes, summary))
}

/// Validates a relative plugin path against `EK3` rules (UTF-8, `/` only, no `..`, no leading `/`,
/// no backslashes, no drive/stream `:`, no control chars, length <= `MAX_PATH_BYTES`,
/// depth <= `max_depth`).
pub(crate) fn check_relative_path(path: &str, max_depth: usize) -> Result<(), PluginError> {
    if path.len() > MAX_PATH_BYTES {
        let preview: String = path.chars().take(64).collect();
        return Err(PluginError::UnsafePath(format!(
            "{preview}... (length {} exceeds {MAX_PATH_BYTES} bytes)",
            path.len()
        )));
    }
    if path.is_empty() || path.contains(['\\', ':', '\0']) || path.chars().any(char::is_control) {
        return Err(PluginError::UnsafePath(path.into()));
    }
    let mut depth = 0usize;
    for component in path.split('/') {
        if matches!(component, "" | "." | "..") {
            return Err(PluginError::UnsafePath(path.into()));
        }
        depth += 1;
    }
    if depth > max_depth {
        return Err(PluginError::PathTooDeep {
            path: path.into(),
            depth,
            max: max_depth,
        });
    }
    Ok(())
}

/// Stages an untrusted ZIP stream into an immutable private snapshot while computing its SHA-256
/// digest in a single streaming pass.
///
/// Up to `MAX_ARCHIVE_STANDARD` (16 MiB) stays in memory; larger streams (allowed only when
/// `max_compressed > 16 MiB` for Level 2) spill into an exclusive/unlinked private temp file so
/// RAM stays bounded before `plugin.toml` confirms Level 2.
fn stage_zip_snapshot(
    mut reader: impl Read,
    max_compressed: u64,
) -> Result<ZipSnapshot, PluginError> {
    let mem_cap = min_u64(max_compressed, MAX_ARCHIVE_STANDARD);
    let mut hasher = Sha256::new();
    let mut in_mem = Vec::<u8>::new();
    let mut spilled: Option<File> = None;
    let mut total = 0u64;
    let mut chunk = [0u8; 8192];

    loop {
        let remaining_plus_one = (max_compressed - total).saturating_add(1);
        let request = (chunk.len() as u64).min(remaining_plus_one) as usize;
        let count = match reader.read(&mut chunk[..request]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            break;
        }
        let next_total = total.saturating_add(count as u64);
        if next_total > max_compressed {
            return Err(PluginError::ArchiveTooLarge {
                limit: max_compressed,
                actual: next_total,
            });
        }
        let slice = &chunk[..count];
        hasher.update(slice);
        if let Some(file) = spilled.as_mut() {
            file.write_all(slice)?;
        } else if next_total <= mem_cap {
            let end = in_mem.len() + count;
            if end > in_mem.capacity() {
                let cap_limit = usize::try_from(mem_cap).unwrap_or(usize::MAX);
                let capacity = (in_mem.capacity().saturating_mul(2))
                    .max(end)
                    .min(cap_limit);
                in_mem.reserve_exact(capacity - in_mem.len());
            }
            in_mem.extend_from_slice(slice);
        } else {
            let mut temp = create_private_temp_file()?;
            temp.write_all(&in_mem)?;
            temp.write_all(slice)?;
            in_mem = Vec::new();
            spilled = Some(temp);
        }
        total = next_total;
    }

    let archive_digest = Sha256Digest(hasher.finalize().into());
    match spilled {
        Some(mut file) => {
            file.flush()?;
            file.seek(SeekFrom::Start(0))?;
            Ok(ZipSnapshot::TempFile {
                file: Mutex::new(file),
                len: total,
                archive_digest,
            })
        }
        None => Ok(ZipSnapshot::Bytes {
            raw: in_mem.into(),
            archive_digest,
        }),
    }
}

/// Creates a private, owner-only/exclusive temporary file that the OS automatically removes on
/// handle close (unlinked immediately on Unix, propagating unlink errors; `FILE_FLAG_DELETE_ON_CLOSE`
/// + `share_mode(0)` on Windows).
fn create_private_temp_file() -> io::Result<File> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let temp_dir = std::env::temp_dir();
    let pid = std::process::id();
    for _ in 0..1024 {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = temp_dir.join(format!("omnia-plugin-stage-{pid}-{seq}.tmp"));
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE,
            };
            options
                .share_mode(0)
                .custom_flags(FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE);
        }
        match options.open(&path) {
            Ok(file) => {
                #[cfg(unix)]
                {
                    if let Err(error) = fs::remove_file(&path) {
                        drop(file);
                        let _ = fs::remove_file(&path);
                        return Err(error);
                    }
                }
                return Ok(file);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to allocate unique private staging file",
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrieKind {
    Dir,
    ExplicitDir,
    File,
}

struct TrieNode {
    exact: String,
    kind: TrieKind,
}

/// Component trie tracking Unicode case-folded path components with a hard total-path-byte budget
/// (`EINV10`). Stores each unique component once rather than duplicating full prefix strings at
/// every depth, rejecting case-insensitive duplicates and file/directory conflicts (`assets` vs
/// `Assets/sub`, `Ä` vs `ä/sub`) in any entry order.
#[derive(Default)]
struct PathRegistry {
    nodes: Vec<TrieNode>,
    edges: BTreeMap<(u32, String), u32>,
    total_path_bytes: usize,
}

impl PathRegistry {
    fn register(&mut self, path: &str, is_dir: bool) -> Result<(), PluginError> {
        if path.len() > MAX_PATH_BYTES {
            let preview: String = path.chars().take(64).collect();
            return Err(PluginError::UnsafePath(format!(
                "{preview}... (length {} exceeds {MAX_PATH_BYTES} bytes)",
                path.len()
            )));
        }
        let next_total = self
            .total_path_bytes
            .checked_add(path.len())
            .filter(|&total| total <= MAX_TOTAL_PATH_BYTES)
            .ok_or_else(|| PluginError::TotalTooLarge {
                limit: MAX_TOTAL_PATH_BYTES as u64,
                actual: self.total_path_bytes.saturating_add(path.len()) as u64,
            })?;
        self.total_path_bytes = next_total;

        let mut parent_id = 0u32;
        let mut components = path.split('/').peekable();
        while let Some(comp) = components.next() {
            let is_last = components.peek().is_none();
            let folded = comp.to_lowercase();
            let key = (parent_id, folded);
            if let Some(&node_id) = self.edges.get(&key) {
                let node = &mut self.nodes[node_id as usize - 1];
                if !is_last {
                    if node.kind == TrieKind::File || node.exact != comp {
                        return Err(PluginError::DuplicatePath(path.into()));
                    }
                    parent_id = node_id;
                } else if is_dir {
                    if node.kind != TrieKind::Dir || node.exact != comp {
                        return Err(PluginError::DuplicatePath(path.into()));
                    }
                    node.kind = TrieKind::ExplicitDir;
                } else {
                    return Err(PluginError::DuplicatePath(path.into()));
                }
            } else {
                let kind = if !is_last {
                    TrieKind::Dir
                } else if is_dir {
                    TrieKind::ExplicitDir
                } else {
                    TrieKind::File
                };
                let node_id = u32::try_from(self.nodes.len() + 1)
                    .map_err(|_| PluginError::TooManyEntries { limit: MAX_ENTRIES })?;
                self.nodes.push(TrieNode {
                    exact: comp.to_owned(),
                    kind,
                });
                self.edges.insert(key, node_id);
                parent_id = node_id;
            }
        }
        Ok(())
    }
}

struct ScannedZip {
    files: BTreeMap<String, Entry>,
    directories: Vec<(String, ZipEntry)>,
    total_uncompressed: u64,
    total_entries: usize,
}

const SIG_LFH: [u8; 4] = *b"PK\x03\x04";
const SIG_CDH: [u8; 4] = *b"PK\x01\x02";
const SIG_EOCD: [u8; 4] = *b"PK\x05\x06";
const SIG_DATA_DESC: [u8; 4] = *b"PK\x07\x08";
const SIG_ZIP64_EOCD: [u8; 4] = *b"PK\x06\x06";
const SIG_ZIP64_LOCATOR: [u8; 4] = *b"PK\x06\x07";
const MAX_EOCD_SEARCH: u64 = 22 + 65_535;
const U16_SENTINEL: u16 = 0xFFFF;
const U32_SENTINEL: u32 = 0xFFFF_FFFF;

fn invalid_zip(msg: &'static str) -> PluginError {
    PluginError::Zip(ZipError::InvalidArchive(Cow::Borrowed(msg)))
}

fn read_u16_le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn read_u64_le(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ])
}

struct CentralDirLocation {
    total_entries: u64,
    cd_offset: u64,
    cd_size: u64,
}

fn locate_central_directory(snapshot: &ZipSnapshot) -> Result<CentralDirLocation, PluginError> {
    let file_len = snapshot.len();
    if file_len < 22 {
        return Err(invalid_zip("archive too short to contain ZIP EOCD"));
    }
    let tail_len = file_len.min(MAX_EOCD_SEARCH) as usize;
    let tail_start = file_len - tail_len as u64;
    let mut tail = vec![0u8; tail_len];
    snapshot.read_exact_at(tail_start, &mut tail)?;

    let mut found = None;
    for pos in (0..=tail_len - 22).rev() {
        if tail[pos..pos + 4] == SIG_EOCD {
            let comment_len = usize::from(read_u16_le(&tail, pos + 20));
            if pos + 22 + comment_len == tail_len {
                found = Some(pos);
                break;
            }
        }
    }
    let eocd_pos = found.ok_or_else(|| invalid_zip("missing ZIP end of central directory"))?;
    let eocd = &tail[eocd_pos..eocd_pos + 22];
    let eocd_offset = tail_start + eocd_pos as u64;

    let disk_num = read_u16_le(eocd, 4);
    let cd_disk = read_u16_le(eocd, 6);
    let entries_disk = read_u16_le(eocd, 8);
    let entries_total = read_u16_le(eocd, 10);
    let cd_size32 = read_u32_le(eocd, 12);
    let cd_offset32 = read_u32_le(eocd, 16);

    let needs_zip64 = disk_num == U16_SENTINEL
        || cd_disk == U16_SENTINEL
        || entries_disk == U16_SENTINEL
        || entries_total == U16_SENTINEL
        || cd_size32 == U32_SENTINEL
        || cd_offset32 == U32_SENTINEL;

    let has_zip64_locator = if eocd_offset >= 20 {
        let mut sig = [0u8; 4];
        snapshot.read_exact_at(eocd_offset - 20, &mut sig)?;
        sig == SIG_ZIP64_LOCATOR
    } else {
        false
    };

    if has_zip64_locator {
        let mut locator = [0u8; 20];
        snapshot.read_exact_at(eocd_offset - 20, &mut locator)?;
        let z64_disk = read_u32_le(&locator, 4);
        let z64_offset = read_u64_le(&locator, 8);
        let total_disks = read_u32_le(&locator, 16);
        if z64_disk != 0 || total_disks != 1 {
            return Err(invalid_zip("multi-disk ZIP64 archives are not supported"));
        }
        let locator_offset = eocd_offset - 20;
        let z64_end_min = z64_offset
            .checked_add(56)
            .ok_or_else(|| invalid_zip("ZIP64 EOCD offset overflow"))?;
        if z64_end_min > locator_offset {
            return Err(invalid_zip("ZIP64 EOCD lies past locator"));
        }
        let mut z64 = [0u8; 56];
        snapshot.read_exact_at(z64_offset, &mut z64)?;
        if z64[0..4] != SIG_ZIP64_EOCD {
            return Err(invalid_zip("invalid ZIP64 EOCD signature"));
        }
        let record_size = read_u64_le(&z64, 4);
        if record_size < 44
            || z64_offset
                .checked_add(12)
                .and_then(|v| v.checked_add(record_size))
                .is_none_or(|end| end > locator_offset)
        {
            return Err(invalid_zip("invalid ZIP64 EOCD size"));
        }
        let z64_disk_num = read_u32_le(&z64, 16);
        let z64_cd_disk = read_u32_le(&z64, 20);
        let z64_entries_disk = read_u64_le(&z64, 24);
        let z64_entries_total = read_u64_le(&z64, 32);
        let z64_cd_size = read_u64_le(&z64, 40);
        let z64_cd_offset = read_u64_le(&z64, 48);
        if z64_disk_num != 0 || z64_cd_disk != 0 || z64_entries_disk != z64_entries_total {
            return Err(invalid_zip("inconsistent ZIP64 disk or entry counts"));
        }
        // Any non-sentinel legacy EOCD field must agree with its ZIP64 EOCD counterpart.
        if (disk_num != U16_SENTINEL && u32::from(disk_num) != z64_disk_num)
            || (cd_disk != U16_SENTINEL && u32::from(cd_disk) != z64_cd_disk)
            || (entries_disk != U16_SENTINEL && u64::from(entries_disk) != z64_entries_disk)
            || (entries_total != U16_SENTINEL && u64::from(entries_total) != z64_entries_total)
            || (cd_size32 != U32_SENTINEL && u64::from(cd_size32) != z64_cd_size)
            || (cd_offset32 != U32_SENTINEL && u64::from(cd_offset32) != z64_cd_offset)
        {
            return Err(invalid_zip(
                "legacy EOCD fields disagree with ZIP64 EOCD record",
            ));
        }
        let cd_end = z64_cd_offset
            .checked_add(z64_cd_size)
            .ok_or_else(|| invalid_zip("ZIP64 central directory overflow"))?;
        if cd_end > z64_offset {
            return Err(invalid_zip("ZIP64 central directory overlaps EOCD"));
        }
        Ok(CentralDirLocation {
            total_entries: z64_entries_total,
            cd_offset: z64_cd_offset,
            cd_size: z64_cd_size,
        })
    } else if needs_zip64 {
        Err(invalid_zip("missing ZIP64 EOCD locator"))
    } else {
        if disk_num != 0 || cd_disk != 0 || entries_disk != entries_total {
            return Err(invalid_zip("multi-disk or inconsistent ZIP EOCD"));
        }
        let cd_offset = u64::from(cd_offset32);
        let cd_size = u64::from(cd_size32);
        let cd_end = cd_offset
            .checked_add(cd_size)
            .ok_or_else(|| invalid_zip("ZIP central directory overflow"))?;
        if cd_end > eocd_offset {
            return Err(invalid_zip("ZIP central directory overlaps EOCD"));
        }
        Ok(CentralDirLocation {
            total_entries: u64::from(entries_total),
            cd_offset,
            cd_size,
        })
    }
}

struct Zip64Extra {
    uncompressed: Option<u64>,
    compressed: Option<u64>,
    local_header_offset: Option<u64>,
    disk_start: Option<u32>,
}

fn parse_zip64_extra(
    extra: &[u8],
    need_uncomp: bool,
    need_comp: bool,
    need_offset: bool,
    need_disk: bool,
) -> Result<Zip64Extra, PluginError> {
    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let id = read_u16_le(extra, pos);
        let size = usize::from(read_u16_le(extra, pos + 2));
        pos += 4;
        let end = pos
            .checked_add(size)
            .ok_or_else(|| invalid_zip("ZIP extra field overflow"))?;
        if end > extra.len() {
            return Err(invalid_zip("truncated ZIP extra field"));
        }
        if id == 0x0001 {
            let block = &extra[pos..end];
            let mut cur = 0usize;
            let uncompressed = if need_uncomp {
                if cur + 8 > block.len() {
                    return Err(invalid_zip("truncated ZIP64 uncompressed size"));
                }
                let v = read_u64_le(block, cur);
                cur += 8;
                Some(v)
            } else {
                None
            };
            let compressed = if need_comp {
                if cur + 8 > block.len() {
                    return Err(invalid_zip("truncated ZIP64 compressed size"));
                }
                let v = read_u64_le(block, cur);
                cur += 8;
                Some(v)
            } else {
                None
            };
            let local_header_offset = if need_offset {
                if cur + 8 > block.len() {
                    return Err(invalid_zip("truncated ZIP64 local header offset"));
                }
                let v = read_u64_le(block, cur);
                cur += 8;
                Some(v)
            } else {
                None
            };
            let disk_start = if need_disk {
                if cur + 4 > block.len() {
                    return Err(invalid_zip("truncated ZIP64 disk start"));
                }
                Some(read_u32_le(block, cur))
            } else {
                None
            };
            return Ok(Zip64Extra {
                uncompressed,
                compressed,
                local_header_offset,
                disk_start,
            });
        }
        pos = end;
    }
    Err(invalid_zip("missing required ZIP64 extra field"))
}

/// Parses EOCD, Central Directory, and every Local File Header in ONE bounded pass over the
/// immutable snapshot, enforcing `max_entries` before allocating any entry index.
fn parse_zip_index(
    snapshot: &ZipSnapshot,
    limits: ArchiveLimits,
) -> Result<ScannedZip, PluginError> {
    let cd = locate_central_directory(snapshot)?;
    if cd.total_entries > limits.max_entries as u64 {
        return Err(PluginError::TooManyEntries {
            limit: limits.max_entries,
        });
    }
    let total_entries = cd.total_entries as usize;
    let cd_end = cd.cd_offset + cd.cd_size;
    let mut cursor = cd.cd_offset;

    let mut files = BTreeMap::new();
    let mut directories = Vec::new();
    let mut local_spans: Vec<(u64, u64)> = Vec::with_capacity(total_entries);
    let mut registry = PathRegistry::default();
    let mut total_uncompressed = 0u64;

    for _ in 0..total_entries {
        if cursor.checked_add(46).is_none_or(|end| end > cd_end) {
            return Err(invalid_zip("truncated ZIP central directory header"));
        }
        let mut hdr = [0u8; 46];
        snapshot.read_exact_at(cursor, &mut hdr)?;
        if hdr[0..4] != SIG_CDH {
            return Err(invalid_zip(
                "invalid ZIP central directory header signature",
            ));
        }
        cursor += 46;

        let version_made_by = read_u16_le(&hdr, 4);
        let host_os = (version_made_by >> 8) as u8;
        let flags = read_u16_le(&hdr, 8);
        let method_raw = read_u16_le(&hdr, 10);
        let crc32 = read_u32_le(&hdr, 16);
        let comp32 = read_u32_le(&hdr, 20);
        let uncomp32 = read_u32_le(&hdr, 24);
        let name_len = usize::from(read_u16_le(&hdr, 28));
        let extra_len = usize::from(read_u16_le(&hdr, 30));
        let comment_len = usize::from(read_u16_le(&hdr, 32));
        let disk_start16 = read_u16_le(&hdr, 34);
        let external_attr = read_u32_le(&hdr, 38);
        let lfh_offset32 = read_u32_le(&hdr, 42);

        let var_len = (name_len as u64) + (extra_len as u64) + (comment_len as u64);
        if cursor.checked_add(var_len).is_none_or(|end| end > cd_end) {
            return Err(invalid_zip("truncated ZIP central directory variable data"));
        }
        if name_len > MAX_PATH_BYTES + 1 {
            return Err(PluginError::UnsafePath(format!(
                "ZIP entry filename length {name_len} exceeds {MAX_PATH_BYTES} bytes"
            )));
        }

        let mut name_raw = vec![0u8; name_len];
        snapshot.read_exact_at(cursor, &mut name_raw)?;
        cursor += name_len as u64;

        let mut extra_raw = vec![0u8; extra_len];
        snapshot.read_exact_at(cursor, &mut extra_raw)?;
        cursor += extra_len as u64;
        cursor += comment_len as u64;

        let need_uncomp = uncomp32 == U32_SENTINEL;
        let need_comp = comp32 == U32_SENTINEL;
        let need_offset = lfh_offset32 == U32_SENTINEL;
        let need_disk = disk_start16 == U16_SENTINEL;
        let cd_uses_zip64 = need_uncomp || need_comp || need_offset || need_disk;
        let (uncompressed_size, compressed_size, local_header_offset, disk_start) = if cd_uses_zip64
        {
            let z64 =
                parse_zip64_extra(&extra_raw, need_uncomp, need_comp, need_offset, need_disk)?;
            (
                z64.uncompressed.unwrap_or(u64::from(uncomp32)),
                z64.compressed.unwrap_or(u64::from(comp32)),
                z64.local_header_offset.unwrap_or(u64::from(lfh_offset32)),
                z64.disk_start.unwrap_or(u32::from(disk_start16)),
            )
        } else {
            (
                u64::from(uncomp32),
                u64::from(comp32),
                u64::from(lfh_offset32),
                u32::from(disk_start16),
            )
        };
        if disk_start != 0 {
            return Err(invalid_zip("multi-disk ZIP entry is not supported"));
        }

        let raw_name = utf8("ZIP entry name", &name_raw)?;
        let is_dir = raw_name.ends_with('/');
        let path = if is_dir {
            raw_name.strip_suffix('/').unwrap_or(raw_name)
        } else {
            raw_name
        };
        check_relative_path(path, limits.max_path_depth)?;

        let unix_mode = if host_os == 3 {
            Some(external_attr >> 16)
        } else {
            None
        };
        if unix_mode.is_some_and(|mode| (mode & 0o170000) == 0o120000) {
            return Err(PluginError::Link(path.into()));
        }
        registry.register(path, is_dir)?;
        if flags & 0x0001 != 0 {
            return Err(PluginError::InvalidContainer(
                "encrypted ZIP entries are not supported",
            ));
        }
        let method = match method_raw {
            0 => ZipMethod::Stored,
            8 => ZipMethod::Deflated,
            _ => {
                return Err(PluginError::InvalidContainer(
                    "unsupported ZIP compression method",
                ));
            }
        };
        if unix_mode.is_some_and(|mode| {
            let class = mode & 0o170000;
            class != 0 && class != if is_dir { 0o040000 } else { 0o100000 }
        }) {
            return Err(PluginError::InvalidContainer("unsupported ZIP entry type"));
        }

        check_size(path, uncompressed_size, &mut total_uncompressed, limits)?;
        if matches!(method, ZipMethod::Stored) && uncompressed_size != compressed_size {
            return Err(PluginError::SizeMismatch(path.into()));
        }
        if uncompressed_size > compressed_size.saturating_mul(limits.max_ratio) {
            return Err(PluginError::ExpansionRatio {
                path: path.into(),
                max_ratio: limits.max_ratio,
            });
        }

        // Validate matching Local File Header, optional data descriptor, and record span.
        let (data_offset, record_end) = validate_local_header(
            snapshot,
            cd.cd_offset,
            &CdEntryMeta {
                lfh_offset: local_header_offset,
                name: &name_raw,
                flags,
                method: method_raw,
                crc32,
                compressed: compressed_size,
                uncompressed: uncompressed_size,
                uses_zip64: cd_uses_zip64
                    || compressed_size > u64::from(u32::MAX)
                    || uncompressed_size > u64::from(u32::MAX),
            },
        )?;
        local_spans.push((local_header_offset, record_end));

        let zip_entry = ZipEntry {
            data_offset,
            compressed: compressed_size,
            crc32,
            method,
        };
        if is_dir {
            if uncompressed_size != 0 {
                return Err(PluginError::SizeMismatch(path.into()));
            }
            directories.push((path.to_owned(), zip_entry));
        } else {
            files.insert(
                path.to_owned(),
                Entry {
                    size: uncompressed_size,
                    zip: Some(zip_entry),
                },
            );
        }
    }

    if cursor != cd_end {
        return Err(invalid_zip(
            "trailing bytes in ZIP central directory after declared entries",
        ));
    }

    // Refuse overlapping local records or any record extending past the Central Directory start.
    local_spans.sort_unstable_by_key(|&(start, _)| start);
    for &(start, end) in &local_spans {
        if start >= end || end > cd.cd_offset {
            return Err(invalid_zip("invalid ZIP local record span"));
        }
    }
    for pair in local_spans.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(invalid_zip("overlapping ZIP local file records"));
        }
    }

    Ok(ScannedZip {
        files,
        directories,
        total_uncompressed,
        total_entries,
    })
}

struct CdEntryMeta<'a> {
    lfh_offset: u64,
    name: &'a [u8],
    flags: u16,
    method: u16,
    crc32: u32,
    compressed: u64,
    uncompressed: u64,
    uses_zip64: bool,
}

fn validate_local_header(
    snapshot: &ZipSnapshot,
    cd_offset: u64,
    cd: &CdEntryMeta<'_>,
) -> Result<(u64, u64), PluginError> {
    if cd
        .lfh_offset
        .checked_add(30)
        .is_none_or(|end| end > cd_offset)
    {
        return Err(invalid_zip(
            "ZIP local file header overlaps central directory",
        ));
    }
    let mut lfh = [0u8; 30];
    snapshot.read_exact_at(cd.lfh_offset, &mut lfh)?;
    if lfh[0..4] != SIG_LFH {
        return Err(invalid_zip("invalid ZIP local file header signature"));
    }
    let lfh_flags = read_u16_le(&lfh, 6);
    let lfh_method = read_u16_le(&lfh, 8);
    let lfh_crc32 = read_u32_le(&lfh, 14);
    let lfh_comp32 = read_u32_le(&lfh, 18);
    let lfh_uncomp32 = read_u32_le(&lfh, 22);
    let lfh_name_len = usize::from(read_u16_le(&lfh, 26));
    let lfh_extra_len = usize::from(read_u16_le(&lfh, 28));

    if lfh_flags & 0x0001 != 0 {
        return Err(PluginError::InvalidContainer(
            "encrypted ZIP entries are not supported",
        ));
    }
    if lfh_flags != cd.flags {
        return Err(invalid_zip(
            "ZIP local header flags disagree with central directory",
        ));
    }
    if lfh_method != cd.method {
        return Err(invalid_zip(
            "ZIP local header compression method disagrees with central directory",
        ));
    }
    if lfh_name_len != cd.name.len() {
        return Err(invalid_zip(
            "ZIP local header filename length disagrees with central directory",
        ));
    }

    let name_offset = cd.lfh_offset + 30;
    let extra_offset = name_offset
        .checked_add(lfh_name_len as u64)
        .ok_or_else(|| invalid_zip("ZIP local header overflow"))?;
    let data_offset = extra_offset
        .checked_add(lfh_extra_len as u64)
        .ok_or_else(|| invalid_zip("ZIP local header overflow"))?;
    let data_end = data_offset
        .checked_add(cd.compressed)
        .ok_or_else(|| invalid_zip("ZIP entry payload overflow"))?;
    if data_end > cd_offset {
        return Err(invalid_zip("ZIP entry payload overlaps central directory"));
    }

    let mut lfh_name = vec![0u8; lfh_name_len];
    snapshot.read_exact_at(name_offset, &mut lfh_name)?;
    if lfh_name != cd.name {
        return Err(invalid_zip(
            "ZIP local header filename disagrees with central directory",
        ));
    }

    let has_data_descriptor = lfh_flags & 0x0008 != 0;
    let record_end = if has_data_descriptor {
        if lfh_crc32 != 0 || lfh_comp32 != 0 || lfh_uncomp32 != 0 {
            return Err(invalid_zip(
                "ZIP local header with data descriptor must zero crc and sizes",
            ));
        }
        let lfh_has_zip64 = if lfh_extra_len > 0 {
            let mut lfh_extra = vec![0u8; lfh_extra_len];
            snapshot.read_exact_at(extra_offset, &mut lfh_extra)?;
            extra_contains_zip64(&lfh_extra)?
        } else {
            false
        };
        validate_data_descriptor(
            snapshot,
            data_end,
            cd_offset,
            cd,
            cd.uses_zip64 || lfh_has_zip64,
        )?
    } else {
        let (lfh_uncomp, lfh_comp) = if lfh_uncomp32 == U32_SENTINEL || lfh_comp32 == U32_SENTINEL {
            let mut lfh_extra = vec![0u8; lfh_extra_len];
            snapshot.read_exact_at(extra_offset, &mut lfh_extra)?;
            let z64 = parse_zip64_extra(
                &lfh_extra,
                lfh_uncomp32 == U32_SENTINEL,
                lfh_comp32 == U32_SENTINEL,
                false,
                false,
            )?;
            (
                z64.uncompressed.unwrap_or(u64::from(lfh_uncomp32)),
                z64.compressed.unwrap_or(u64::from(lfh_comp32)),
            )
        } else {
            (u64::from(lfh_uncomp32), u64::from(lfh_comp32))
        };
        if lfh_crc32 != cd.crc32 || lfh_comp != cd.compressed || lfh_uncomp != cd.uncompressed {
            return Err(invalid_zip(
                "ZIP local header metadata disagrees with central directory",
            ));
        }
        data_end
    };

    Ok((data_offset, record_end))
}

fn extra_contains_zip64(extra: &[u8]) -> Result<bool, PluginError> {
    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let id = read_u16_le(extra, pos);
        let size = usize::from(read_u16_le(extra, pos + 2));
        pos += 4;
        let end = pos
            .checked_add(size)
            .ok_or_else(|| invalid_zip("ZIP extra field overflow"))?;
        if end > extra.len() {
            return Err(invalid_zip("truncated ZIP extra field"));
        }
        if id == 0x0001 {
            return Ok(true);
        }
        pos = end;
    }
    Ok(false)
}

fn validate_data_descriptor(
    snapshot: &ZipSnapshot,
    data_end: u64,
    cd_offset: u64,
    cd: &CdEntryMeta<'_>,
    uses_zip64: bool,
) -> Result<u64, PluginError> {
    let body_len: u64 = if uses_zip64 { 20 } else { 12 };
    let parse_fields = |buf: &[u8]| -> (u32, u64, u64) {
        let crc = read_u32_le(buf, 0);
        if uses_zip64 {
            (crc, read_u64_le(buf, 4), read_u64_le(buf, 12))
        } else {
            (
                crc,
                u64::from(read_u32_le(buf, 4)),
                u64::from(read_u32_le(buf, 8)),
            )
        }
    };

    // Prefer the signed form (`PK\x07\x08` + crc32 + sizes) if present and matching.
    if let Some(signed_end) = data_end.checked_add(4 + body_len)
        && signed_end <= cd_offset
    {
        let mut buf = [0u8; 24];
        let slice = &mut buf[..(4 + body_len as usize)];
        snapshot.read_exact_at(data_end, slice)?;
        if slice[0..4] == SIG_DATA_DESC {
            let (crc, comp, uncomp) = parse_fields(&slice[4..]);
            if crc == cd.crc32 && comp == cd.compressed && uncomp == cd.uncompressed {
                return Ok(signed_end);
            }
        }
    }

    // Fallback to the signatureless data descriptor form (`crc32` + sizes).
    if let Some(unsigned_end) = data_end.checked_add(body_len)
        && unsigned_end <= cd_offset
    {
        let mut buf = [0u8; 20];
        let slice = &mut buf[..(body_len as usize)];
        snapshot.read_exact_at(data_end, slice)?;
        let (crc, comp, uncomp) = parse_fields(slice);
        if crc == cd.crc32 && comp == cd.compressed && uncomp == cd.uncompressed {
            return Ok(unsigned_end);
        }
    }

    Err(invalid_zip("missing or mismatched ZIP data descriptor"))
}

fn enforce_level_limits(
    manifest: &PluginManifest,
    ceiling: ArchiveLimits,
    compressed_len: Option<u64>,
    total_uncompressed: u64,
    total_entries: usize,
    files: &BTreeMap<String, Entry>,
    directories: &[&str],
) -> Result<ArchiveLimits, PluginError> {
    let effective = ceiling
        .clamp_to_ek3()
        .tighten(manifest.level.archive_limits());
    if let Some(actual) = compressed_len
        && actual > effective.max_compressed
    {
        return Err(PluginError::ArchiveTooLarge {
            limit: effective.max_compressed,
            actual,
        });
    }
    if total_entries > effective.max_entries {
        return Err(PluginError::TooManyEntries {
            limit: effective.max_entries,
        });
    }
    if total_uncompressed > effective.max_uncompressed_total {
        return Err(PluginError::TotalTooLarge {
            limit: effective.max_uncompressed_total,
            actual: total_uncompressed,
        });
    }
    for dir_path in directories {
        check_relative_path(dir_path, effective.max_path_depth)?;
    }
    for (path, entry) in files {
        check_relative_path(path, effective.max_path_depth)?;
        if entry.size > effective.max_entry_uncompressed {
            return Err(PluginError::EntryTooLarge {
                path: path.clone(),
                limit: effective.max_entry_uncompressed,
                actual: entry.size,
            });
        }
        if let Some(zip) = entry.zip
            && entry.size > zip.compressed.saturating_mul(effective.max_ratio)
        {
            return Err(PluginError::ExpansionRatio {
                path: path.clone(),
                max_ratio: effective.max_ratio,
            });
        }
    }
    debug_assert!(
        manifest.level == PluginLevel::Sidecar || effective.max_compressed <= MAX_ARCHIVE_STANDARD
    );
    Ok(effective)
}

struct ScannedDirectory {
    files: BTreeMap<String, Entry>,
    directories: Vec<String>,
    total_uncompressed: u64,
    total_entries: usize,
}

struct ScanDirState {
    files: BTreeMap<String, Entry>,
    directories: Vec<String>,
    registry: PathRegistry,
    remaining_entries: usize,
    total_entries: usize,
    total_uncompressed: u64,
}

fn scan_directory(
    root: &os_dir::AnchoredDir,
    limits: ArchiveLimits,
) -> Result<ScannedDirectory, PluginError> {
    let limits = limits.clamp_to_ek3();
    let mut state = ScanDirState {
        files: BTreeMap::new(),
        directories: Vec::new(),
        registry: PathRegistry::default(),
        remaining_entries: limits.max_entries,
        total_entries: 0,
        total_uncompressed: 0,
    };
    let root_walk = root.walk_handle()?;
    scan_dir_recursive(&root_walk, "", limits, &mut state)?;
    Ok(ScannedDirectory {
        files: state.files,
        directories: state.directories,
        total_uncompressed: state.total_uncompressed,
        total_entries: state.total_entries,
    })
}

/// Depth-first directory traversal that opens at most one child handle per depth level so live OS
/// handles scale with `EK3` max path depth (`<= 8`) rather than total entry count (`1,024`).
fn scan_dir_recursive(
    dir_handle: &os_dir::DirWalkHandle,
    prefix: &str,
    limits: ArchiveLimits,
    state: &mut ScanDirState,
) -> Result<(), PluginError> {
    let mut children =
        dir_handle.read_entries_bounded(&mut state.remaining_entries, limits.max_entries)?;
    children.sort_by(|a, b| a.name.cmp(&b.name));
    for child in children {
        state.total_entries += 1;
        let rel_path = format!("{prefix}{}", child.name);
        check_relative_path(&rel_path, limits.max_path_depth)?;
        if child.is_link {
            return Err(PluginError::Link(rel_path));
        }
        state.registry.register(&rel_path, child.is_dir)?;
        if child.is_dir {
            state.directories.push(rel_path.clone());
            let sub = dir_handle.open_subdir(&child.name, &rel_path)?;
            scan_dir_recursive(&sub, &format!("{rel_path}/"), limits, state)?;
        } else if child.is_file {
            check_size(&rel_path, child.size, &mut state.total_uncompressed, limits)?;
            state.files.insert(
                rel_path,
                Entry {
                    size: child.size,
                    zip: None,
                },
            );
        } else {
            return Err(PluginError::UnsafePath(rel_path));
        }
    }
    Ok(())
}

fn check_size(
    path: &str,
    size: u64,
    total: &mut u64,
    limits: ArchiveLimits,
) -> Result<(), PluginError> {
    if size > limits.max_entry_uncompressed {
        return Err(PluginError::EntryTooLarge {
            path: path.into(),
            limit: limits.max_entry_uncompressed,
            actual: size,
        });
    }
    *total = total.saturating_add(size);
    if *total > limits.max_uncompressed_total {
        return Err(PluginError::TotalTooLarge {
            limit: limits.max_uncompressed_total,
            actual: *total,
        });
    }
    Ok(())
}

fn utf8<'a>(path: &str, bytes: &'a [u8]) -> Result<&'a str, PluginError> {
    std::str::from_utf8(bytes).map_err(|error| PluginError::NotUtf8 {
        path: path.into(),
        offset: error.valid_up_to(),
    })
}

/// Reads and verifies one ZIP entry directly from the immutable staged snapshot, enforcing
/// CRC-32, exact uncompressed length, actual Deflate consumed compressed bytes (catching trailing
/// padding that tries to hide a > 100:1 expansion ratio), and bounded growth.
fn read_zip_entry_verified(
    snapshot: &ZipSnapshot,
    zip: ZipEntry,
    path: &str,
    size: u64,
    limits: ArchiveLimits,
) -> Result<Vec<u8>, PluginError> {
    let cap_limit = usize::try_from(size).unwrap_or(usize::MAX);
    let mut out = Vec::new();
    stream_zip_entry_verified(snapshot, zip, path, size, limits, &mut |chunk| {
        let end = out.len() + chunk.len();
        if end > out.capacity() {
            let capacity = (out.capacity().saturating_mul(2)).max(end).min(cap_limit);
            out.reserve_exact(capacity - out.len());
        }
        out.extend_from_slice(chunk);
    })?;
    Ok(out)
}

fn stream_zip_entry_verified(
    snapshot: &ZipSnapshot,
    zip: ZipEntry,
    path: &str,
    size: u64,
    limits: ArchiveLimits,
    sink: &mut impl FnMut(&[u8]),
) -> Result<u64, PluginError> {
    let raw = snapshot.slice_reader(zip.data_offset, zip.compressed);
    let ratio_limit = zip.compressed.saturating_mul(limits.max_ratio);

    match zip.method {
        ZipMethod::Stored => {
            if zip.compressed != size {
                return Err(PluginError::SizeMismatch(path.into()));
            }
            let mut crc = Crc32Hasher::new();
            let written = stream_bounded_reader(
                raw,
                path,
                StreamBounds {
                    size,
                    entry_limit: limits.max_entry_uncompressed,
                    ratio_limit,
                    max_ratio: limits.max_ratio,
                    is_zip: true,
                },
                &mut |chunk| {
                    crc.update(chunk);
                    sink(chunk);
                },
            )?;
            if crc.finalize() != zip.crc32 {
                return Err(PluginError::CorruptEntry {
                    path: path.into(),
                    error: io::Error::new(io::ErrorKind::InvalidData, "CRC-32 mismatch"),
                });
            }
            Ok(written)
        }
        ZipMethod::Deflated => {
            let mut decoder = DeflateDecoder::new(raw);
            let mut crc = Crc32Hasher::new();
            let written = stream_bounded_reader(
                &mut decoder,
                path,
                StreamBounds {
                    size,
                    entry_limit: limits.max_entry_uncompressed,
                    ratio_limit,
                    max_ratio: limits.max_ratio,
                    is_zip: true,
                },
                &mut |chunk| {
                    crc.update(chunk);
                    sink(chunk);
                },
            )?;
            let consumed = decoder.total_in();
            if written > consumed.saturating_mul(limits.max_ratio) {
                return Err(PluginError::ExpansionRatio {
                    path: path.into(),
                    max_ratio: limits.max_ratio,
                });
            }
            if consumed != zip.compressed {
                return Err(PluginError::CorruptEntry {
                    path: path.into(),
                    error: io::Error::new(
                        io::ErrorKind::InvalidData,
                        "trailing bytes after deflate stream",
                    ),
                });
            }
            if crc.finalize() != zip.crc32 {
                return Err(PluginError::CorruptEntry {
                    path: path.into(),
                    error: io::Error::new(io::ErrorKind::InvalidData, "CRC-32 mismatch"),
                });
            }
            Ok(written)
        }
    }
}

fn read_file_entry(
    reader: impl Read,
    path: &str,
    size: u64,
    entry_limit: u64,
) -> Result<Vec<u8>, PluginError> {
    let cap_limit = usize::try_from(size).unwrap_or(usize::MAX);
    let mut out = Vec::new();
    stream_file_bounded(reader, path, size, entry_limit, &mut |chunk| {
        let end = out.len() + chunk.len();
        if end > out.capacity() {
            let capacity = (out.capacity().saturating_mul(2)).max(end).min(cap_limit);
            out.reserve_exact(capacity - out.len());
        }
        out.extend_from_slice(chunk);
    })?;
    Ok(out)
}

fn stream_file_bounded(
    reader: impl Read,
    path: &str,
    size: u64,
    entry_limit: u64,
    sink: &mut impl FnMut(&[u8]),
) -> Result<u64, PluginError> {
    stream_bounded_reader(
        reader,
        path,
        StreamBounds {
            size,
            entry_limit,
            ratio_limit: 0,
            max_ratio: MAX_RATIO,
            is_zip: false,
        },
        sink,
    )
}

#[derive(Clone, Copy)]
struct StreamBounds {
    size: u64,
    entry_limit: u64,
    ratio_limit: u64,
    max_ratio: u64,
    is_zip: bool,
}

fn stream_bounded_reader(
    mut reader: impl Read,
    path: &str,
    bounds: StreamBounds,
    sink: &mut impl FnMut(&[u8]),
) -> Result<u64, PluginError> {
    let mut written = 0u64;
    let mut chunk = [0u8; 8192];
    loop {
        let remaining_plus_one = (bounds.size - written).saturating_add(1);
        let request = (chunk.len() as u64).min(remaining_plus_one) as usize;
        let count = match reader.read(&mut chunk[..request]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                return Err(if bounds.is_zip {
                    PluginError::CorruptEntry {
                        path: path.into(),
                        error,
                    }
                } else {
                    PluginError::Io(error)
                });
            }
            Ok(count) => count,
        };
        if count == 0 {
            break;
        }
        let next = written.saturating_add(count as u64);
        if next > bounds.size {
            return Err(
                if bounds.size == bounds.entry_limit && bounds.entry_limit != 0 {
                    PluginError::EntryTooLarge {
                        path: path.into(),
                        limit: bounds.entry_limit,
                        actual: next,
                    }
                } else if bounds.is_zip
                    && bounds.size == bounds.ratio_limit
                    && bounds.ratio_limit != 0
                {
                    PluginError::ExpansionRatio {
                        path: path.into(),
                        max_ratio: bounds.max_ratio,
                    }
                } else {
                    PluginError::SizeMismatch(path.into())
                },
            );
        }
        sink(&chunk[..count]);
        written = next;
    }
    if written != bounds.size {
        return Err(PluginError::SizeMismatch(path.into()));
    }
    Ok(written)
}

fn write_pack(out_path: &Path, bytes: &[u8]) -> Result<(), PluginError> {
    // Create exclusively so a previous output or a link is never overwritten.
    let mut output = File::create_new(out_path)?;
    if let Err(error) = output.write_all(bytes) {
        drop(output);
        let _ = fs::remove_file(out_path);
        return Err(error.into());
    }
    Ok(())
}

struct ArchiveBuffer {
    cursor: Cursor<Vec<u8>>,
    limit: u64,
}

impl ArchiveBuffer {
    fn new(limit: u64) -> Self {
        Self {
            cursor: Cursor::new(Vec::new()),
            limit,
        }
    }

    fn into_inner(self) -> Vec<u8> {
        self.cursor.into_inner()
    }
}

impl Write for ArchiveBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.cursor.position().saturating_add(bytes.len() as u64) > self.limit {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        self.cursor.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.cursor.flush()
    }
}

impl Seek for ArchiveBuffer {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.cursor.seek(position)
    }
}

fn pack_error(error: ZipError, limit: u64) -> PluginError {
    match error {
        ZipError::Io(error) if error.kind() == io::ErrorKind::FileTooLarge => {
            PluginError::ArchiveTooLarge {
                limit,
                actual: limit.saturating_add(1),
            }
        }
        _ => PluginError::Zip(error),
    }
}

/// Platform handle-anchored directory and regular-file operations.
///
/// Once a root directory is anchored to an open OS handle/fd, every directory enumeration,
/// subdirectory step, and leaf file open is performed strictly relative to its parent handle
/// without following symlinks or Windows reparse points/junctions.
mod os_dir {
    use std::fs::File;

    pub(crate) struct DirChild {
        pub(crate) name: String,
        pub(crate) is_dir: bool,
        pub(crate) is_file: bool,
        pub(crate) is_link: bool,
        pub(crate) size: u64,
    }

    pub(crate) enum OpenedRoot {
        Directory(AnchoredDir),
        RegularFile { file: File, len: u64 },
    }

    #[cfg(unix)]
    mod imp {
        use std::ffi::{CStr, CString, OsStr};
        use std::fs::File;
        use std::io;
        use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
        use std::os::unix::ffi::OsStrExt;
        use std::path::Path;

        use crate::error::PluginError;

        use super::{DirChild, OpenedRoot};

        #[derive(Debug)]
        pub(crate) struct AnchoredDir {
            fd: OwnedFd,
        }

        pub(crate) struct DirWalkHandle {
            fd: OwnedFd,
        }

        impl AnchoredDir {
            pub(crate) fn open(path: &Path) -> Result<Self, PluginError> {
                let cpath = root_path_to_cstring(path)?;
                let fd = open_path_nofollow(&cpath, libc::O_RDONLY | libc::O_DIRECTORY, path)?;
                let stat = fstat_fd(fd.as_raw_fd())?;
                if (stat.st_mode & libc::S_IFMT) != libc::S_IFDIR {
                    return Err(PluginError::InvalidContainer("expected plugin directory"));
                }
                Ok(Self { fd })
            }

            pub(crate) fn walk_handle(&self) -> Result<DirWalkHandle, PluginError> {
                Ok(DirWalkHandle {
                    fd: dup_cloexec(self.fd.as_raw_fd())?,
                })
            }

            pub(crate) fn open_file(&self, rel_path: &str) -> Result<File, PluginError> {
                let mut components = rel_path.split('/').peekable();
                let mut current_owned: Option<OwnedFd> = None;
                while let Some(component) = components.next() {
                    let parent_fd = current_owned
                        .as_ref()
                        .map_or(self.fd.as_raw_fd(), AsRawFd::as_raw_fd);
                    let cname = CString::new(component)
                        .map_err(|_| PluginError::UnsafePath(rel_path.into()))?;
                    if components.peek().is_some() {
                        let next_fd = openat_nofollow(
                            parent_fd,
                            &cname,
                            libc::O_RDONLY | libc::O_DIRECTORY,
                            rel_path,
                        )?;
                        let stat = fstat_fd(next_fd.as_raw_fd())?;
                        if (stat.st_mode & libc::S_IFMT) != libc::S_IFDIR {
                            return Err(PluginError::UnsafePath(rel_path.into()));
                        }
                        current_owned = Some(next_fd);
                    } else {
                        let file_fd = openat_nofollow(parent_fd, &cname, libc::O_RDONLY, rel_path)?;
                        let stat = fstat_fd(file_fd.as_raw_fd())?;
                        if (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
                            return Err(PluginError::UnsafePath(rel_path.into()));
                        }
                        clear_nonblock(file_fd.as_raw_fd())?;
                        return Ok(File::from(file_fd));
                    }
                }
                Err(PluginError::UnsafePath(rel_path.into()))
            }
        }

        impl DirWalkHandle {
            pub(crate) fn read_entries_bounded(
                &self,
                remaining_entries: &mut usize,
                max_entries: usize,
            ) -> Result<Vec<DirChild>, PluginError> {
                let dup_fd = dup_cloexec(self.fd.as_raw_fd())?;
                // SAFETY: `dup_fd` is a valid, exclusively owned directory descriptor.
                let dir_ptr = unsafe { libc::fdopendir(dup_fd.as_raw_fd()) };
                if dir_ptr.is_null() {
                    return Err(PluginError::Io(io::Error::last_os_error()));
                }
                // Ownership of `dup_fd` transferred to `dir_ptr`.
                let _ = dup_fd.into_raw_fd();

                struct DirGuard(*mut libc::DIR);
                impl Drop for DirGuard {
                    fn drop(&mut self) {
                        // SAFETY: `self.0` was returned by `fdopendir` and not yet closed.
                        unsafe {
                            libc::closedir(self.0);
                        }
                    }
                }
                let guard = DirGuard(dir_ptr);
                let mut out = Vec::new();
                loop {
                    set_errno(0);
                    // SAFETY: `guard.0` is a live `DIR*`.
                    let entry = unsafe { libc::readdir(guard.0) };
                    if entry.is_null() {
                        let err = io::Error::last_os_error();
                        if err.raw_os_error().unwrap_or(0) != 0 {
                            return Err(PluginError::Io(err));
                        }
                        break;
                    }
                    // SAFETY: `entry` is non-null and `d_name` is NUL-terminated.
                    let cname = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
                    let bytes = cname.to_bytes();
                    if bytes == b"." || bytes == b".." {
                        continue;
                    }
                    if *remaining_entries == 0 {
                        return Err(PluginError::TooManyEntries { limit: max_entries });
                    }
                    *remaining_entries -= 1;

                    let name = std::str::from_utf8(bytes)
                        .map_err(|_| {
                            PluginError::UnsafePath(String::from_utf8_lossy(bytes).into_owned())
                        })?
                        .to_owned();
                    let stat = fstatat_nofollow(self.fd.as_raw_fd(), cname)?;
                    let mode = stat.st_mode & libc::S_IFMT;
                    out.push(DirChild {
                        name,
                        is_dir: mode == libc::S_IFDIR,
                        is_file: mode == libc::S_IFREG,
                        is_link: mode == libc::S_IFLNK,
                        size: u64::try_from(stat.st_size).unwrap_or(0),
                    });
                }
                Ok(out)
            }

            pub(crate) fn open_subdir(
                &self,
                name: &str,
                rel_path: &str,
            ) -> Result<Self, PluginError> {
                let cname =
                    CString::new(name).map_err(|_| PluginError::UnsafePath(rel_path.into()))?;
                let fd = openat_nofollow(
                    self.fd.as_raw_fd(),
                    &cname,
                    libc::O_RDONLY | libc::O_DIRECTORY,
                    rel_path,
                )?;
                let stat = fstat_fd(fd.as_raw_fd())?;
                if (stat.st_mode & libc::S_IFMT) != libc::S_IFDIR {
                    return Err(PluginError::UnsafePath(rel_path.into()));
                }
                Ok(Self { fd })
            }
        }

        pub(crate) fn open_root_entry(path: &Path) -> Result<OpenedRoot, PluginError> {
            let cpath = root_path_to_cstring(path)?;
            let fd = open_path_nofollow(&cpath, libc::O_RDONLY, path)?;
            let stat = fstat_fd(fd.as_raw_fd())?;
            match stat.st_mode & libc::S_IFMT {
                libc::S_IFDIR => Ok(OpenedRoot::Directory(AnchoredDir { fd })),
                libc::S_IFREG => {
                    clear_nonblock(fd.as_raw_fd())?;
                    Ok(OpenedRoot::RegularFile {
                        file: File::from(fd),
                        len: u64::try_from(stat.st_size).unwrap_or(0),
                    })
                }
                _ => Err(PluginError::UnsafePath(path.display().to_string())),
            }
        }

        pub(crate) fn open_regular_file_path(path: &Path) -> Result<(File, u64), PluginError> {
            let cpath = root_path_to_cstring(path)?;
            let fd = open_path_nofollow(&cpath, libc::O_RDONLY, path)?;
            let stat = fstat_fd(fd.as_raw_fd())?;
            if (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
                return Err(PluginError::InvalidContainer("expected .oplugin archive"));
            }
            clear_nonblock(fd.as_raw_fd())?;
            Ok((File::from(fd), u64::try_from(stat.st_size).unwrap_or(0)))
        }

        /// Strips trailing `/` bytes (preserving bare `"/"`) so `O_NOFOLLOW` refuses `symlink/`
        /// on Linux just like `symlink`.
        fn root_path_to_cstring(path: &Path) -> Result<CString, PluginError> {
            let os: &OsStr = path.as_os_str();
            let mut bytes = os.as_bytes();
            while bytes.len() > 1 && bytes.last() == Some(&b'/') {
                bytes = &bytes[..bytes.len() - 1];
            }
            CString::new(bytes).map_err(|_| PluginError::UnsafePath(path.display().to_string()))
        }

        fn open_path_nofollow(
            cpath: &CStr,
            flags: libc::c_int,
            display: &Path,
        ) -> Result<OwnedFd, PluginError> {
            // Pass `O_NONBLOCK` so opening a FIFO never blocks before `fstat` rejects it.
            // SAFETY: `cpath` is a valid NUL-terminated path.
            let raw = unsafe {
                libc::open(
                    cpath.as_ptr(),
                    flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                    0,
                )
            };
            if raw < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ELOOP) {
                    return Err(PluginError::Link(display.display().to_string()));
                }
                if err.raw_os_error() == Some(libc::ENOTDIR) {
                    let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
                    // SAFETY: `cpath` is NUL-terminated and `stat` is writable.
                    if unsafe { libc::lstat(cpath.as_ptr(), stat.as_mut_ptr()) } == 0 {
                        // SAFETY: `lstat` succeeded.
                        let st = unsafe { stat.assume_init() };
                        if (st.st_mode & libc::S_IFMT) == libc::S_IFLNK {
                            return Err(PluginError::Link(display.display().to_string()));
                        }
                    }
                    return Err(PluginError::InvalidContainer("expected plugin directory"));
                }
                return Err(PluginError::Io(err));
            }
            // SAFETY: `raw` is a newly opened owned file descriptor.
            Ok(unsafe { OwnedFd::from_raw_fd(raw) })
        }

        fn openat_nofollow(
            dir_fd: RawFd,
            cname: &CStr,
            flags: libc::c_int,
            rel_path: &str,
        ) -> Result<OwnedFd, PluginError> {
            // Pass `O_NONBLOCK` so opening a FIFO never blocks before `fstat` rejects it.
            // SAFETY: `dir_fd` is a live directory fd and `cname` is NUL-terminated.
            let raw = unsafe {
                libc::openat(
                    dir_fd,
                    cname.as_ptr(),
                    flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                    0,
                )
            };
            if raw < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ELOOP) {
                    return Err(PluginError::Link(rel_path.into()));
                }
                if err.raw_os_error() == Some(libc::ENOTDIR) {
                    if let Ok(stat) = fstatat_nofollow(dir_fd, cname)
                        && (stat.st_mode & libc::S_IFMT) == libc::S_IFLNK
                    {
                        return Err(PluginError::Link(rel_path.into()));
                    }
                    return Err(PluginError::UnsafePath(rel_path.into()));
                }
                return Err(PluginError::Io(err));
            }
            // SAFETY: `raw` is a newly opened owned file descriptor.
            Ok(unsafe { OwnedFd::from_raw_fd(raw) })
        }

        fn clear_nonblock(fd: RawFd) -> Result<(), PluginError> {
            // SAFETY: `fd` is a verified regular-file descriptor.
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags < 0 {
                return Err(PluginError::Io(io::Error::last_os_error()));
            }
            // SAFETY: clearing `O_NONBLOCK` on a verified regular-file descriptor.
            if unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) } < 0 {
                return Err(PluginError::Io(io::Error::last_os_error()));
            }
            Ok(())
        }

        fn dup_cloexec(fd: RawFd) -> Result<OwnedFd, PluginError> {
            // SAFETY: `fd` is a live descriptor.
            let raw = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
            if raw < 0 {
                return Err(PluginError::Io(io::Error::last_os_error()));
            }
            // SAFETY: `raw` is a freshly duplicated owned fd.
            Ok(unsafe { OwnedFd::from_raw_fd(raw) })
        }

        fn fstat_fd(fd: RawFd) -> Result<libc::stat, PluginError> {
            let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
            // SAFETY: `fd` is valid and `stat` is writable.
            if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
                return Err(PluginError::Io(io::Error::last_os_error()));
            }
            // SAFETY: `fstat` succeeded and initialized `stat`.
            Ok(unsafe { stat.assume_init() })
        }

        fn fstatat_nofollow(dir_fd: RawFd, cname: &CStr) -> Result<libc::stat, PluginError> {
            let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
            // SAFETY: `dir_fd` is valid, `cname` is NUL-terminated, `stat` is writable.
            if unsafe {
                libc::fstatat(
                    dir_fd,
                    cname.as_ptr(),
                    stat.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            } != 0
            {
                return Err(PluginError::Io(io::Error::last_os_error()));
            }
            // SAFETY: `fstatat` succeeded and initialized `stat`.
            Ok(unsafe { stat.assume_init() })
        }

        fn set_errno(val: libc::c_int) {
            #[cfg(target_os = "linux")]
            // SAFETY: `__errno_location` returns a valid thread-local pointer.
            unsafe {
                *libc::__errno_location() = val;
            }
            #[cfg(not(target_os = "linux"))]
            // SAFETY: `__error` returns a valid thread-local pointer on BSD/Darwin.
            unsafe {
                *libc::__error() = val;
            }
        }
    }

    #[cfg(windows)]
    mod imp {
        use std::fs::File;
        use std::io;
        use std::mem::{align_of, offset_of, size_of, zeroed};
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::path::Path;
        use std::ptr::{addr_of, null, null_mut, read_unaligned};

        use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
        use windows_sys::Wdk::Storage::FileSystem::{
            FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
        };
        use windows_sys::Win32::Foundation::{
            ERROR_NO_MORE_FILES, GetLastError, HANDLE, INVALID_HANDLE_VALUE, NTSTATUS,
            RtlNtStatusToDosError, UNICODE_STRING,
        };
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_FULL_DIR_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_TYPE_DISK,
            FileFullDirectoryInfo, FileFullDirectoryRestartInfo, GetFileInformationByHandle,
            GetFileInformationByHandleEx, GetFileType, OPEN_EXISTING, SYNCHRONIZE,
        };
        use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

        use crate::error::PluginError;

        use super::{DirChild, OpenedRoot};

        const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        const PROBE_ACCESS: u32 = FILE_READ_ATTRIBUTES | SYNCHRONIZE;
        const DIR_ACCESS: u32 =
            FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
        const FILE_ACCESS: u32 = FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE;

        #[derive(Debug)]
        pub(crate) struct AnchoredDir {
            handle: OwnedHandle,
        }

        pub(crate) struct DirWalkHandle {
            handle: OwnedHandle,
        }

        impl AnchoredDir {
            pub(crate) fn open(path: &Path) -> Result<Self, PluginError> {
                let probe = create_root_handle(path, PROBE_ACCESS)?;
                let info = handle_info(&probe)?;
                if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(PluginError::Link(path.display().to_string()));
                }
                if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
                    return Err(PluginError::InvalidContainer("expected plugin directory"));
                }
                let handle = open_relative_handle(
                    probe.as_raw_handle(),
                    "",
                    DIR_ACCESS,
                    &path.display().to_string(),
                )?;
                let info = handle_info(&handle)?;
                if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(PluginError::Link(path.display().to_string()));
                }
                if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
                    return Err(PluginError::InvalidContainer("expected plugin directory"));
                }
                Ok(Self { handle })
            }

            pub(crate) fn walk_handle(&self) -> Result<DirWalkHandle, PluginError> {
                // Re-open the anchored directory handle directly so each walk gets an independent
                // enumeration cursor without ever touching a pathname.
                let handle =
                    open_relative_handle(self.handle.as_raw_handle(), "", DIR_ACCESS, ".")?;
                let info = handle_info(&handle)?;
                if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(PluginError::Link(".".into()));
                }
                if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
                    return Err(PluginError::InvalidContainer("expected plugin directory"));
                }
                Ok(DirWalkHandle { handle })
            }

            pub(crate) fn open_file(&self, rel_path: &str) -> Result<File, PluginError> {
                let mut components = rel_path.split('/').peekable();
                let mut current_owned: Option<OwnedHandle> = None;
                while let Some(component) = components.next() {
                    let parent = current_owned
                        .as_ref()
                        .map_or(self.handle.as_raw_handle(), AsRawHandle::as_raw_handle);
                    if components.peek().is_some() {
                        let next = open_relative_handle(parent, component, DIR_ACCESS, rel_path)?;
                        let info = handle_info(&next)?;
                        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                            return Err(PluginError::Link(rel_path.into()));
                        }
                        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
                            return Err(PluginError::UnsafePath(rel_path.into()));
                        }
                        current_owned = Some(next);
                    } else {
                        let leaf = open_relative_handle(parent, component, FILE_ACCESS, rel_path)?;
                        let info = handle_info(&leaf)?;
                        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                            return Err(PluginError::Link(rel_path.into()));
                        }
                        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                            return Err(PluginError::UnsafePath(rel_path.into()));
                        }
                        // SAFETY: `leaf` is a live handle.
                        if unsafe { GetFileType(leaf.as_raw_handle()) } != FILE_TYPE_DISK {
                            return Err(PluginError::UnsafePath(rel_path.into()));
                        }
                        return Ok(File::from(leaf));
                    }
                }
                Err(PluginError::UnsafePath(rel_path.into()))
            }
        }

        impl DirWalkHandle {
            pub(crate) fn read_entries_bounded(
                &self,
                remaining_entries: &mut usize,
                max_entries: usize,
            ) -> Result<Vec<DirChild>, PluginError> {
                const NAME_OFFSET: usize = offset_of!(FILE_FULL_DIR_INFO, FileName);
                const INFO_ALIGN: usize = align_of::<FILE_FULL_DIR_INFO>();

                let mut out = Vec::new();
                // 8-byte aligned buffer for FILE_FULL_DIR_INFO records.
                let mut buf = vec![0u64; 8192];
                let buf_bytes = buf.len() * size_of::<u64>();
                let mut first = true;
                loop {
                    let class = if first {
                        FileFullDirectoryRestartInfo
                    } else {
                        FileFullDirectoryInfo
                    };
                    first = false;
                    // SAFETY: `self.handle` is a live directory handle and `buf` is aligned and
                    // sized for `FILE_FULL_DIR_INFO`.
                    let ok = unsafe {
                        GetFileInformationByHandleEx(
                            self.handle.as_raw_handle(),
                            class,
                            buf.as_mut_ptr().cast(),
                            buf_bytes as u32,
                        )
                    };
                    if ok == 0 {
                        // SAFETY: calling `GetLastError` immediately after Win32 failure.
                        let code = unsafe { GetLastError() };
                        if code == ERROR_NO_MORE_FILES {
                            break;
                        }
                        return Err(PluginError::Io(io::Error::from_raw_os_error(code as i32)));
                    }

                    // Derive every field and filename pointer directly from `base` (provenance of
                    // the whole buffer) without forming a reference to `FILE_FULL_DIR_INFO` or its
                    // trailing `[u16; 1]` array.
                    let base = buf.as_ptr().cast::<u8>();
                    let mut offset = 0usize;
                    loop {
                        if !offset.is_multiple_of(INFO_ALIGN) {
                            return Err(PluginError::Io(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "misaligned directory entry record",
                            )));
                        }
                        let name_start = offset
                            .checked_add(NAME_OFFSET)
                            .filter(|&end| end <= buf_bytes)
                            .ok_or_else(|| {
                                PluginError::Io(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "directory entry header exceeds buffer",
                                ))
                            })?;
                        // SAFETY: `offset + NAME_OFFSET <= buf_bytes`; we read only fixed header
                        // fields prior to `FileName` via raw pointers derived from `base`.
                        let (next_entry_offset, file_name_length, attrs, end_of_file) = unsafe {
                            let entry_ptr = base.add(offset).cast::<FILE_FULL_DIR_INFO>();
                            (
                                read_unaligned(addr_of!((*entry_ptr).NextEntryOffset)) as usize,
                                read_unaligned(addr_of!((*entry_ptr).FileNameLength)) as usize,
                                read_unaligned(addr_of!((*entry_ptr).FileAttributes)),
                                read_unaligned(addr_of!((*entry_ptr).EndOfFile)),
                            )
                        };
                        if !file_name_length.is_multiple_of(size_of::<u16>()) {
                            return Err(PluginError::Io(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "odd UTF-16 directory filename byte length",
                            )));
                        }
                        let _name_end = name_start
                            .checked_add(file_name_length)
                            .filter(|&end| end <= buf_bytes)
                            .ok_or_else(|| {
                                PluginError::Io(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "directory filename exceeds buffer",
                                ))
                            })?;
                        let name_u16_len = file_name_length / size_of::<u16>();
                        let mut utf16 = Vec::with_capacity(name_u16_len);
                        for i in 0..name_u16_len {
                            // SAFETY: `name_start + (i + 1) * 2 <= _name_end <= buf_bytes` and
                            // pointer provenance comes directly from `base`.
                            let unit = unsafe {
                                read_unaligned(
                                    base.add(name_start + i * size_of::<u16>()).cast::<u16>(),
                                )
                            };
                            utf16.push(unit);
                        }
                        let name = String::from_utf16(&utf16)
                            .map_err(|_| PluginError::UnsafePath("<invalid UTF-16>".into()))?;
                        if name != "." && name != ".." {
                            if *remaining_entries == 0 {
                                return Err(PluginError::TooManyEntries { limit: max_entries });
                            }
                            *remaining_entries -= 1;

                            let is_link = attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                            let is_dir = !is_link && (attrs & FILE_ATTRIBUTE_DIRECTORY != 0);
                            let is_file = !is_link && !is_dir;
                            let size = u64::try_from(end_of_file).unwrap_or(0);
                            out.push(DirChild {
                                name,
                                is_dir,
                                is_file,
                                is_link,
                                size,
                            });
                        }
                        if next_entry_offset == 0 {
                            break;
                        }
                        offset = offset
                            .checked_add(next_entry_offset)
                            .filter(|&next| next < buf_bytes)
                            .ok_or_else(|| {
                                PluginError::Io(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "directory NextEntryOffset exceeds buffer",
                                ))
                            })?;
                    }
                }
                Ok(out)
            }

            pub(crate) fn open_subdir(
                &self,
                name: &str,
                rel_path: &str,
            ) -> Result<Self, PluginError> {
                let handle =
                    open_relative_handle(self.handle.as_raw_handle(), name, DIR_ACCESS, rel_path)?;
                let info = handle_info(&handle)?;
                if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(PluginError::Link(rel_path.into()));
                }
                if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
                    return Err(PluginError::UnsafePath(rel_path.into()));
                }
                Ok(Self { handle })
            }
        }

        pub(crate) fn open_root_entry(path: &Path) -> Result<OpenedRoot, PluginError> {
            // Probe attributes first without requesting `FILE_TRAVERSE`/`FILE_EXECUTE` so
            // read-only `.oplugin` files whose ACLs deny execute succeed cleanly.
            let probe = create_root_handle(path, PROBE_ACCESS)?;
            let info = handle_info(&probe)?;
            if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(PluginError::Link(path.display().to_string()));
            }
            if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                let handle = open_relative_handle(
                    probe.as_raw_handle(),
                    "",
                    DIR_ACCESS,
                    &path.display().to_string(),
                )?;
                let info = handle_info(&handle)?;
                if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(PluginError::Link(path.display().to_string()));
                }
                if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
                    return Err(PluginError::UnsafePath(path.display().to_string()));
                }
                return Ok(OpenedRoot::Directory(AnchoredDir { handle }));
            }
            let handle = open_relative_handle(
                probe.as_raw_handle(),
                "",
                FILE_ACCESS,
                &path.display().to_string(),
            )?;
            let info = handle_info(&handle)?;
            if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(PluginError::Link(path.display().to_string()));
            }
            if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                return Err(PluginError::UnsafePath(path.display().to_string()));
            }
            // SAFETY: `handle` is live.
            if unsafe { GetFileType(handle.as_raw_handle()) } != FILE_TYPE_DISK {
                return Err(PluginError::UnsafePath(path.display().to_string()));
            }
            let len = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
            Ok(OpenedRoot::RegularFile {
                file: File::from(handle),
                len,
            })
        }

        pub(crate) fn open_regular_file_path(path: &Path) -> Result<(File, u64), PluginError> {
            let handle = create_root_handle(path, FILE_ACCESS)?;
            let info = handle_info(&handle)?;
            if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(PluginError::Link(path.display().to_string()));
            }
            if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                return Err(PluginError::InvalidContainer("expected .oplugin archive"));
            }
            // SAFETY: `handle` is live.
            if unsafe { GetFileType(handle.as_raw_handle()) } != FILE_TYPE_DISK {
                return Err(PluginError::UnsafePath(path.display().to_string()));
            }
            let len = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
            Ok((File::from(handle), len))
        }

        fn create_root_handle(
            path: &Path,
            desired_access: u32,
        ) -> Result<OwnedHandle, PluginError> {
            let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
            if wide.contains(&0) {
                return Err(PluginError::UnsafePath(path.display().to_string()));
            }
            // Strip trailing slashes (preserving drive roots like `C:\`, `\\?\C:\`, `\\.\C:\`) so
            // `junction\` opens the reparse point itself rather than resolving through it.
            super::trim_trailing_windows_separators(&mut wide);
            wide.push(0);
            // SAFETY: `wide` is NUL-terminated UTF-16.
            let raw = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    desired_access,
                    SHARE_ALL,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                    null_mut(),
                )
            };
            if raw == INVALID_HANDLE_VALUE {
                return Err(PluginError::Io(io::Error::last_os_error()));
            }
            // SAFETY: `raw` is a newly created valid handle.
            Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
        }

        fn open_relative_handle(
            parent: HANDLE,
            component: &str,
            desired_access: u32,
            rel_path: &str,
        ) -> Result<OwnedHandle, PluginError> {
            let mut wide: Vec<u16> = component.encode_utf16().collect();
            if wide.contains(&0) {
                return Err(PluginError::UnsafePath(rel_path.into()));
            }
            let byte_len = u16::try_from(wide.len().saturating_mul(size_of::<u16>()))
                .map_err(|_| PluginError::UnsafePath(rel_path.into()))?;
            let unicode = UNICODE_STRING {
                Length: byte_len,
                MaximumLength: byte_len,
                Buffer: wide.as_mut_ptr(),
            };
            let attrs = OBJECT_ATTRIBUTES {
                Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
                RootDirectory: parent,
                ObjectName: &unicode,
                Attributes: 0,
                SecurityDescriptor: null(),
                SecurityQualityOfService: null(),
            };
            let mut handle: HANDLE = null_mut();
            // SAFETY: zero-initializing POD `IO_STATUS_BLOCK`.
            let mut iosb: IO_STATUS_BLOCK = unsafe { zeroed() };
            // SAFETY: `parent` is a live handle, `attrs` and `unicode` live for the call.
            let status: NTSTATUS = unsafe {
                NtCreateFile(
                    &mut handle,
                    desired_access,
                    &attrs,
                    &mut iosb,
                    null(),
                    0,
                    SHARE_ALL,
                    FILE_OPEN,
                    FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                    null(),
                    0,
                )
            };
            if status < 0 {
                // SAFETY: pure status-code conversion.
                let dos = unsafe { RtlNtStatusToDosError(status) };
                return Err(PluginError::Io(io::Error::from_raw_os_error(dos as i32)));
            }
            // SAFETY: `NtCreateFile` succeeded and returned an owned handle.
            Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
        }

        fn handle_info(handle: &OwnedHandle) -> Result<BY_HANDLE_FILE_INFORMATION, PluginError> {
            // SAFETY: zero-initializing POD `BY_HANDLE_FILE_INFORMATION`.
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
            // SAFETY: `handle` is live and `info` is writable.
            if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
                return Err(PluginError::Io(io::Error::last_os_error()));
            }
            Ok(info)
        }
    }

    #[cfg(any(windows, test))]
    pub(crate) fn trim_trailing_windows_separators(wide: &mut Vec<u16>) {
        let is_sep = |u: u16| u == b'\\' as u16 || u == b'/' as u16;
        let is_ascii_alpha = |u: u16| {
            (b'A' as u16..=b'Z' as u16).contains(&u) || (b'a' as u16..=b'z' as u16).contains(&u)
        };
        let is_drive_root = |buf: &[u16]| -> bool {
            // `X:\`
            if buf.len() == 3 && is_ascii_alpha(buf[0]) && buf[1] == b':' as u16 && is_sep(buf[2]) {
                return true;
            }
            // `\\?\X:\` or `\\.\X:\`
            if buf.len() == 7
                && buf[0] == b'\\' as u16
                && buf[1] == b'\\' as u16
                && (buf[2] == b'?' as u16 || buf[2] == b'.' as u16)
                && buf[3] == b'\\' as u16
                && is_ascii_alpha(buf[4])
                && buf[5] == b':' as u16
                && is_sep(buf[6])
            {
                return true;
            }
            false
        };
        while wide.len() > 1 && wide.last().copied().is_some_and(is_sep) && !is_drive_root(wide) {
            wide.pop();
        }
    }

    pub(crate) use imp::{AnchoredDir, DirWalkHandle, open_regular_file_path, open_root_entry};
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn review3_windows_trim_trailing_separators_preserves_drive_and_verbatim_roots() {
        let trim = |s: &str| -> String {
            let mut wide: Vec<u16> = s.encode_utf16().collect();
            os_dir::trim_trailing_windows_separators(&mut wide);
            String::from_utf16(&wide).unwrap()
        };
        assert_eq!(trim(r"C:\"), r"C:\");
        assert_eq!(trim(r"C:\\\"), r"C:\");
        assert_eq!(trim(r"\\?\C:\"), r"\\?\C:\");
        assert_eq!(trim(r"\\?\c:\\\"), r"\\?\c:\");
        assert_eq!(trim(r"\\.\C:\"), r"\\.\C:\");
        assert_eq!(trim(r"\\.\D:///"), r"\\.\D:/");
        assert_eq!(trim(r"\\?\C:\foo\bar\\"), r"\\?\C:\foo\bar");
        assert_eq!(trim(r"C:\foo\junction\"), r"C:\foo\junction");
    }
}
