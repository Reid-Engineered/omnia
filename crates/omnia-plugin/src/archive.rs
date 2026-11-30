//! Hardened `.oplugin` ZIP archive and directory loader, canonical SHA-256 digests, and
//! deterministic `.oplugin` packer (`EK3`, `ED8`, `EINV9`, `EINV10`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use sha2::{Digest, Sha256};
use zip::read::Config;
use zip::result::ZipError;
use zip::unstable::read::ZipIterable;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, PreparedZipFile, ZipArchive, ZipWriter};

use crate::error::PluginError;
use crate::manifest::{PluginLevel, PluginManifest};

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

struct LockedFileArchive {
    archive: ZipArchive<File>,
    hash_handle: File,
    file_len: u64,
}

impl fmt::Debug for LockedFileArchive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LockedFileArchive")
            .field("file_len", &self.file_len)
            .finish()
    }
}

#[derive(Debug)]
enum SourceBacking {
    Directory(PathBuf),
    ArchiveBytes {
        archive: ZipArchive<Cursor<Arc<[u8]>>>,
        raw: Arc<[u8]>,
    },
    ArchiveFile(Mutex<LockedFileArchive>),
}

/// Indexed, read-only plugin source backed by either an unpacked directory or a `.oplugin` ZIP
/// archive (`ED8`, `EK3`, `EINV9`, `EINV10`).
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

