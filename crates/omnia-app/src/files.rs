//! Document file I/O helpers, extension rules, and structured file error reports (`UD7`, `UD8`,
//! `UD11`, `UG4`, `UG10`, `PD8`).
//!
//! Atomic writes delegate to [`crate::persist::write_atomic`] rather than duplicating temporary
//! file staging (`ui-plan.md` section 10). Document parsing delegates to [`Doc::load`] and checks
//! every referenced symbol id against [`SymbolLibrary::check_doc`] (`PD8`, `PTC-unknown-symbol`).

use crate::persist;
use gpui::SharedString;
use omnia_doc::Doc;
use omnia_symbols::{SymbolLibrary, UnknownSymbol};
use std::{
    ffi::OsString,
    fmt, fs, io,
    path::{Path, PathBuf},
};

/// File extension for Omnia schematic documents (`UK14`, `UD8`).
pub const OMNIA_EXTENSION: &str = "omnia";

/// Whether `path` carries the `.omnia` extension (case-insensitive).
pub fn has_omnia_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(OMNIA_EXTENSION))
}

/// Appends `.omnia` to `path` when the extension is missing (`UD7`, `UTC-save-untitled`).
pub fn ensure_extension(path: PathBuf) -> PathBuf {
    if has_omnia_extension(&path) {
        return path;
    }
    if path.file_name().is_none() {
        return path;
    }
    let mut raw: OsString = path.into_os_string();
    raw.push(".");
    raw.push(OMNIA_EXTENSION);
    PathBuf::from(raw)
}

/// User-facing file name for error dialogs and status messages (`UD11`, `UTC-save-untitled`).
pub fn display_file_name(path: &Path) -> SharedString {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.display().to_string())
        .into()
}

/// Converts a relative path into an absolute lexical path without resolving symlinks.
pub fn absolutize_path(path: PathBuf) -> PathBuf {
    std::path::absolute(&path).unwrap_or(path)
}

/// Whether `a` and `b` refer to the same file on disk (falling back to lexical comparison when
/// either path does not exist yet).
pub fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let abs_a = std::path::absolute(a).unwrap_or_else(|_| a.to_path_buf());
    let abs_b = std::path::absolute(b).unwrap_or_else(|_| b.to_path_buf());
    if abs_a == abs_b {
        return true;
    }
    match (fs::canonicalize(&abs_a), fs::canonicalize(&abs_b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => {
            if let (Some(pa), Some(na), Some(pb), Some(nb)) = (
                abs_a.parent(),
                abs_a.file_name(),
                abs_b.parent(),
                abs_b.file_name(),
            ) && na == nb
                && let (Ok(cpa), Ok(cpb)) = (fs::canonicalize(pa), fs::canonicalize(pb))
            {
                return cpa == cpb;
            }
            false
        }
    }
}

/// File operation error surfaced by open, save, drop, and picker flows (`UD11`, section 10).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileError {
    Read {
        kind: io::ErrorKind,
        message: String,
    },
    Invalid(String),
    UnknownSymbol(UnknownSymbol),
    NotOmnia,
    Write {
        kind: io::ErrorKind,
        message: String,
    },
    PickerUnavailable(String),
    AlreadyOpen(PathBuf),
}

impl FileError {
    pub fn from_read_io(err: io::Error) -> Self {
        Self::Read {
            kind: err.kind(),
            message: err.to_string(),
        }
    }

    pub fn from_write_io(err: io::Error) -> Self {
        Self::Write {
            kind: err.kind(),
            message: err.to_string(),
        }
    }

    pub fn is_missing(&self) -> bool {
        matches!(
            self,
            Self::Read {
                kind: io::ErrorKind::NotFound,
                ..
            }
        )
    }

