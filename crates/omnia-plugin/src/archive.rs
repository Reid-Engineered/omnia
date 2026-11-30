//! Hardened `.oplugin` ZIP archive and directory loader, canonical SHA-256 digests, and
//! deterministic `.oplugin` packer (`EK3`, `ED8`, `EINV9`, `EINV10`).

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
use zip::read::Config;
use zip::result::ZipError;
use zip::unstable::read::ZipIterable;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, PreparedZipFile, ZipArchive, ZipWriter};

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

#[derive(Debug)]
struct Entry {
    size: u64,
    zip: Option<ZipEntry>,
}

#[derive(Debug)]
struct ZipEntry {
    index: usize,
    compressed: u64,
}

struct LockedTempArchive {
    archive: ZipArchive<File>,
    archive_digest: Sha256Digest,
}

impl fmt::Debug for LockedTempArchive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LockedTempArchive")
            .field("archive_digest", &self.archive_digest)
            .finish()
    }
}

#[derive(Debug)]
enum SourceBacking {
    Directory(os_dir::AnchoredDir),
    ArchiveBytes {
        archive: ZipArchive<Cursor<Arc<[u8]>>>,
        archive_digest: Sha256Digest,
    },
    ArchiveTempFile(Mutex<LockedTempArchive>),
}