/// Summary returned by [`pack_oplugin`] and [`pack_oplugin_bytes`].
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
        let path = std::path::absolute(path)?;
        let metadata = checked_metadata(&path)?;
        if metadata.is_dir() {
            return Self::index_directory(path, ArchiveLimits::SIDECAR);
        }
        if !metadata.is_file() {
            return Err(PluginError::UnsafePath(path.display().to_string()));
        }
        Self::open_oplugin(&path)
    }

    /// Opens an unpacked plugin directory on disk, refusing symlinks and Windows junctions inside
    /// or at the root (`EINV10`).
    pub fn open_dir(path: &Path) -> Result<Self, PluginError> {
        let path = std::path::absolute(path)?;
        let metadata = checked_metadata(&path)?;
        if !metadata.is_dir() {
            return Err(PluginError::InvalidContainer("expected plugin directory"));
        }
        Self::index_directory(path, ArchiveLimits::SIDECAR)
    }

    /// Opens a `.oplugin` ZIP archive file on disk, enforcing `EK3` limits before allocation.
    pub fn open_oplugin(path: &Path) -> Result<Self, PluginError> {
        Self::open_oplugin_with_limits(path, ArchiveLimits::SIDECAR)
    }

    /// Opens a `.oplugin` ZIP archive file on disk with an explicit upper limit ceiling.
    ///
    /// Once `plugin.toml` is parsed, the manifest's level limits (`EK3`) are still enforced if
    /// they are stricter than `limits`.
    pub fn open_oplugin_with_limits(
        path: &Path,
        limits: ArchiveLimits,
    ) -> Result<Self, PluginError> {
        let path = std::path::absolute(path)?;
        let metadata = checked_metadata(&path)?;
        if !metadata.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("oplugin") {
            return Err(PluginError::InvalidContainer("expected .oplugin archive"));
        }
        let file = open_regular(&path, || checked_metadata(&path))?;
        let file_len = file.metadata()?.len();
        if file_len > limits.max_compressed {
            return Err(PluginError::ArchiveTooLarge {
                limit: limits.max_compressed,
                actual: file_len,
            });
        }
        if file_len <= ArchiveLimits::STANDARD.max_compressed {
            let bytes: Arc<[u8]> = read_bounded(file, file_len, || PluginError::ArchiveTooLarge {
                limit: limits.max_compressed,
                actual: file_len.saturating_add(1),
            })?
            .into();
            if bytes.len() as u64 != file_len {
                return Err(PluginError::SizeMismatch(path.display().to_string()));
            }
            return Self::index_zip_bytes(bytes, limits);
        }
        Self::index_zip_file(file, file_len, limits)
    }

    /// Opens a `.oplugin` ZIP stream within standard Level 0 / Level 1 `EK3` limits (16 MiB
    /// compressed, 64 MiB uncompressed).
    pub fn from_zip(reader: impl Read) -> Result<Self, PluginError> {
        Self::from_zip_with_limits(reader, ArchiveLimits::STANDARD)
    }

    /// Opens a `.oplugin` ZIP stream with an explicit `EK3` limit ceiling (for example
    /// [`ArchiveLimits::SIDECAR`] for Level 2 streams).
    ///
    /// Once `plugin.toml` is parsed, the manifest's level limits are enforced if stricter.
    pub fn from_zip_with_limits(
        reader: impl Read,
        limits: ArchiveLimits,
    ) -> Result<Self, PluginError> {
        let bytes: Arc<[u8]> = read_bounded(reader, limits.max_compressed, || {
            PluginError::ArchiveTooLarge {
                limit: limits.max_compressed,
                actual: limits.max_compressed.saturating_add(1),
            }
        })?
        .into();
        Self::index_zip_bytes(bytes, limits)
    }

    fn index_zip_bytes(bytes: Arc<[u8]>, ceiling: ArchiveLimits) -> Result<Self, PluginError> {
        let compressed_len = bytes.len() as u64;
        let cursor = Cursor::new(Arc::clone(&bytes));
        let scanned = scan_zip_headers(cursor.clone(), ceiling)?;
        let mut archive = ZipArchive::new(cursor)?;
        validate_zip_archive(&mut archive, &scanned.files, &scanned.directories)?;
        let manifest = read_zip_manifest(&mut archive, &scanned.files, ceiling)?;
        let effective = enforce_level_limits(
            &manifest,
            ceiling,
            Some(compressed_len),
            scanned.total_uncompressed,
            &scanned.files,
        )?;
        Ok(Self {
            backing: SourceBacking::ArchiveBytes {
                archive,
                raw: bytes,
            },
            manifest,
            files: scanned.files,
            limits: effective,
        })
    }

    fn index_zip_file(
        file: File,
        file_len: u64,
        ceiling: ArchiveLimits,
    ) -> Result<Self, PluginError> {
        let hash_handle = file.try_clone()?;
        let scanned = scan_zip_headers(file.try_clone()?, ceiling)?;
        let mut archive = ZipArchive::new(file)?;
        validate_zip_archive(&mut archive, &scanned.files, &scanned.directories)?;
        let manifest = read_zip_manifest(&mut archive, &scanned.files, ceiling)?;
        let effective = enforce_level_limits(
            &manifest,
            ceiling,
            Some(file_len),
            scanned.total_uncompressed,
            &scanned.files,
        )?;
        Ok(Self {
            backing: SourceBacking::ArchiveFile(Mutex::new(LockedFileArchive {
                archive,
                hash_handle,
                file_len,
            })),
            manifest,
            files: scanned.files,
            limits: effective,
        })
    }

    fn index_directory(root: PathBuf, ceiling: ArchiveLimits) -> Result<Self, PluginError> {
        let (files, total_uncompressed) = scan_directory(&root, ceiling)?;
        let manifest_entry = files
            .get(MANIFEST_PATH)
            .ok_or_else(|| PluginError::MissingEntry(MANIFEST_PATH.into()))?;
        if manifest_entry.size > MAX_MANIFEST_BYTES {
            return Err(PluginError::EntryTooLarge {
                path: MANIFEST_PATH.into(),
                limit: MAX_MANIFEST_BYTES,
                actual: manifest_entry.size,
            });
        }
        let manifest_path = root.join(MANIFEST_PATH);
        let manifest_file = open_regular(&manifest_path, || {
            directory_entry_metadata(&root, MANIFEST_PATH)
        })?;
        let manifest_bytes = read_file_entry(
            manifest_file,
            MANIFEST_PATH,
            manifest_entry.size,
            MAX_MANIFEST_BYTES,
        )?;
        let manifest = PluginManifest::parse(utf8(MANIFEST_PATH, &manifest_bytes)?)?;
        let effective = enforce_level_limits(&manifest, ceiling, None, total_uncompressed, &files)?;
        Ok(Self {
            backing: SourceBacking::Directory(root),
            manifest,
            files,
            limits: effective,
        })
    }

    /// Returns whether this source is an unpacked directory or a `.oplugin` ZIP archive.
    pub fn kind(&self) -> PluginSourceKind {
        match &self.backing {
            SourceBacking::Directory(_) => PluginSourceKind::Directory,
            SourceBacking::ArchiveBytes { .. } | SourceBacking::ArchiveFile(_) => {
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
                let path_on_disk = root.join(path);
                let file = open_regular(&path_on_disk, || directory_entry_metadata(root, path))?;
                read_file_entry(file, path, entry.size, self.limits.max_entry_uncompressed)
            }
            (SourceBacking::ArchiveBytes { archive, .. }, Some(zip)) => {
                let mut archive = archive.clone();
                let member = archive.by_index(zip.index)?;
                read_zip_entry(
                    member,
                    path,
                    entry.size,
                    self.limits.max_entry_uncompressed,
                    zip.compressed.saturating_mul(self.limits.max_ratio),
                    self.limits.max_ratio,
                )
            }
            (SourceBacking::ArchiveFile(locked), Some(zip)) => {
                let mut guard = locked.lock().expect("archive file mutex poisoned");
                let member = guard.archive.by_index(zip.index)?;
                read_zip_entry(
                    member,
                    path,
                    entry.size,
                    self.limits.max_entry_uncompressed,
                    zip.compressed.saturating_mul(self.limits.max_ratio),
                    self.limits.max_ratio,
                )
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
                let path_on_disk = root.join(path);
                let file = open_regular(&path_on_disk, || directory_entry_metadata(root, path))?;
                stream_entry_bounded(
                    file,
                    path,
                    entry.size,
                    self.limits.max_entry_uncompressed,
                    self.limits.max_ratio,
                    false,
                    sink,
                )
            }
            (SourceBacking::ArchiveBytes { archive, .. }, Some(zip)) => {
                let mut archive = archive.clone();
                let member = archive.by_index(zip.index)?;
                stream_entry_bounded(
                    member,
                    path,
                    entry.size,
                    zip.compressed.saturating_mul(self.limits.max_ratio),
                    self.limits.max_ratio,
                    true,
                    sink,
                )
            }
            (SourceBacking::ArchiveFile(locked), Some(zip)) => {
                let mut guard = locked.lock().expect("archive file mutex poisoned");
                let member = guard.archive.by_index(zip.index)?;
                stream_entry_bounded(
                    member,
                    path,
                    entry.size,
                    zip.compressed.saturating_mul(self.limits.max_ratio),
                    self.limits.max_ratio,
                    true,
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

    /// Verifies the declared layout and streams every indexed file to check size, ratio and CRC
    /// integrity, returning the canonical [`Sha256Digest`] of the entire plugin tree.
    pub fn verify_all(&self) -> Result<Sha256Digest, PluginError> {
        self.verify_layout()?;
        self.tree_digest()
    }

    /// Computes the raw SHA-256 digest of the `.oplugin` archive bytes, or `Ok(None)` when backed
    /// by an unpacked directory.
    pub fn archive_digest(&self) -> Result<Option<Sha256Digest>, PluginError> {
        match &self.backing {
            SourceBacking::Directory(_) => Ok(None),
            SourceBacking::ArchiveBytes { raw, .. } => Ok(Some(sha256_bytes(raw))),
            SourceBacking::ArchiveFile(locked) => {
                let mut guard = locked.lock().expect("archive file mutex poisoned");
                let file_len = guard.file_len;
                guard.hash_handle.seek(SeekFrom::Start(0))?;
                let mut hasher = Sha256::new();
                let mut written = 0u64;
                let mut chunk = [0u8; 8192];
                loop {
                    let remaining_plus_one = (file_len - written).saturating_add(1);
                    let request = (chunk.len() as u64).min(remaining_plus_one) as usize;
                    let count = match guard.hash_handle.read(&mut chunk[..request]) {
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        result => result?,
                    };
                    if count == 0 {
                        break;
                    }
                    written = written.saturating_add(count as u64);
                    if written > file_len {
                        return Err(PluginError::SizeMismatch(".oplugin archive".into()));
                    }
                    hasher.update(&chunk[..count]);
                }
                if written != file_len {
                    return Err(PluginError::SizeMismatch(".oplugin archive".into()));
                }
                Ok(Some(Sha256Digest(hasher.finalize().into())))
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
/// `EINV9`), refusing symlinks/junctions and enforcing `EK3` path/count/size limits.
///
/// The encoding matches [`PluginSource::tree_digest`] and [`PluginSource::subtree_digest`] byte
/// for byte.
pub fn hash_directory_tree(dir: &Path) -> Result<Sha256Digest, PluginError> {
    let root = std::path::absolute(dir)?;
    let metadata = checked_metadata(&root)?;
    if !metadata.is_dir() {
        return Err(PluginError::InvalidContainer("expected directory"));
    }
    let limits = ArchiveLimits::SIDECAR;
    let (files, _total) = scan_directory(&root, limits)?;
    if files.is_empty() {
        return Err(PluginError::MissingEntry(root.display().to_string()));
    }
    let mut hasher = Sha256::new();
    hasher.update(TREE_HASH_DOMAIN);
    hasher.update((files.len() as u64).to_le_bytes());
    for (path, entry) in &files {
        hasher.update((path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update(entry.size.to_le_bytes());
        let path_on_disk = root.join(path);
        let file = open_regular(&path_on_disk, || directory_entry_metadata(&root, path))?;
        stream_entry_bounded(
            file,
            path,
            entry.size,
            limits.max_entry_uncompressed,
            limits.max_ratio,
            false,
            &mut |chunk| hasher.update(chunk),
        )?;
    }
    Ok(Sha256Digest(hasher.finalize().into()))
}

/// Packs a validated plugin directory into a deterministic `.oplugin` ZIP archive (`ED8`, `EINV9`).
///
/// Refuses to overwrite an existing output path or follow links.
pub fn pack_oplugin(dir: &Path, out_path: &Path) -> Result<PackSummary, PluginError> {
    if out_path.extension().and_then(|ext| ext.to_str()) != Some("oplugin") {
        return Err(PluginError::InvalidContainer(
            "output extension must be .oplugin",
        ));
    }
    let source = PluginSource::open_dir(dir)?;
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
    let reopened = PluginSource::from_zip_with_limits(bytes.as_slice(), limits)?;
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

struct ScannedZip {
    files: BTreeMap<String, Entry>,
    directories: Vec<(usize, String)>,
    total_uncompressed: u64,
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
    let mut paths = BTreeSet::new();
    let mut lower_paths = BTreeSet::new();
    let mut directories = Vec::new();
    let mut total = 0u64;

    for (index, member) in headers.files()?.enumerate() {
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
        if !paths.insert(path.to_owned()) || !lower_paths.insert(path.to_ascii_lowercase()) {
            return Err(PluginError::DuplicatePath(path.into()));
        }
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
        if size > compressed.saturating_mul(limits.max_ratio) {
            return Err(PluginError::ExpansionRatio {
                path: path.into(),
                max_ratio: limits.max_ratio,
            });
        }
        if member.is_dir() {
            if size != 0 {
                return Err(PluginError::SizeMismatch(path.into()));
            }
            directories.push((index, path.to_owned()));
            continue;
        }
        files.insert(
            path.to_owned(),
            Entry {
                size,
                zip: Some(ZipEntry { index, compressed }),
            },
        );
    }

    for path in &paths {
        if path
            .match_indices('/')
            .any(|(offset, _)| files.contains_key(&path[..offset]))
        {
            return Err(PluginError::DuplicatePath(path.clone()));
        }
    }

    Ok(ScannedZip {
        files,
        directories,
        total_uncompressed: total,
    })
}

fn validate_zip_archive<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    files: &BTreeMap<String, Entry>,
    directories: &[(usize, String)],
) -> Result<(), PluginError> {
    if archive.len() != files.len() + directories.len() {
        return Err(PluginError::InvalidContainer(
            "inconsistent ZIP entry count",
        ));
    }
    archive.validate_header_consistency()?;
    for (index, path) in directories {
        read_zip_entry(archive.by_index(*index)?, path, 0, 0, 0, MAX_RATIO)?;
    }
    Ok(())
}

fn read_zip_manifest<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    files: &BTreeMap<String, Entry>,
    limits: ArchiveLimits,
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
    let member = archive.by_index(zip.index)?;
    let bytes = read_zip_entry(
        member,
        MANIFEST_PATH,
        entry.size,
        MAX_MANIFEST_BYTES,
        zip.compressed.saturating_mul(limits.max_ratio),
        limits.max_ratio,
    )?;
    PluginManifest::parse(utf8(MANIFEST_PATH, &bytes)?)
}

fn enforce_level_limits(
    manifest: &PluginManifest,
    ceiling: ArchiveLimits,
    compressed_len: Option<u64>,
    total_uncompressed: u64,
    files: &BTreeMap<String, Entry>,
) -> Result<ArchiveLimits, PluginError> {
    let effective = ceiling.tighten(manifest.level.archive_limits());
    if let Some(actual) = compressed_len
        && actual > effective.max_compressed
    {
        return Err(PluginError::ArchiveTooLarge {
            limit: effective.max_compressed,
            actual,
        });
    }
    if total_uncompressed > effective.max_uncompressed_total {
        return Err(PluginError::TotalTooLarge {
            limit: effective.max_uncompressed_total,
            actual: total_uncompressed,
        });
    }
    for (path, entry) in files {
        if entry.size > effective.max_entry_uncompressed {
            return Err(PluginError::EntryTooLarge {
                path: path.clone(),
                limit: effective.max_entry_uncompressed,
                actual: entry.size,
            });
        }
    }
    // Level 2 archives always cap `plugin.toml` itself at MAX_MANIFEST_BYTES, checked earlier.
    debug_assert!(
        manifest.level == PluginLevel::Sidecar || effective.max_compressed <= MAX_ARCHIVE_STANDARD
    );
    Ok(effective)
}

fn scan_directory(
    root: &Path,
    limits: ArchiveLimits,
) -> Result<(BTreeMap<String, Entry>, u64), PluginError> {
    let mut files = BTreeMap::new();
    let mut lower_paths = BTreeSet::new();
    let mut pending = vec![(String::new(), root.to_path_buf())];
    let mut count = 0usize;
    let mut total = 0u64;

    while let Some((prefix, dir)) = pending.pop() {
        let mut children: Vec<_> = fs::read_dir(&dir)?.collect::<Result<Vec<_>, _>>()?;
        children.sort_by_key(|e| e.file_name());
        for entry in children {
            count += 1;
            if count > limits.max_entries {
                return Err(PluginError::TooManyEntries {
                    limit: limits.max_entries,
                });
            }
            let file_name = entry.file_name();
            let file_name = file_name
                .to_str()
                .ok_or_else(|| PluginError::UnsafePath(entry.path().display().to_string()))?;
            let rel_path = format!("{prefix}{file_name}");
            check_relative_path(&rel_path, limits.max_path_depth)?;
            if !lower_paths.insert(rel_path.to_ascii_lowercase()) {
                return Err(PluginError::DuplicatePath(rel_path));
            }
            let disk_path = entry.path();
            let metadata = checked_metadata(&disk_path)?;
            if metadata.is_dir() {
                pending.push((format!("{rel_path}/"), disk_path));
            } else if metadata.is_file() {
                let size = metadata.len();
                check_size(&rel_path, size, &mut total, limits)?;
                files.insert(rel_path, Entry { size, zip: None });
            } else {
                return Err(PluginError::UnsafePath(rel_path));
            }
        }
    }
    Ok((files, total))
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

fn checked_metadata(path: &Path) -> Result<Metadata, PluginError> {
    let metadata = fs::symlink_metadata(path)?;
    if is_link(&metadata) {
        return Err(PluginError::Link(path.display().to_string()));
    }
    Ok(metadata)
}

fn require_directory(path: &Path) -> Result<(), PluginError> {
    if !checked_metadata(path)?.is_dir() {
        return Err(PluginError::UnsafePath(path.display().to_string()));
    }
    Ok(())
}

fn directory_entry_metadata(root: &Path, path: &str) -> Result<Metadata, PluginError> {
    require_directory(root)?;
    let mut current = root.to_path_buf();
    let mut components = path.split('/').peekable();
    while let Some(component) = components.next() {
        current.push(component);
        if components.peek().is_none() {
            return checked_metadata(&current);
        }
        require_directory(&current)?;
    }
    Err(PluginError::UnsafePath(path.into()))
}

fn open_regular(
    path: &Path,
    check_metadata: impl Fn() -> Result<Metadata, PluginError>,
) -> Result<File, PluginError> {
    if !check_metadata()?.is_file() {
        return Err(PluginError::UnsafePath(path.display().to_string()));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if is_link(&metadata) {
        return Err(PluginError::Link(path.display().to_string()));
    }
    if !metadata.is_file() || !check_metadata()?.is_file() {
        return Err(PluginError::UnsafePath(path.display().to_string()));
    }
    Ok(file)
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & REPARSE_POINT != 0 || metadata.file_type().is_symlink()
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn utf8<'a>(path: &str, bytes: &'a [u8]) -> Result<&'a str, PluginError> {
    std::str::from_utf8(bytes).map_err(|error| PluginError::NotUtf8 {
        path: path.into(),
        offset: error.valid_up_to(),
    })
}

fn read_zip_entry(
    reader: impl Read,
    path: &str,
    size: u64,
    entry_limit: u64,
    ratio_limit: u64,
    max_ratio: u64,
) -> Result<Vec<u8>, PluginError> {
    let bytes = read_bounded(reader, size, || {
        if size == entry_limit && entry_limit != 0 {
            PluginError::EntryTooLarge {
                path: path.into(),
                limit: entry_limit,
                actual: size.saturating_add(1),
            }
        } else if size == ratio_limit && ratio_limit != 0 {
            PluginError::ExpansionRatio {
                path: path.into(),
                max_ratio,
            }
        } else {
            PluginError::SizeMismatch(path.into())
        }
    })
    .map_err(|error| match error {
        PluginError::Io(error) => PluginError::CorruptEntry {
            path: path.into(),
            error,
        },
        error => error,
    })?;
    if bytes.len() as u64 != size {
        return Err(PluginError::SizeMismatch(path.into()));
    }
    Ok(bytes)
}

fn read_file_entry(
    reader: impl Read,
    path: &str,
    size: u64,
    entry_limit: u64,
) -> Result<Vec<u8>, PluginError> {
    let bytes = read_bounded(reader, size, || {
        if size == entry_limit && entry_limit != 0 {
            PluginError::EntryTooLarge {
                path: path.into(),
                limit: entry_limit,
                actual: size.saturating_add(1),
            }
        } else {
            PluginError::SizeMismatch(path.into())
        }
    })?;
    if bytes.len() as u64 != size {
        return Err(PluginError::SizeMismatch(path.into()));
    }
    Ok(bytes)
}

fn stream_entry_bounded(
    mut reader: impl Read,
    path: &str,
    size: u64,
    ratio_or_entry_limit: u64,
    max_ratio: u64,
    is_zip: bool,
    sink: &mut impl FnMut(&[u8]),
) -> Result<u64, PluginError> {
    let mut written = 0u64;
    let mut chunk = [0u8; 8192];
    loop {
        let remaining_plus_one = (size - written).saturating_add(1);
        let request = (chunk.len() as u64).min(remaining_plus_one) as usize;
        let count = match reader.read(&mut chunk[..request]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                return Err(if is_zip {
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
        if next > size {
            return Err(
                if is_zip && size == ratio_or_entry_limit && ratio_or_entry_limit != 0 {
                    PluginError::ExpansionRatio {
                        path: path.into(),
                        max_ratio,
                    }
                } else {
                    PluginError::SizeMismatch(path.into())
                },
            );
        }
        sink(&chunk[..count]);
        written = next;
    }
    if written != size {
        return Err(PluginError::SizeMismatch(path.into()));
    }
    Ok(written)
}

fn read_bounded(
    mut reader: impl Read,
    limit: u64,
    overflow: impl FnOnce() -> PluginError,
) -> Result<Vec<u8>, PluginError> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let remaining_plus_one = (limit - bytes.len() as u64).saturating_add(1);
        let request = (chunk.len() as u64).min(remaining_plus_one) as usize;
        let count = match reader.read(&mut chunk[..request]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            return Ok(bytes);
        }
        let end = bytes.len() + count;
        if end as u64 > limit {
            return Err(overflow());
        }
        if end > bytes.capacity() {
            let cap_limit = usize::try_from(limit).unwrap_or(usize::MAX);
            let capacity = (bytes.capacity().saturating_mul(2)).max(end).min(cap_limit);
            bytes.reserve_exact(capacity - bytes.len());
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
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