    /// Plain-language title for a `UD11` modal error dialog.
    pub fn dialog_title(&self) -> &'static str {
        match self {
            Self::Read { .. } | Self::Invalid(_) | Self::UnknownSymbol(_) => "Failed to Open File",
            Self::NotOmnia => "Cannot Open File",
            Self::Write { .. } => "Failed to Save File",
            Self::AlreadyOpen(_) => "Cannot Save File",
            Self::PickerUnavailable(_) => "File Picker Unavailable",
        }
    }

    /// Plain-language reason for a `UD11` modal error dialog.
    pub fn reason(&self) -> String {
        match self {
            Self::Read { kind, .. } => match kind {
                io::ErrorKind::NotFound => "The file could not be found.".to_owned(),
                io::ErrorKind::PermissionDenied => {
                    "Permission denied when reading the file.".to_owned()
                }
                _ => "The file could not be read.".to_owned(),
            },
            Self::Invalid(msg) => {
                if msg.contains("unsupported test-sheet version") {
                    "Unsupported file version.".to_owned()
                } else {
                    "The file is not a valid Omnia schematic.".to_owned()
                }
            }
            Self::UnknownSymbol(_) => "The file references an unknown symbol.".to_owned(),
            Self::NotOmnia => "Not an Omnia file (.omnia).".to_owned(),
            Self::Write { kind, .. } => match kind {
                io::ErrorKind::PermissionDenied => {
                    "Permission denied when writing the file.".to_owned()
                }
                _ => "The file could not be saved.".to_owned(),
            },
            Self::PickerUnavailable(_) => "Could not open the system file picker.".to_owned(),
            Self::AlreadyOpen(_) => "This file is already open in another tab.".to_owned(),
        }
    }

    /// System or parser detail shown in monospace below the plain-language reason (`UD11`).
    pub fn detail(&self) -> Option<String> {
        match self {
            Self::Read { message, .. }
            | Self::Invalid(message)
            | Self::Write { message, .. }
            | Self::PickerUnavailable(message) => Some(message.clone()),
            Self::UnknownSymbol(err) => Some(err.to_string()),
            Self::AlreadyOpen(path) => Some(path.display().to_string()),
            Self::NotOmnia => None,
        }
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.reason())?;
        if let Some(detail) = self.detail() {
            write!(f, " ({detail})")?;
        }
        Ok(())
    }
}

impl std::error::Error for FileError {}

/// Actions offered by an error dialog (`UD11`, `UTC-open-bad`, `UTC-save-fail`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorAction {
    Cancel,
    Retry,
    SaveAs,
    RemoveFromRecent,
}

/// Structured file error state surfaced by [`crate::Workspace`] for modal error dialogs (`UD11`,
/// `U2.4`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileErrorReport {
    pub title: SharedString,
    pub path: Option<PathBuf>,
    pub rejected_paths: Vec<PathBuf>,
    pub file_name: SharedString,
    pub reason: SharedString,
    pub detail: Option<SharedString>,
    pub error: FileError,
    pub actions: Vec<ErrorAction>,
}

impl FileErrorReport {
    pub fn for_open(path: &Path, error: FileError, offer_remove_recent: bool) -> Self {
        let mut actions = Vec::new();
        if offer_remove_recent && error.is_missing() {
            actions.push(ErrorAction::RemoveFromRecent);
        }
        actions.push(ErrorAction::Cancel);
        Self {
            title: error.dialog_title().into(),
            path: Some(path.to_path_buf()),
            rejected_paths: Vec::new(),
            file_name: display_file_name(path),
            reason: error.reason().into(),
            detail: error.detail().map(Into::into),
            error,
            actions,
        }
    }

    pub fn for_rejected_drop(rejected: Vec<PathBuf>) -> Self {
        let names: Vec<String> = rejected
            .iter()
            .map(|p| display_file_name(p).to_string())
            .collect();
        let file_name: SharedString = names.join(", ").into();
        let detail = if rejected.len() > 1 {
            Some(
                rejected
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into(),
            )
        } else {
            rejected.first().map(|p| p.display().to_string().into())
        };
        let error = FileError::NotOmnia;
        Self {
            title: error.dialog_title().into(),
            path: rejected.first().cloned(),
            rejected_paths: rejected,
            file_name,
            reason: error.reason().into(),
            detail,
            error,
            actions: vec![ErrorAction::Cancel],
        }
    }

    pub fn for_save(path: &Path, error: FileError) -> Self {
        let actions = match &error {
            FileError::Write { .. } => {
                vec![ErrorAction::Retry, ErrorAction::SaveAs, ErrorAction::Cancel]
            }
            _ => vec![ErrorAction::Cancel],
        };
        Self {
            title: error.dialog_title().into(),
            path: Some(path.to_path_buf()),
            rejected_paths: Vec::new(),
            file_name: display_file_name(path),
            reason: error.reason().into(),
            detail: error.detail().map(Into::into),
            error,
            actions,
        }
    }