/// Indexed, read-only plugin source backed by either an anchored directory handle or an immutable
/// staged `.oplugin` ZIP snapshot (`ED8`, `EK3`, `EINV9`, `EINV10`).
///
/// Opening a source validates all `EK3` limits before allocating entry payloads and parses
/// `plugin.toml` into a canonical [`PluginManifest`]. Individual files are read on demand within
/// their indexed size and expansion-ratio reservations.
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
        snapshot: StagedSnapshot,
        ceiling: ArchiveLimits,
        manifest_options: ManifestOptions,
    ) -> Result<Self, PluginError> {
        match snapshot {
            StagedSnapshot::Bytes {
                raw,
                archive_digest,
            } => {
                let compressed_len = raw.len() as u64;
                let cursor = Cursor::new(raw);
                let scanned = scan_zip_headers(cursor.clone(), ceiling)?;
                let mut archive = ZipArchive::new(cursor)?;
                validate_zip_archive(&mut archive, &scanned, ceiling)?;
                let manifest =
                    read_zip_manifest(&mut archive, &scanned.files, ceiling, manifest_options)?;
                let effective = enforce_level_limits(
                    &manifest,
                    ceiling,
                    Some(compressed_len),
                    scanned.total_uncompressed,
                    scanned.total_entries,
                    &scanned.files,
                    &scanned.directories,
                )?;
                Ok(Self {
                    backing: SourceBacking::ArchiveBytes {
                        archive,
                        archive_digest,
                    },
                    manifest,
                    files: scanned.files,
                    limits: effective,
                })
            }
            StagedSnapshot::TempFile {
                mut file,
                compressed_len,
                archive_digest,
            } => {
                file.seek(SeekFrom::Start(0))?;
                let scanned = scan_zip_headers(file.try_clone()?, ceiling)?;
                file.seek(SeekFrom::Start(0))?;
                let mut archive = ZipArchive::new(file)?;
                validate_zip_archive(&mut archive, &scanned, ceiling)?;
                let manifest =
                    read_zip_manifest(&mut archive, &scanned.files, ceiling, manifest_options)?;
                let effective = enforce_level_limits(
                    &manifest,
                    ceiling,
                    Some(compressed_len),
                    scanned.total_uncompressed,
                    scanned.total_entries,
                    &scanned.files,
                    &scanned.directories,
                )?;
                Ok(Self {
                    backing: SourceBacking::ArchiveTempFile(Mutex::new(LockedTempArchive {
                        archive,
                        archive_digest,
                    })),
                    manifest,
                    files: scanned.files,
                    limits: effective,
                })
            }
        }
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
        let effective = enforce_level_limits(
            &manifest,
            ceiling,
            None,
            scanned.total_uncompressed,
            scanned.total_entries,
            &scanned.files,
            &scanned.directories,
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
            SourceBacking::ArchiveBytes { .. } | SourceBacking::ArchiveTempFile(_) => {
                PluginSourceKind::ZipArchive
            }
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
        match (&self.backing, &entry.zip) {
            (SourceBacking::Directory(root), None) => {
                let file = root.open_file(path)?;
                read_file_entry(file, path, entry.size, self.limits.max_entry_uncompressed)
            }
            (SourceBacking::ArchiveBytes { archive, .. }, Some(zip)) => {
                let mut archive = archive.clone();
                read_zip_entry_verified(&mut archive, zip, path, entry.size, self.limits)
            }
            (SourceBacking::ArchiveTempFile(locked), Some(zip)) => {
                let mut guard = locked.lock().expect("archive mutex poisoned");
                read_zip_entry_verified(&mut guard.archive, zip, path, entry.size, self.limits)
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
        match (&self.backing, &entry.zip) {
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
            (SourceBacking::ArchiveBytes { archive, .. }, Some(zip)) => {
                let mut archive = archive.clone();
                stream_zip_entry_verified(&mut archive, zip, path, entry.size, self.limits, sink)
            }
            (SourceBacking::ArchiveTempFile(locked), Some(zip)) => {
                let mut guard = locked.lock().expect("archive mutex poisoned");
                stream_zip_entry_verified(
                    &mut guard.archive,
                    zip,
                    path,
                    entry.size,
                    self.limits,
                    sink,
                )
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
            SourceBacking::ArchiveBytes { archive_digest, .. } => Ok(Some(*archive_digest)),
            SourceBacking::ArchiveTempFile(locked) => {
                let guard = locked.lock().expect("archive mutex poisoned");
                Ok(Some(guard.archive_digest))
            }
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
/// [`LoadOptions`] (for example opting in to reserved IDs for bundled plugins).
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

/// Deterministically packs an open [`PluginSource`] into `.oplugin` ZIP bytes (`EINV9`).
pub fn pack_oplugin_bytes(source: &PluginSource) -> Result<(Vec<u8>, PackSummary), PluginError> {
    source.verify_layout()?;
    let limits = source.manifest.level.archive_limits();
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
/// no backslashes, no drive/stream `:`, no control chars, depth <= `max_depth`).
pub(crate) fn check_relative_path(path: &str, max_depth: usize) -> Result<(), PluginError> {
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

enum StagedSnapshot {
    Bytes {
        raw: Arc<[u8]>,
        archive_digest: Sha256Digest,
    },
    TempFile {
        file: File,
        compressed_len: u64,
        archive_digest: Sha256Digest,
    },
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
) -> Result<StagedSnapshot, PluginError> {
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
            Ok(StagedSnapshot::TempFile {
                file,
                compressed_len: total,
                archive_digest,
            })
        }
        None => Ok(StagedSnapshot::Bytes {
            raw: in_mem.into(),
            archive_digest,
        }),
    }
}

/// Creates a private, owner-only/exclusive temporary file that the OS automatically removes on
/// handle close (unlinked immediately on Unix; `FILE_FLAG_DELETE_ON_CLOSE` + `share_mode(0)` on
/// Windows).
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
                    let _ = fs::remove_file(&path);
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

/// Tracks case-folded file paths, explicit directories, and implicit parent directory prefixes
/// so neither case-insensitive duplicates nor case-insensitive file/directory conflicts (such as
/// `assets` alongside `Assets/sub`) can pass in any entry order.
#[derive(Default)]
struct PathRegistry {
    lower_files: BTreeSet<String>,
    lower_dirs: BTreeMap<String, String>,
    explicit_lower_dirs: BTreeSet<String>,
}

impl PathRegistry {
    fn register(&mut self, path: &str, is_dir: bool) -> Result<(), PluginError> {
        let lower = path.to_ascii_lowercase();
        for (offset, _) in lower.match_indices('/') {
            let parent_lower = &lower[..offset];
            let parent_exact = &path[..offset];
            if self.lower_files.contains(parent_lower) {
                return Err(PluginError::DuplicatePath(path.into()));
            }
            if let Some(prev) = self.lower_dirs.get(parent_lower) {
                if prev != parent_exact {
                    return Err(PluginError::DuplicatePath(path.into()));
                }
            } else {
                self.lower_dirs
                    .insert(parent_lower.to_owned(), parent_exact.to_owned());
            }
        }

        if is_dir {
            if self.lower_files.contains(&lower) {
                return Err(PluginError::DuplicatePath(path.into()));
            }
            if let Some(prev) = self.lower_dirs.get(&lower) {
                if prev != path {
                    return Err(PluginError::DuplicatePath(path.into()));
                }
            } else {
                self.lower_dirs.insert(lower.clone(), path.to_owned());
            }
            if !self.explicit_lower_dirs.insert(lower) {
                return Err(PluginError::DuplicatePath(path.into()));
            }
        } else {
            if self.lower_dirs.contains_key(&lower) || !self.lower_files.insert(lower) {
                return Err(PluginError::DuplicatePath(path.into()));
            }
        }
        Ok(())
    }
}

struct ScannedZip {
    files: BTreeMap<String, Entry>,
    directories: Vec<(usize, String, ZipEntry)>,
    total_uncompressed: u64,
    total_entries: usize,
}

fn scan_zip_headers<R: Read + Seek>(
    reader: R,
    limits: ArchiveLimits,
) -> Result<ScannedZip, PluginError> {
    let mut headers = ZipIterable::try_new(reader, Config::default())?;
    if headers.len() > limits.max_entries {
        return Err(PluginError::TooManyEntries {
            limit: limits.max_entries,
        });
    }
    let mut files = BTreeMap::new();
    let mut registry = PathRegistry::default();
    let mut directories = Vec::new();
    let mut total = 0u64;
    let mut total_entries = 0usize;

    for (index, member) in headers.files()?.enumerate() {
        total_entries += 1;
        if total_entries > limits.max_entries {
            return Err(PluginError::TooManyEntries {
                limit: limits.max_entries,
            });
        }
        let member = member?;
        let raw = utf8("ZIP entry name", member.name_raw())?;
        let path = if member.is_dir() {
            raw.strip_suffix('/').unwrap_or(raw)
        } else {
            raw
        };
        check_relative_path(path, limits.max_path_depth)?;
        if member.is_symlink() {
            return Err(PluginError::Link(path.into()));
        }
        registry.register(path, member.is_dir())?;
        if member.encrypted() {
            return Err(PluginError::InvalidContainer(
                "encrypted ZIP entries are not supported",
            ));
        }
        if !matches!(
            member.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        ) {
            return Err(PluginError::InvalidContainer(
                "unsupported ZIP compression method",
            ));
        }
        if member.unix_mode().is_some_and(|mode| {
            let class = mode & 0o170000;
            class != 0 && class != if member.is_dir() { 0o040000 } else { 0o100000 }
        }) {
            return Err(PluginError::InvalidContainer("unsupported ZIP entry type"));
        }
        let size = member.size();
        let compressed = member.compressed_size();
        check_size(path, size, &mut total, limits)?;
        if member.compression() == CompressionMethod::Stored && size != compressed {
            return Err(PluginError::SizeMismatch(path.into()));
        }
        if size > compressed.saturating_mul(limits.max_ratio) {
            return Err(PluginError::ExpansionRatio {
                path: path.into(),
                max_ratio: limits.max_ratio,
            });
        }
        let zip_entry = ZipEntry { index, compressed };
        if member.is_dir() {
            if size != 0 {
                return Err(PluginError::SizeMismatch(path.into()));
            }
            directories.push((index, path.to_owned(), zip_entry));
            continue;
        }
        files.insert(
            path.to_owned(),
            Entry {
                size,
                zip: Some(zip_entry),
            },
        );
    }

    Ok(ScannedZip {
        files,
        directories,
        total_uncompressed: total,
        total_entries,
    })
}

fn validate_zip_archive<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    scanned: &ScannedZip,
    limits: ArchiveLimits,
) -> Result<(), PluginError> {
    if archive.len() != scanned.total_entries {
        return Err(PluginError::InvalidContainer(
            "inconsistent ZIP entry count",
        ));
    }
    archive.validate_header_consistency()?;
    for (_, path, zip_entry) in &scanned.directories {
        let mut sink = |_chunk: &[u8]| {};
        stream_zip_entry_verified(archive, zip_entry, path, 0, limits, &mut sink)?;
    }
    Ok(())
}

fn read_zip_manifest<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    files: &BTreeMap<String, Entry>,
    limits: ArchiveLimits,
    manifest_options: ManifestOptions,
) -> Result<PluginManifest, PluginError> {
    let entry = files
        .get(MANIFEST_PATH)
        .ok_or_else(|| PluginError::MissingEntry(MANIFEST_PATH.into()))?;
    if entry.size > MAX_MANIFEST_BYTES {
        return Err(PluginError::EntryTooLarge {
            path: MANIFEST_PATH.into(),
            limit: MAX_MANIFEST_BYTES,
            actual: entry.size,
        });
    }
    let zip = entry
        .zip
        .as_ref()
        .expect("ZIP manifest entry must have zip metadata");
    let manifest_limits = ArchiveLimits {
        max_entry_uncompressed: min_u64(limits.max_entry_uncompressed, MAX_MANIFEST_BYTES),
        ..limits
    };
    let bytes = read_zip_entry_verified(archive, zip, MANIFEST_PATH, entry.size, manifest_limits)?;
    PluginManifest::parse_with_options(utf8(MANIFEST_PATH, &bytes)?, manifest_options)
}

fn enforce_level_limits(
    manifest: &PluginManifest,
    ceiling: ArchiveLimits,
    compressed_len: Option<u64>,
    total_uncompressed: u64,
    total_entries: usize,
    files: &BTreeMap<String, Entry>,
    directories: &[(usize, String, ZipEntry)],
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
    for (_, dir_path, _) in directories {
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
        if let Some(zip) = &entry.zip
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
    directories: Vec<(usize, String, ZipEntry)>,
    total_uncompressed: u64,
    total_entries: usize,
}

fn scan_directory(
    root: &os_dir::AnchoredDir,
    limits: ArchiveLimits,
) -> Result<ScannedDirectory, PluginError> {
    let limits = limits.clamp_to_ek3();
    let mut files = BTreeMap::new();
    let mut directories = Vec::new();
    let mut registry = PathRegistry::default();
    let mut remaining_entries = limits.max_entries;
    let mut total_entries = 0usize;
    let mut total = 0u64;

    let mut pending: Vec<(String, os_dir::DirWalkHandle)> =
        vec![(String::new(), root.walk_handle()?)];

    while let Some((prefix, dir_handle)) = pending.pop() {
        let mut children =
            dir_handle.read_entries_bounded(&mut remaining_entries, limits.max_entries)?;
        children.sort_by(|a, b| a.name.cmp(&b.name));
        for child in children {
            total_entries += 1;
            let rel_path = format!("{prefix}{}", child.name);
            check_relative_path(&rel_path, limits.max_path_depth)?;
            if child.is_link {
                return Err(PluginError::Link(rel_path));
            }
            registry.register(&rel_path, child.is_dir)?;
            if child.is_dir {
                let sub = dir_handle.open_subdir(&child.name, &rel_path)?;
                directories.push((
                    0,
                    rel_path.clone(),
                    ZipEntry {
                        index: 0,
                        compressed: 0,
                    },
                ));
                pending.push((format!("{rel_path}/"), sub));
            } else if child.is_file {
                check_size(&rel_path, child.size, &mut total, limits)?;
                files.insert(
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
    }
    Ok(ScannedDirectory {
        files,
        directories,
        total_uncompressed: total,
        total_entries,
    })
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

/// Reads and verifies one ZIP entry from its raw compressed bytes, enforcing CRC-32, exact
/// uncompressed length, actual Deflate consumed compressed bytes (catching trailing padding that
/// tries to hide a > 100:1 expansion ratio), and no over-allocation past `size`.
fn read_zip_entry_verified<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    zip: &ZipEntry,
    path: &str,
    size: u64,
    limits: ArchiveLimits,
) -> Result<Vec<u8>, PluginError> {
    let cap_limit = usize::try_from(size).unwrap_or(usize::MAX);
    let mut out = Vec::new();
    stream_zip_entry_verified(archive, zip, path, size, limits, &mut |chunk| {
        let end = out.len() + chunk.len();
        if end > out.capacity() {
            let capacity = (out.capacity().saturating_mul(2)).max(end).min(cap_limit);
            out.reserve_exact(capacity - out.len());
        }
        out.extend_from_slice(chunk);
    })?;
    Ok(out)
}

fn stream_zip_entry_verified<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    zip: &ZipEntry,
    path: &str,
    size: u64,
    limits: ArchiveLimits,
    sink: &mut impl FnMut(&[u8]),
) -> Result<u64, PluginError> {
    let raw = archive.by_index_raw(zip.index)?;
    let expected_crc = raw.crc32();
    let method = raw.compression();
    let declared_compressed = raw.compressed_size();
    if declared_compressed != zip.compressed {
        return Err(PluginError::SizeMismatch(path.into()));
    }
    let ratio_limit = zip.compressed.saturating_mul(limits.max_ratio);

    match method {
        CompressionMethod::Stored => {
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
            if crc.finalize() != expected_crc {
                return Err(PluginError::CorruptEntry {
                    path: path.into(),
                    error: io::Error::new(io::ErrorKind::InvalidData, "CRC-32 mismatch"),
                });
            }
            Ok(written)
        }
        CompressionMethod::Deflated => {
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
            if crc.finalize() != expected_crc {
                return Err(PluginError::CorruptEntry {
                    path: path.into(),
                    error: io::Error::new(io::ErrorKind::InvalidData, "CRC-32 mismatch"),
                });
            }
            Ok(written)
        }
        _ => Err(PluginError::InvalidContainer(
            "unsupported ZIP compression method",
        )),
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
                let cpath = path_to_cstring(path)?;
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
            let cpath = path_to_cstring(path)?;
            let fd = open_path_nofollow(&cpath, libc::O_RDONLY, path)?;
            let stat = fstat_fd(fd.as_raw_fd())?;
            match stat.st_mode & libc::S_IFMT {
                libc::S_IFDIR => Ok(OpenedRoot::Directory(AnchoredDir { fd })),
                libc::S_IFREG => Ok(OpenedRoot::RegularFile {
                    file: File::from(fd),
                    len: u64::try_from(stat.st_size).unwrap_or(0),
                }),
                _ => Err(PluginError::UnsafePath(path.display().to_string())),
            }
        }

        pub(crate) fn open_regular_file_path(path: &Path) -> Result<(File, u64), PluginError> {
            let cpath = path_to_cstring(path)?;
            let fd = open_path_nofollow(&cpath, libc::O_RDONLY, path)?;
            let stat = fstat_fd(fd.as_raw_fd())?;
            if (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
                return Err(PluginError::InvalidContainer("expected .oplugin archive"));
            }
            Ok((File::from(fd), u64::try_from(stat.st_size).unwrap_or(0)))
        }

        fn path_to_cstring(path: &Path) -> Result<CString, PluginError> {
            let os: &OsStr = path.as_os_str();
            CString::new(os.as_bytes())
                .map_err(|_| PluginError::UnsafePath(path.display().to_string()))
        }

        fn open_path_nofollow(
            cpath: &CStr,
            flags: libc::c_int,
            display: &Path,
        ) -> Result<OwnedFd, PluginError> {
            // SAFETY: `cpath` is a valid NUL-terminated path.
            let raw = unsafe {
                libc::open(
                    cpath.as_ptr(),
                    flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    0,
                )
            };
            if raw < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ELOOP) {
                    return Err(PluginError::Link(display.display().to_string()));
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
            // SAFETY: `dir_fd` is a live directory fd and `cname` is NUL-terminated.
            let raw = unsafe {
                libc::openat(
                    dir_fd,
                    cname.as_ptr(),
                    flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    0,
                )
            };
            if raw < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ELOOP) {
                    return Err(PluginError::Link(rel_path.into()));
                }
                if err.raw_os_error() == Some(libc::ENOTDIR) {
                    // Distinguish a symlink replacing an intermediate directory from a regular file.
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
        use std::mem::{size_of, zeroed};
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::path::Path;
        use std::ptr::{null, null_mut};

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
                let handle = create_root_handle(path, DIR_ACCESS)?;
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
                // Re-open "." relative to the anchored handle so each walk gets an independent
                // directory enumeration cursor without using any pathname.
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
                let mut out = Vec::new();
                // 8-byte aligned buffer for FILE_FULL_DIR_INFO records.
                let mut buf = vec![0u64; 8192];
                let mut first = true;
                loop {
                    let class = if first {
                        FileFullDirectoryRestartInfo
                    } else {
                        FileFullDirectoryInfo
                    };
                    first = false;
                    // SAFETY: `self.handle` is a live directory handle and `buf` is properly
                    // aligned and sized for `FILE_FULL_DIR_INFO`.
                    let ok = unsafe {
                        GetFileInformationByHandleEx(
                            self.handle.as_raw_handle(),
                            class,
                            buf.as_mut_ptr().cast(),
                            (buf.len() * size_of::<u64>()) as u32,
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

                    let base = buf.as_ptr().cast::<u8>();
                    let mut offset = 0usize;
                    loop {
                        // SAFETY: `offset` advances strictly by `NextEntryOffset` within `buf`.
                        let entry = unsafe { &*(base.add(offset).cast::<FILE_FULL_DIR_INFO>()) };
                        let name_u16_len = (entry.FileNameLength as usize) / size_of::<u16>();
                        // SAFETY: `FileName` holds `name_u16_len` UTF-16 code units.
                        let name_slice = unsafe {
                            std::slice::from_raw_parts(entry.FileName.as_ptr(), name_u16_len)
                        };
                        let name = String::from_utf16(name_slice)
                            .map_err(|_| PluginError::UnsafePath("<invalid UTF-16>".into()))?;
                        if name != "." && name != ".." {
                            if *remaining_entries == 0 {
                                return Err(PluginError::TooManyEntries { limit: max_entries });
                            }
                            *remaining_entries -= 1;

                            let attrs = entry.FileAttributes;
                            let is_link = attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                            let is_dir = !is_link && (attrs & FILE_ATTRIBUTE_DIRECTORY != 0);
                            let is_file = !is_link && !is_dir;
                            let size = u64::try_from(entry.EndOfFile).unwrap_or(0);
                            out.push(DirChild {
                                name,
                                is_dir,
                                is_file,
                                is_link,
                                size,
                            });
                        }
                        if entry.NextEntryOffset == 0 {
                            break;
                        }
                        offset = offset.saturating_add(entry.NextEntryOffset as usize);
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
            let handle = create_root_handle(path, DIR_ACCESS | FILE_READ_DATA)?;
            let info = handle_info(&handle)?;
            if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(PluginError::Link(path.display().to_string()));
            }
            if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                return Ok(OpenedRoot::Directory(AnchoredDir { handle }));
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
            // SAFETY: `parent` is a live directory handle, `attrs` and `unicode` live for the call.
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

    pub(crate) use imp::{AnchoredDir, DirWalkHandle, open_regular_file_path, open_root_entry};
}