    pub fn for_picker(error: FileError) -> Self {
        Self {
            title: error.dialog_title().into(),
            path: None,
            rejected_paths: Vec::new(),
            file_name: SharedString::default(),
            reason: error.reason().into(),
            detail: error.detail().map(Into::into),
            error,
            actions: vec![ErrorAction::Cancel],
        }
    }
}

/// Parses RON document bytes and validates every symbol id against `library` (`PD8`,
/// `PTC-unknown-symbol`).
pub fn load_doc_from_bytes(bytes: &[u8], library: &SymbolLibrary) -> Result<Doc, FileError> {
    let doc = Doc::load(bytes).map_err(|err| FileError::Invalid(err.to_string()))?;
    library.check_doc(&doc).map_err(FileError::UnknownSymbol)?;
    Ok(doc)
}

/// Reads `path` on a background thread and parses/checks it as an Omnia document (`D8`, `UD7`,
/// `PD8`).
pub fn load_doc(path: &Path, library: &SymbolLibrary) -> Result<Doc, FileError> {
    let bytes = fs::read(path).map_err(FileError::from_read_io)?;
    load_doc_from_bytes(&bytes, library)
}

/// Serializes `doc` on the UI thread (`UB10`, `UD7`) and returns `(bytes, history_cursor)`.
pub fn serialize_doc(doc: &Doc) -> Result<(Vec<u8>, u64), FileError> {
    let cursor = doc.history_cursor();
    let bytes = doc.save_to_bytes().map_err(FileError::from_write_io)?;
    Ok((bytes, cursor))
}

/// Reuses [`persist::write_atomic`] to write `bytes` to `path` via a sibling temp file,
/// refusing read-only destination files across all platforms (`UD7`, `UINV7`, `UTC-save-fail`).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Ok(meta) = fs::metadata(path)
        && meta.permissions().readonly()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is read-only", path.display()),
        ));
    }
    persist::write_atomic(path, bytes)
}

/// Atomically writes `bytes` to `path` (`UD7`, `UINV7`).
pub fn save_bytes(path: &Path, bytes: &[u8]) -> Result<(), FileError> {
    write_atomic(path, bytes).map_err(FileError::from_write_io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use omnia_doc::{Orient, Part, Pt, Rect, SymbolId};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
        protected: Vec<(PathBuf, fs::Permissions)>,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let path =
                std::env::temp_dir().join(format!("omnia-u2-3-files-{label}-{pid}-{stamp}-{seq}"));
            fs::create_dir_all(&path).expect("create temp test dir");
            Self {
                path,
                protected: Vec::new(),
            }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn restore_on_drop(&mut self, p: PathBuf, original: fs::Permissions) {
            self.protected.push((p, original));
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            for (p, orig) in self.protected.iter().rev() {
                let _ = fs::set_permissions(p, orig.clone());
            }
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn temp_files_in(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .expect("read dir")
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().to_string_lossy().into_owned();
                name.ends_with(".tmp").then_some(name)
            })
            .collect()
    }

    #[test]
    fn ensure_extension_appends_omnia_when_missing() {
        assert_eq!(
            ensure_extension(PathBuf::from("/tmp/b")),
            PathBuf::from("/tmp/b.omnia")
        );
        assert_eq!(
            ensure_extension(PathBuf::from("/tmp/b.omnia")),
            PathBuf::from("/tmp/b.omnia")
        );
        assert_eq!(
            ensure_extension(PathBuf::from("/tmp/B.OMNIA")),
            PathBuf::from("/tmp/B.OMNIA")
        );
        assert_eq!(
            ensure_extension(PathBuf::from("/tmp/circuit.v1")),
            PathBuf::from("/tmp/circuit.v1.omnia")
        );
        assert!(has_omnia_extension(Path::new("a.omnia")));
        assert!(has_omnia_extension(Path::new("a.OMNIA")));
        assert!(!has_omnia_extension(Path::new("notes.txt")));
        assert!(!has_omnia_extension(Path::new("no_ext")));
    }

    #[test]
    fn load_doc_refuses_bad_version_truncated_missing_and_unknown_symbol() {
        let dir = TempDir::new("load-errors");
        let library = SymbolLibrary::builtin();

        // Missing file
        let missing = dir.path().join("missing.omnia");
        let err = load_doc(&missing, &library).unwrap_err();
        assert!(err.is_missing());
        assert_eq!(err.reason(), "The file could not be found.");

        // Version 6 (UTC-open-bad, bumped from v5 for global labels)
        let v6_path = dir.path().join("bad_v6.omnia");
        fs::write(
            &v6_path,
            "(version: 6, revision: 0, part_defs: [], parts: [], wires: [], labels: [], ext: {})",
        )
        .unwrap();
        let err = load_doc(&v6_path, &library).unwrap_err();
        assert_eq!(err.reason(), "Unsupported file version.");
        assert!(err.detail().unwrap().contains("6"));

        // Truncated file
        let trunc_path = dir.path().join("truncated.omnia");
        fs::write(&trunc_path, "(version: 3, revision: 0, part_defs: [").unwrap();
        let err = load_doc(&trunc_path, &library).unwrap_err();
        assert_eq!(err.reason(), "The file is not a valid Omnia schematic.");

        // Unknown symbol id (PD8 / PTC-unknown-symbol)
        let bad_part = Part {
            symbol: SymbolId(999),
            at: Pt::ZERO,
            orient: Orient::IDENTITY,
            designator: "U1".into(),
            value: "BAD".into(),
        };
        let doc = Doc::from_items(
            [(
                bad_part,
                vec![Pt::ZERO],
                Rect::new(Pt::ZERO, Pt::ZERO).unwrap(),
            )],
            [],
            [],
        )
        .unwrap();
        let (bytes, _) = serialize_doc(&doc).unwrap();
        let unknown_path = dir.path().join("unknown_sym.omnia");
        save_bytes(&unknown_path, &bytes).unwrap();
        let err = load_doc(&unknown_path, &library).unwrap_err();
        assert_eq!(
            err,
            FileError::UnknownSymbol(UnknownSymbol {
                symbol: SymbolId(999)
            })
        );
        assert_eq!(err.reason(), "The file references an unknown symbol.");
        assert_eq!(err.detail().as_deref(), Some("unknown symbol id 999"));
    }

    #[test]
    fn write_atomic_refuses_read_only_file_and_unwritable_parent_without_leaving_temp_files() {
        let mut dir = TempDir::new("save-fail");

        // 1. Read-only existing file: bytes unchanged, no temp file left.
        let ro_file = dir.path().join("readonly.omnia");
        save_bytes(&ro_file, b"original-bytes").unwrap();
        let orig_file_perms = fs::metadata(&ro_file).unwrap().permissions();
        let mut perms = orig_file_perms.clone();
        perms.set_readonly(true);
        fs::set_permissions(&ro_file, perms).unwrap();
        dir.restore_on_drop(ro_file.clone(), orig_file_perms);

        let err = save_bytes(&ro_file, b"new-bytes").unwrap_err();
        assert!(matches!(
            err,
            FileError::Write {
                kind: io::ErrorKind::PermissionDenied,
                ..
            }
        ));
        assert_eq!(fs::read(&ro_file).unwrap(), b"original-bytes");
        assert!(temp_files_in(dir.path()).is_empty());

        // 2. Unix 0o555 directory: fails without leaving any temp file.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let ro_dir = dir.path().join("ro_dir");
            fs::create_dir_all(&ro_dir).unwrap();
            let orig_dir_perms = fs::metadata(&ro_dir).unwrap().permissions();
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();
            dir.restore_on_drop(ro_dir.clone(), orig_dir_perms);

            let target_in_ro_dir = ro_dir.join("out.omnia");
            let err = save_bytes(&target_in_ro_dir, b"data").unwrap_err();
            assert!(matches!(err, FileError::Write { .. }));
            assert!(!target_in_ro_dir.exists());
            assert!(temp_files_in(&ro_dir).is_empty());
        }

        // 3. Cross-platform unwritable parent (regular file blocking directory creation/temp file).
        let file_parent = dir.path().join("not_a_dir");
        fs::write(&file_parent, b"blocker").unwrap();
        let target_under_file = file_parent.join("out.omnia");
        let err = save_bytes(&target_under_file, b"data").unwrap_err();
        assert!(matches!(err, FileError::Write { .. }));
        assert_eq!(fs::read(&file_parent).unwrap(), b"blocker");
        assert!(temp_files_in(dir.path()).is_empty());

        // 4. Existing directory as target path: rename failure cleans up any temp file.
        let dir_target = dir.path().join("existing_dir");
        fs::create_dir_all(dir_target.join("child")).unwrap();
        let err = save_bytes(&dir_target, b"data").unwrap_err();
        assert!(matches!(err, FileError::Write { .. }));
        assert!(temp_files_in(dir.path()).is_empty());
    }
}
