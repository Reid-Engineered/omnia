//! Autosave recovery copies, idle/gesture deferral, and launch-time recovery dialog (`UD9`,
//! `UD10`, `UD11`, `UK12`, `UQ5`, `UINV1`, `UINV9`, `UINV10`, `UINV13`, `UB10`, `UTC-recovery`).
//!
//! - While any open document has unsaved, un-autosaved changes and `Prefs::autosave` is enabled
//!   (`UQ5`), a single timer is armed for `AUTOSAVE_INTERVAL` (60 s) from the first unsaved edit
//!   (`UK12`, `UINV9`). When all documents are clean, already autosaved, or closed, no timer exists.
//! - When due, autosave defers while any open canvas is mid-gesture (`UB10`) or within
//!   `INPUT_IDLE_DEFER` (2 s) of the last user input (`UK12`).
//! - Serialization runs on the UI thread via `files::serialize_doc` (`UB10`), and atomic file writes
//!   (`recovery/<id>.omnia` then `recovery/<id>.ron`) run on the background executor (`UD9`).
//! - Saving, undoing back to clean, discarding at close, closing an unmodified document, or a
//!   clean quit deletes the document's recovery files and cancels any in-flight write (`UD9`).

use crate::{
    dialogs::{attach_dialog_nav, dialog_card},
    document::{DocState, Document},
    files::{self, OMNIA_EXTENSION},
    persist::{self, PersistError, Prefs},
    theme,
    toast::{ToastKind, ToastLayer},
    widgets::{ButtonVariant, Icon, TextButton},
    workspace::Workspace,
};
use gpui::{
    App, Context, Entity, EntityId, EventEmitter, FocusHandle, FontWeight, Global, IntoElement,
    ParentElement as _, Render, SharedString, Task, Window, div, prelude::*, px,
};
use omnia_canvas::{SheetCanvas, tool::ToolState};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Delay from first unsaved edit before autosaving (`UK12`).
pub const AUTOSAVE_INTERVAL: Duration = Duration::from_secs(60);
/// Quiet window required after recent pointer/keyboard input before autosaving (`UK12`).
pub const INPUT_IDLE_DEFER: Duration = Duration::from_secs(2);
/// Retry interval when autosave is deferred by an active canvas gesture or in-flight save.
pub const GESTURE_RETRY_DELAY: Duration = Duration::from_millis(500);
/// File extension of recovery metadata sidecar files (`UD9`).
pub const RECOVERY_META_EXTENSION: &str = "ron";

static LAUNCH_NANOS: OnceLock<u128> = OnceLock::new();
static RECOVERY_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Configured `recovery/` directory under the per-user state dir (`UD9`, `UD10`).
///
/// Installed on launch from [`crate::persist::Dirs::from_env`], or explicitly by tests so isolated
/// headless window tests never read or write the user's real recovery directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryDir(pub PathBuf);

impl Global for RecoveryDir {}

/// Whether a recovery copy came from a path-backed file or an untitled tab (`UD9`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecoveryOrigin {
    Path(PathBuf),
    Untitled,
}

/// Sidecar metadata written alongside `<id>.omnia` in `recovery/<id>.ron` (`UD9`, `UINV10`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryMeta {
    pub origin: RecoveryOrigin,
    pub display_name: String,
    pub saved_at: SystemTime,
}

impl RecoveryMeta {
    /// Validates origin path, display name, and timestamp (`UINV10`).
    pub fn validate(&self) -> Result<(), PersistError> {
        if self.display_name.is_empty() {
            return Err(PersistError::Format(
                "recovery display name must not be empty".to_owned(),
            ));
        }
        if let RecoveryOrigin::Path(path) = &self.origin
            && path.as_os_str().is_empty()
        {
            return Err(PersistError::Format(
                "recovery origin path must not be empty".to_owned(),
            ));
        }
        if self.saved_at.duration_since(UNIX_EPOCH).is_err() {
            return Err(PersistError::Format(
                "recovery timestamp must not precede the Unix epoch".to_owned(),
            ));
        }
        Ok(())
    }

    /// Serializes metadata to deterministic RON with `\n` endings (`UINV10`).
    pub fn to_ron_string(&self) -> Result<String, PersistError> {
        self.validate()?;
        let config = ron::ser::PrettyConfig::new()
            .struct_names(true)
            .new_line("\n");
        let mut text = ron::ser::to_string_pretty(self, config)
            .map_err(|err| PersistError::Format(err.to_string()))?;
        text.push('\n');
        Ok(text)
    }

    /// Parses and validates metadata from RON text.
    pub fn from_ron_str(text: &str) -> Result<Self, PersistError> {
        let meta: Self =
            ron::from_str(text).map_err(|err| PersistError::Format(err.to_string()))?;
        meta.validate()?;
        Ok(meta)
    }

    /// Reads and validates `<id>.ron` from disk.
    pub fn load(path: &Path) -> Result<Self, PersistError> {
        let bytes = fs::read(path)?;
        let text = String::from_utf8(bytes)
            .map_err(|err| PersistError::Format(format!("invalid UTF-8: {err}")))?;
        Self::from_ron_str(&text)
    }
}

/// Discovered valid recovery pair (`<id>.omnia` + `<id>.ron`) ready to offer at launch (`UD9`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryEntry {
    pub id: String,
    pub meta: RecoveryMeta,
    pub doc_path: PathBuf,
    pub meta_path: PathBuf,
}

/// Generates a unique recovery id `<pid>-<launch_nanos>-<counter>` without extra dependencies (`UD9`).
pub fn next_recovery_id() -> String {
    let pid = std::process::id();
    let launch = *LAUNCH_NANOS.get_or_init(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    });
    let counter = RECOVERY_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{pid}-{launch}-{counter}")
}

/// Returns `(doc_path, meta_path)` for recovery `id` inside `dir`.
pub fn recovery_paths(dir: &Path, id: &str) -> (PathBuf, PathBuf) {
    (
        dir.join(format!("{id}.{OMNIA_EXTENSION}")),
        dir.join(format!("{id}.{RECOVERY_META_EXTENSION}")),
    )
}

fn remove_ignoring_not_found(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Atomically writes `<id>.omnia` then `<id>.ron`, aborting and cleaning up if `cancelled` is set.
///
/// Returns `Ok(true)` when both files were written without cancellation, or `Ok(false)` when
/// cancelled before or during the write.
pub fn write_recovery_copy(
    dir: &Path,
    id: &str,
    doc_bytes: &[u8],
    meta: &RecoveryMeta,
    cancelled: &AtomicBool,
) -> io::Result<bool> {
    if cancelled.load(Ordering::Acquire) {
        return Ok(false);
    }
    let meta_ron = meta
        .to_ron_string()
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;
    let (doc_path, meta_path) = recovery_paths(dir, id);

    persist::write_atomic(&doc_path, doc_bytes)?;
    if cancelled.load(Ordering::Acquire) {
        let _ = remove_ignoring_not_found(&doc_path);
        return Ok(false);
    }

    if let Err(err) = persist::write_atomic(&meta_path, meta_ron.as_bytes()) {
        let _ = remove_ignoring_not_found(&doc_path);
        return Err(err);
    }
    if cancelled.load(Ordering::Acquire) {
        delete_recovery_files(dir, id);
        return Ok(false);
    }

    Ok(true)
}

/// Deletes `<id>.omnia` and `<id>.ron` from `dir`, ignoring missing files (`UD9`).
pub fn delete_recovery_files(dir: &Path, id: &str) {
    let (doc_path, meta_path) = recovery_paths(dir, id);
    let _ = remove_ignoring_not_found(&doc_path);
    let _ = remove_ignoring_not_found(&meta_path);
}

fn valid_recovery_stem(stem: &str) -> bool {
    !stem.is_empty()
        && !stem.starts_with('.')
        && stem != "."
        && stem != ".."
        && !stem.contains('/')
        && !stem.contains('\\')
}

/// Scans `dir` for complete, valid recovery pairs sorted newest first (`UD9`).
///
/// Ignores missing directories, `.tmp` files, corrupt `.ron` metadata, and orphan `.ron`/`.omnia`
/// files whose companion file is missing.
pub fn scan_recovery_dir(dir: &Path) -> Vec<RecoveryEntry> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for item in read_dir.flatten() {
        let path = item.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if ext != RECOVERY_META_EXTENSION {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !valid_recovery_stem(stem) {
            continue;
        }
        let (doc_path, meta_path) = recovery_paths(dir, stem);
        if !doc_path.is_file() {
            continue;
        }
        let Ok(meta) = RecoveryMeta::load(&meta_path) else {
            continue;
        };
        entries.push(RecoveryEntry {
            id: stem.to_owned(),
            meta,
            doc_path,
            meta_path,
        });
    }
    entries.sort_by(|a, b| {
        b.meta
            .saved_at
            .cmp(&a.meta.saved_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    entries
}

/// Returns whether `canvas` currently has an active interaction or animation (`UK12`, `UB10`).
pub fn canvas_has_active_gesture(canvas: &SheetCanvas, cx: &App) -> bool {
    if canvas.navigator().is_dragging() || canvas.is_animating() || canvas.is_editing_label(cx) {
        return true;
    }
    let Some(overlay) = canvas.overlay() else {
        return false;
    };
    let overlay_ref = overlay.read(cx);
    if overlay_ref.rubber_band().is_some() {
        return true;
    }
    match overlay_ref.tool_state() {
        ToolState::Dragging(_) | ToolState::DraggingSegment(_) => true,
        ToolState::Placing(place) => place.pressed,
        ToolState::Pasting(paste) => paste.pressed,
        ToolState::Wiring(wire) => wire.start.is_some(),
        ToolState::ZoomingArea(zoom) => zoom.is_dragging(),
        ToolState::Labeling(_) => overlay_ref.is_editing_label(),
        ToolState::Idle | ToolState::Hovering(_) => false,
    }
}

/// Whether autosave is enabled by preferences (`UQ5` default `true`).
pub fn autosave_enabled(cx: &App) -> bool {
    cx.try_global::<Prefs>().is_none_or(|prefs| prefs.autosave)
}

fn recovery_dir(cx: &App) -> Option<PathBuf> {
    cx.try_global::<RecoveryDir>().map(|dir| dir.0.clone())
}

fn spawn_delete(dir: PathBuf, id: String, cx: &App) {
    cx.background_executor()
        .spawn(async move {
            delete_recovery_files(&dir, &id);
        })
        .detach();
}

#[derive(Default)]
struct DocAutosave {
    recovery_id: Option<String>,
    has_files_on_disk: bool,
    autosaved_cursor: Option<u64>,
    due_at: Option<Instant>,
    in_flight_cursor: Option<u64>,
    in_flight_token: Option<u64>,
}

pub(crate) struct WriteFinished {
    pub(crate) doc_id: EntityId,
    pub(crate) token: u64,
    pub(crate) written_cursor: u64,
    pub(crate) doc_name: String,
    pub(crate) dir: PathBuf,
    pub(crate) result: io::Result<bool>,
}

struct InFlightWrite {
    recovery_id: String,
    cancelled: Arc<AtomicBool>,
}

/// Per-workspace autosave scheduler and recovery-file lifecycle owner (`UD9`, `UK12`, `UINV9`).
pub(crate) struct AutosaveState {
    docs: HashMap<EntityId, DocAutosave>,
    owned_ids_on_disk: HashSet<String>,
    in_flight: HashMap<u64, InFlightWrite>,
    next_write_token: u64,
    last_input: Rc<Cell<Option<Instant>>>,
    deferred_until: Option<Instant>,
    timer_task: Option<Task<()>>,
    timer_deadline: Option<Instant>,
    timer_generation: u64,
}

impl Default for AutosaveState {
    fn default() -> Self {
        Self::new()
    }
}

impl AutosaveState {
    pub(crate) fn new() -> Self {
        Self {
            docs: HashMap::new(),
            owned_ids_on_disk: HashSet::new(),
            in_flight: HashMap::new(),
            next_write_token: 0,
            last_input: Rc::new(Cell::new(None)),
            deferred_until: None,
            timer_task: None,
            timer_deadline: None,
            timer_generation: 0,
        }
    }

    pub(crate) fn input_clock(&self) -> Rc<Cell<Option<Instant>>> {
        self.last_input.clone()
    }

    pub(crate) fn record_user_input(&self, cx: &App) {
        self.last_input.set(Some(cx.background_executor().now()));
    }

    /// Whether a single autosave timer task is currently armed (`UINV9`).
    pub(crate) fn has_active_timer(&self) -> bool {
        self.timer_task.is_some()
    }

    /// Binds a restored document to its pre-existing `recovery_id` without arming a timer until the
    /// user makes a further edit (`UD9`, `UINV9`).
    pub(crate) fn adopt_recovered(
        &mut self,
        doc_id: EntityId,
        recovery_id: String,
        cursor: u64,
        docs: &[Entity<Document>],
        cx: &mut Context<Workspace>,
    ) {
        self.owned_ids_on_disk.insert(recovery_id.clone());
        self.docs.insert(
            doc_id,
            DocAutosave {
                recovery_id: Some(recovery_id),
                has_files_on_disk: true,
                autosaved_cursor: Some(cursor),
                due_at: None,
                in_flight_cursor: None,
                in_flight_token: None,
            },
        );
        self.sync_timer(docs, cx);
    }

    /// Responds to a document change or modified-state transition (`UD9`, `UINV9`).
    pub(crate) fn on_doc_changed(
        &mut self,
        doc_handle: &Entity<Document>,
        docs: &[Entity<Document>],
        cx: &mut Context<Workspace>,
    ) {
        let doc_id = doc_handle.entity_id();
        let (state, modified, cursor) = {
            let doc = doc_handle.read(cx);
            (
                doc.state(),
                doc.is_modified(cx),
                doc.doc().read(cx).history_cursor(),
            )
        };
        if state == DocState::Loading {
            return;
        }
        if !modified {
            self.clear_and_delete_doc(doc_id, cx);
            self.sync_timer(docs, cx);
            return;
        }
        let now = cx.background_executor().now();
        let entry = self.docs.entry(doc_id).or_default();
        let already_covered =
            entry.autosaved_cursor == Some(cursor) || entry.in_flight_cursor == Some(cursor);
        if already_covered {
            entry.due_at = None;
        } else if entry.due_at.is_none() {
            entry.due_at = Some(now + AUTOSAVE_INTERVAL);
        }
        self.sync_timer(docs, cx);
    }

    /// Cleans up recovery files when `doc_handle` finishes saving, re-arming if post-save edits
    /// happened while the save was in flight (`UD9`, `UINV9`).
    pub(crate) fn on_doc_saved(
        &mut self,
        doc_handle: &Entity<Document>,
        docs: &[Entity<Document>],
        cx: &mut Context<Workspace>,
    ) {
        let doc_id = doc_handle.entity_id();
        self.clear_and_delete_doc(doc_id, cx);
        let doc = doc_handle.read(cx);
        if doc.state() == DocState::Ready && doc.is_modified(cx) {
            let now = cx.background_executor().now();
            self.docs.entry(doc_id).or_default().due_at = Some(now + AUTOSAVE_INTERVAL);
        }
        self.sync_timer(docs, cx);
    }

    /// Deletes recovery files and cancels in-flight writes when a tab is closed or discarded (`UD9`).
    pub(crate) fn on_doc_removed(
        &mut self,
        doc_id: EntityId,
        docs: &[Entity<Document>],
        cx: &mut Context<Workspace>,
    ) {
        self.clear_and_delete_doc(doc_id, cx);
        self.sync_timer(docs, cx);
    }

    /// Re-evaluates timer state after `Prefs::autosave` changes (`UD14`, `UINV9`).
    pub(crate) fn sync_prefs(&mut self, docs: &[Entity<Document>], cx: &mut Context<Workspace>) {
        if autosave_enabled(cx) {
            let now = cx.background_executor().now();
            for doc_handle in docs {
                let doc = doc_handle.read(cx);
                if doc.state() == DocState::Ready && doc.is_modified(cx) {
                    let cursor = doc.doc().read(cx).history_cursor();
                    let entry = self.docs.entry(doc_handle.entity_id()).or_default();
                    let covered = entry.autosaved_cursor == Some(cursor)
                        || entry.in_flight_cursor == Some(cursor);
                    if !covered && entry.due_at.is_none() {
                        entry.due_at = Some(now + AUTOSAVE_INTERVAL);
                    }
                }
            }
        }
        self.sync_timer(docs, cx);
    }

    /// Cancels timers/in-flight writes and synchronously removes all owned recovery files on clean
    /// quit (`UD9`: "A clean quit leaves none").
    pub(crate) fn clean_quit(&mut self, dir: Option<&Path>) {
        self.cancel_timer();
        self.deferred_until = None;
        let mut ids_to_delete: Vec<String> = self.owned_ids_on_disk.drain().collect();
        for (_, flight) in self.in_flight.drain() {
            flight.cancelled.store(true, Ordering::Release);
            ids_to_delete.push(flight.recovery_id);
        }
        for (_, entry) in self.docs.drain() {
            if let Some(id) = entry.recovery_id {
                ids_to_delete.push(id);
            }
        }
        if let Some(dir) = dir {
            for id in ids_to_delete {
                delete_recovery_files(dir, &id);
            }
        }
    }

    pub(crate) fn on_timer(
        &mut self,
        generation: u64,
        docs: &[Entity<Document>],
        toast_layer: &Entity<ToastLayer>,
        cx: &mut Context<Workspace>,
    ) {
        if self.timer_generation != generation {
            return;
        }
        self.timer_task = None;
        self.timer_deadline = None;
        self.deferred_until = None;

        if !autosave_enabled(cx) {
            return;
        }
        let Some(dir) = recovery_dir(cx) else {
            return;
        };

        let now = cx.background_executor().now();
        let any_due = docs.iter().any(|doc_handle| {
            self.docs
                .get(&doc_handle.entity_id())
                .and_then(|entry| entry.due_at)
                .is_some_and(|due| due <= now)
        });
        if !any_due {
            self.sync_timer(docs, cx);
            return;
        }

        let gesture_active = docs
            .iter()
            .any(|doc_handle| canvas_has_active_gesture(doc_handle.read(cx).canvas().read(cx), cx));
        if gesture_active {
            self.deferred_until = Some(now + GESTURE_RETRY_DELAY);
            self.sync_timer(docs, cx);
            return;
        }

        if let Some(last_input) = self.last_input.get() {
            let quiet_at = last_input + INPUT_IDLE_DEFER;
            if now < quiet_at {
                self.deferred_until = Some(quiet_at);
                self.sync_timer(docs, cx);
                return;
            }
        }

        let mut writes = Vec::new();
        for doc_handle in docs {
            let doc_id = doc_handle.entity_id();
            let Some(due) = self.docs.get(&doc_id).and_then(|entry| entry.due_at) else {
                continue;
            };
            if due > now {
                continue;
            }
            if self
                .docs
                .get(&doc_id)
                .is_some_and(|entry| entry.in_flight_token.is_some())
            {
                if let Some(entry) = self.docs.get_mut(&doc_id) {
                    entry.due_at = Some(now + GESTURE_RETRY_DELAY);
                }
                continue;
            }
            let (state, modified, cursor, path, name, doc_entity) = {
                let doc = doc_handle.read(cx);
                (
                    doc.state(),
                    doc.is_modified(cx),
                    doc.doc().read(cx).history_cursor(),
                    doc.path().map(Path::to_path_buf),
                    doc.name().to_string(),
                    doc.doc().clone(),
                )
            };
            if state == DocState::Saving {
                if let Some(entry) = self.docs.get_mut(&doc_id) {
                    entry.due_at = Some(now + GESTURE_RETRY_DELAY);
                }
                continue;
            }
            if state != DocState::Ready || !modified {
                if let Some(entry) = self.docs.get_mut(&doc_id) {
                    entry.due_at = None;
                }
                continue;
            }
            let covered = self.docs.get(&doc_id).is_some_and(|entry| {
                entry.autosaved_cursor == Some(cursor) || entry.in_flight_cursor == Some(cursor)
            });
            if covered {
                if let Some(entry) = self.docs.get_mut(&doc_id) {
                    entry.due_at = None;
                }
                continue;
            }

            let serialized = files::serialize_doc(doc_entity.read(cx));
            match serialized {
                Ok((doc_bytes, serialized_cursor)) => {
                    let entry = self.docs.entry(doc_id).or_default();
                    let recovery_id = entry
                        .recovery_id
                        .get_or_insert_with(next_recovery_id)
                        .clone();
                    self.owned_ids_on_disk.insert(recovery_id.clone());
                    self.next_write_token = self.next_write_token.wrapping_add(1).max(1);
                    let token = self.next_write_token;
                    entry.due_at = None;
                    entry.in_flight_cursor = Some(serialized_cursor);
                    entry.in_flight_token = Some(token);
                    let cancelled = Arc::new(AtomicBool::new(false));
                    self.in_flight.insert(
                        token,
                        InFlightWrite {
                            recovery_id: recovery_id.clone(),
                            cancelled: cancelled.clone(),
                        },
                    );
                    let origin = match path {
                        Some(p) => RecoveryOrigin::Path(p),
                        None => RecoveryOrigin::Untitled,
                    };
                    let meta = RecoveryMeta {
                        origin,
                        display_name: name.clone(),
                        saved_at: SystemTime::now(),
                    };
                    writes.push((
                        doc_id,
                        token,
                        recovery_id,
                        name,
                        serialized_cursor,
                        doc_bytes,
                        meta,
                        cancelled,
                    ));
                }
                Err(err) => {
                    if let Some(entry) = self.docs.get_mut(&doc_id) {
                        entry.due_at = Some(now + AUTOSAVE_INTERVAL);
                    }
                    toast_layer.update(cx, |layer, cx| {
                        layer.push(
                            ToastKind::Warning,
                            format!("Autosave failed for {name}"),
                            Some(err.to_string().into()),
                            cx,
                        );
                    });
                }
            }
        }

        for (doc_id, token, recovery_id, doc_name, cursor, doc_bytes, meta, cancelled) in writes {
            let write_dir = dir.clone();
            let bg_dir = write_dir.clone();
            let write_id = recovery_id.clone();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        write_recovery_copy(&bg_dir, &write_id, &doc_bytes, &meta, &cancelled)
                    })
                    .await;
                let _ = this.update(cx, |ws, cx| {
                    ws.on_autosave_write_finished(
                        WriteFinished {
                            doc_id,
                            token,
                            written_cursor: cursor,
                            doc_name,
                            dir: write_dir,
                            result,
                        },
                        cx,
                    );
                });
            })
            .detach();
        }

        self.sync_timer(docs, cx);
    }

    pub(crate) fn on_write_finished(
        &mut self,
        finished: WriteFinished,
        docs: &[Entity<Document>],
        toast_layer: &Entity<ToastLayer>,
        cx: &mut Context<Workspace>,
    ) {
        let WriteFinished {
            doc_id,
            token,
            written_cursor,
            doc_name,
            dir,
            result,
        } = finished;
        let Some(flight) = self.in_flight.remove(&token) else {
            return;
        };
        let cancelled = flight.cancelled.load(Ordering::Acquire);
        let live_doc = docs.iter().find(|d| d.entity_id() == doc_id);
        let active_for_doc = !cancelled
            && live_doc.is_some_and(|d| d.read(cx).is_modified(cx))
            && self
                .docs
                .get(&doc_id)
                .is_some_and(|entry| entry.in_flight_token == Some(token));

        if !active_for_doc {
            if matches!(result, Ok(true)) {
                spawn_delete(dir, flight.recovery_id, cx);
            }
            self.sync_timer(docs, cx);
            return;
        }

        let live_cursor = live_doc
            .expect("checked above")
            .read(cx)
            .doc()
            .read(cx)
            .history_cursor();
        let now = cx.background_executor().now();
        let entry = self.docs.entry(doc_id).or_default();
        entry.in_flight_token = None;
        entry.in_flight_cursor = None;

        match result {
            Ok(true) => {
                entry.has_files_on_disk = true;
                entry.autosaved_cursor = Some(written_cursor);
                if live_cursor != written_cursor && entry.due_at.is_none() {
                    entry.due_at = Some(now + AUTOSAVE_INTERVAL);
                }
            }
            Ok(false) => {}
            Err(err) => {
                entry.due_at = Some(now + AUTOSAVE_INTERVAL);
                toast_layer.update(cx, |layer, cx| {
                    layer.push(
                        ToastKind::Warning,
                        format!("Autosave failed for {doc_name}"),
                        Some(err.to_string().into()),
                        cx,
                    );
                });
            }
        }
        self.sync_timer(docs, cx);
    }

    fn clear_and_delete_doc(&mut self, doc_id: EntityId, cx: &App) {
        let Some(entry) = self.docs.remove(&doc_id) else {
            return;
        };
        if let Some(token) = entry.in_flight_token
            && let Some(flight) = self.in_flight.get(&token)
        {
            flight.cancelled.store(true, Ordering::Release);
        }
        if let Some(id) = entry.recovery_id {
            self.owned_ids_on_disk.remove(&id);
            if (entry.has_files_on_disk || entry.in_flight_token.is_some())
                && let Some(dir) = recovery_dir(cx)
            {
                spawn_delete(dir, id, cx);
            }
        }
    }

    fn cancel_timer(&mut self) {
        self.timer_task = None;
        self.timer_deadline = None;
        self.timer_generation = self.timer_generation.wrapping_add(1);
    }

    fn sync_timer(&mut self, docs: &[Entity<Document>], cx: &mut Context<Workspace>) {
        if !autosave_enabled(cx) || recovery_dir(cx).is_none() {
            self.cancel_timer();
            self.deferred_until = None;
            return;
        }
        let mut earliest: Option<Instant> = None;
        for doc_handle in docs {
            if let Some(due) = self
                .docs
                .get(&doc_handle.entity_id())
                .and_then(|entry| entry.due_at)
            {
                earliest = Some(match earliest {
                    Some(cur) => cur.min(due),
                    None => due,
                });
            }
        }
        let Some(mut target) = earliest else {
            self.cancel_timer();
            self.deferred_until = None;
            return;
        };
        let now = cx.background_executor().now();
        if let Some(defer) = self.deferred_until
            && defer > now
        {
            target = target.max(defer);
        }
        if self.timer_task.is_some() && self.timer_deadline == Some(target) {
            return;
        }
        self.timer_generation = self.timer_generation.wrapping_add(1);
        let generation = self.timer_generation;
        let delay = target.saturating_duration_since(now);
        self.timer_deadline = Some(target);
        self.timer_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |ws, cx| ws.on_autosave_timer(generation, cx));
        }));
    }
}

/// User choice from [`RecoveryDialog`] (`UD9`, `UD11`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryAction {
    Restore(String),
    Discard(String),
    RestoreAll,
    DiscardAll,
    Later,
}

/// Event emitted when the user activates an action or presses Esc in [`RecoveryDialog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryDialogEvent {
    pub action: RecoveryAction,
}

struct RecoveryRow {
    entry: RecoveryEntry,
    discard_focus: FocusHandle,
    restore_focus: FocusHandle,
}

/// Launch-time modal offering recovery of leftover autosaved documents (`UD5`, `UD9`, `UD11`,
/// `UINV1`, `UINV13`).
pub struct RecoveryDialog {
    rows: Vec<RecoveryRow>,
    discard_all_focus: FocusHandle,
    later_focus: FocusHandle,
    restore_all_focus: FocusHandle,
    renders: u64,
}

impl EventEmitter<RecoveryDialogEvent> for RecoveryDialog {}

impl RecoveryDialog {
    /// Builds a recovery offer dialog for `entries`.
    pub fn new(entries: Vec<RecoveryEntry>, cx: &mut Context<Self>) -> Self {
        let rows = entries
            .into_iter()
            .map(|entry| RecoveryRow {
                entry,
                discard_focus: cx.focus_handle(),
                restore_focus: cx.focus_handle(),
            })
            .collect();
        Self {
            rows,
            discard_all_focus: cx.focus_handle(),
            later_focus: cx.focus_handle(),
            restore_all_focus: cx.focus_handle(),
            renders: 0,
        }
    }

    /// Currently offered recovery entries.
    pub fn entries(&self) -> Vec<RecoveryEntry> {
        self.rows.iter().map(|row| row.entry.clone()).collect()
    }

    /// Updates offered entries in place (when individual entries are restored or discarded).
    pub fn set_entries(
        &mut self,
        entries: Vec<RecoveryEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut old: HashMap<String, RecoveryRow> = self
            .rows
            .drain(..)
            .map(|row| (row.entry.id.clone(), row))
            .collect();
        let mut next = Vec::with_capacity(entries.len());
        for entry in entries {
            if let Some(mut existing) = old.remove(&entry.id) {
                existing.entry = entry;
                next.push(existing);
            } else {
                next.push(RecoveryRow {
                    entry,
                    discard_focus: cx.focus_handle(),
                    restore_focus: cx.focus_handle(),
                });
            }
        }
        self.rows = next;
        let focus_valid = self
            .focus_handles()
            .into_iter()
            .any(|h| h.is_focused(window));
        if !focus_valid {
            window.focus(self.default_focus(), cx);
        }
        cx.notify();
    }

    /// Focus handle for the safe default action (`Restore` or `Restore All`, never `Discard`).
    pub fn default_focus(&self) -> &FocusHandle {
        if self.rows.len() == 1 {
            &self.rows[0].restore_focus
        } else if self.rows.is_empty() {
            &self.later_focus
        } else {
            &self.restore_all_focus
        }
    }

    /// Dismisses the dialog with [`RecoveryAction::Later`], keeping recovery files intact.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        self.choose(RecoveryAction::Later, cx);
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn choose(&mut self, action: RecoveryAction, cx: &mut Context<Self>) {
        cx.emit(RecoveryDialogEvent { action });
    }

    fn focus_handles(&self) -> Vec<FocusHandle> {
        if self.rows.len() <= 1 {
            let mut handles = Vec::new();
            if let Some(row) = self.rows.first() {
                handles.push(row.discard_focus.clone());
                handles.push(self.later_focus.clone());
                handles.push(row.restore_focus.clone());
            } else {
                handles.push(self.later_focus.clone());
            }
            handles
        } else {
            let mut handles = Vec::with_capacity(self.rows.len() * 2 + 3);
            for row in &self.rows {
                handles.push(row.discard_focus.clone());
                handles.push(row.restore_focus.clone());
            }
            handles.push(self.discard_all_focus.clone());
            handles.push(self.later_focus.clone());
            handles.push(self.restore_all_focus.clone());
            handles
        }
    }
}

fn origin_subtitle(meta: &RecoveryMeta) -> SharedString {
    match &meta.origin {
        RecoveryOrigin::Path(path) => path.display().to_string().into(),
        RecoveryOrigin::Untitled => "Untitled document".into(),
    }
}

impl Render for RecoveryDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = theme::theme(cx);
        let multi = self.rows.len() > 1;

        let title: SharedString = if multi {
            format!("Recover {} unsaved documents?", self.rows.len()).into()
        } else {
            "Recover unsaved changes?".into()
        };
        let body: SharedString = if multi {
            "Omnia closed unexpectedly while these documents had unsaved changes. Choose which copies to restore or discard.".into()
        } else {
            "Omnia closed unexpectedly while you were editing. Restore your autosaved changes or discard the recovery copy?".into()
        };

        let mut card = dialog_card("dialog-recovery", title.clone(), active)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        Icon::new("restore")
                            .size(px(20.0))
                            .color(active.accent_mint),
                    )
                    .child(
                        div()
                            .id("dialog-recovery-title")
                            .debug_selector(|| "dialog-recovery-title".to_owned())
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.0))
                            .text_color(theme::color(active.text_primary))
                            .child(title),
                    ),
            )
            .child(
                div()
                    .id("dialog-recovery-body")
                    .debug_selector(|| "dialog-recovery-body".to_owned())
                    .font_family("Inter")
                    .text_size(px(13.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(body),
            );

        let mut handle_actions: Vec<RecoveryAction> = Vec::new();
        let mut handles: Vec<FocusHandle> = Vec::new();

        if !multi {
            if let Some(row) = self.rows.first() {
                let id_discard = row.entry.id.clone();
                let id_restore = row.entry.id.clone();
                let subtitle = origin_subtitle(&row.entry.meta);
                card = card.child(
                    div()
                        .id("dialog-recovery-item-0")
                        .debug_selector(|| "dialog-recovery-item-0".to_owned())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .bg(theme::color(active.bg_panel))
                        .border_1()
                        .border_color(theme::color(active.rule))
                        .child(
                            Icon::new("file")
                                .size(px(16.0))
                                .color(active.text_secondary),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .font_family("Inter")
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(px(12.5))
                                        .text_color(theme::color(active.text_primary))
                                        .child(row.entry.meta.display_name.clone()),
                                )
                                .child(
                                    div()
                                        .font_family("Source Code Pro")
                                        .text_size(px(11.0))
                                        .text_color(theme::color(active.text_secondary))
                                        .child(subtitle),
                                ),
                        ),
                );
                let id_d_click = id_discard.clone();
                let id_r_click = id_restore.clone();
                let buttons = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .pt(px(4.0))
                    .child(
                        TextButton::new("dialog-recovery-discard", "Discard")
                            .variant(ButtonVariant::Plain)
                            .focus_handle(&row.discard_focus)
                            .on_click(cx.listener(move |dialog, _, _, cx| {
                                dialog.choose(RecoveryAction::Discard(id_d_click.clone()), cx);
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                TextButton::new("dialog-recovery-later", "Later")
                                    .variant(ButtonVariant::Plain)
                                    .focus_handle(&self.later_focus)
                                    .on_click(cx.listener(|dialog, _, _, cx| {
                                        dialog.choose(RecoveryAction::Later, cx);
                                    })),
                            )
                            .child(
                                TextButton::new("dialog-recovery-restore", "Restore")
                                    .variant(ButtonVariant::Primary)
                                    .focus_handle(&row.restore_focus)
                                    .on_click(cx.listener(move |dialog, _, _, cx| {
                                        dialog.choose(
                                            RecoveryAction::Restore(id_r_click.clone()),
                                            cx,
                                        );
                                    })),
                            ),
                    );
                card = card.child(buttons);
                handles.push(row.discard_focus.clone());
                handle_actions.push(RecoveryAction::Discard(id_discard));
                handles.push(self.later_focus.clone());
                handle_actions.push(RecoveryAction::Later);
                handles.push(row.restore_focus.clone());
                handle_actions.push(RecoveryAction::Restore(id_restore));
            } else {
                handles.push(self.later_focus.clone());
                handle_actions.push(RecoveryAction::Later);
            }
        } else {
            let mut list = div()
                .id("dialog-recovery-list")
                .debug_selector(|| "dialog-recovery-list".to_owned())
                .flex()
                .flex_col()
                .gap(px(6.0))
                .p(px(10.0))
                .max_h(px(220.0))
                .overflow_y_scroll()
                .rounded(px(8.0))
                .bg(theme::color(active.bg_panel))
                .border_1()
                .border_color(theme::color(active.rule));

            for (idx, row) in self.rows.iter().enumerate() {
                let row_selector = format!("dialog-recovery-item-{idx}");
                let discard_selector = format!("dialog-recovery-discard-{idx}");
                let restore_selector = format!("dialog-recovery-restore-{idx}");
                let id_discard = row.entry.id.clone();
                let id_restore = row.entry.id.clone();
                let id_d_click = id_discard.clone();
                let id_r_click = id_restore.clone();
                let subtitle = origin_subtitle(&row.entry.meta);

                list = list.child(
                    div()
                        .id(("dialog-recovery-item", idx))
                        .debug_selector(move || row_selector.clone())
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .min_w_0()
                                .flex_1()
                                .child(
                                    Icon::new("file")
                                        .size(px(14.0))
                                        .color(active.text_secondary),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .font_family("Inter")
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_size(px(12.5))
                                                .text_color(theme::color(active.text_primary))
                                                .child(row.entry.meta.display_name.clone()),
                                        )
                                        .child(
                                            div()
                                                .font_family("Source Code Pro")
                                                .text_size(px(11.0))
                                                .text_color(theme::color(active.text_secondary))
                                                .child(subtitle),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_none()
                                .items_center()
                                .gap(px(4.0))
                                .child(
                                    TextButton::new(
                                        SharedString::from(discard_selector),
                                        "Discard",
                                    )
                                    .variant(ButtonVariant::Plain)
                                    .height(px(26.0))
                                    .padding_x(px(8.0))
                                    .focus_handle(&row.discard_focus)
                                    .on_click(cx.listener(
                                        move |dialog, _, _, cx| {
                                            dialog.choose(
                                                RecoveryAction::Discard(id_d_click.clone()),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    TextButton::new(
                                        SharedString::from(restore_selector),
                                        "Restore",
                                    )
                                    .variant(ButtonVariant::Plain)
                                    .height(px(26.0))
                                    .padding_x(px(8.0))
                                    .focus_handle(&row.restore_focus)
                                    .on_click(cx.listener(
                                        move |dialog, _, _, cx| {
                                            dialog.choose(
                                                RecoveryAction::Restore(id_r_click.clone()),
                                                cx,
                                            );
                                        },
                                    )),
                                ),
                        ),
                );
                handles.push(row.discard_focus.clone());
                handle_actions.push(RecoveryAction::Discard(id_discard));
                handles.push(row.restore_focus.clone());
                handle_actions.push(RecoveryAction::Restore(id_restore));
            }

            let buttons = div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .pt(px(4.0))
                .child(
                    TextButton::new("dialog-recovery-discard-all", "Discard All")
                        .variant(ButtonVariant::Plain)
                        .focus_handle(&self.discard_all_focus)
                        .on_click(cx.listener(|dialog, _, _, cx| {
                            dialog.choose(RecoveryAction::DiscardAll, cx);
                        })),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            TextButton::new("dialog-recovery-later", "Later")
                                .variant(ButtonVariant::Plain)
                                .focus_handle(&self.later_focus)
                                .on_click(cx.listener(|dialog, _, _, cx| {
                                    dialog.choose(RecoveryAction::Later, cx);
                                })),
                        )
                        .child(
                            TextButton::new("dialog-recovery-restore-all", "Restore All")
                                .variant(ButtonVariant::Primary)
                                .focus_handle(&self.restore_all_focus)
                                .on_click(cx.listener(|dialog, _, _, cx| {
                                    dialog.choose(RecoveryAction::RestoreAll, cx);
                                })),
                        ),
                );
            card = card.child(list).child(buttons);
            handles.push(self.discard_all_focus.clone());
            handle_actions.push(RecoveryAction::DiscardAll);
            handles.push(self.later_focus.clone());
            handle_actions.push(RecoveryAction::Later);
            handles.push(self.restore_all_focus.clone());
            handle_actions.push(RecoveryAction::RestoreAll);
        }

        let safe_index = handles.len().saturating_sub(1);
        let weak_activate = cx.weak_entity();
        let weak_cancel = cx.weak_entity();
        attach_dialog_nav(
            card,
            handles,
            safe_index,
            move |idx, cx| {
                if let Some(action) = handle_actions.get(idx).cloned() {
                    let _ = weak_activate.update(cx, |dialog, cx| dialog.choose(action, cx));
                }
            },
            move |cx| {
                let _ = weak_cancel.update(cx, |dialog, cx| dialog.cancel(cx));
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let id = next_recovery_id();
            let path = std::env::temp_dir().join(format!("omnia-u2-7-unit-{label}-{pid}-{id}"));
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn uinv10_recovery_meta_round_trips_byte_for_byte_and_rejects_invalid() {
        let path_meta = RecoveryMeta {
            origin: RecoveryOrigin::Path(PathBuf::from("/tmp/wien.omnia")),
            display_name: "wien".to_owned(),
            saved_at: UNIX_EPOCH + Duration::from_secs(1_700_000_123),
        };
        let ron1 = path_meta.to_ron_string().unwrap();
        let parsed = RecoveryMeta::from_ron_str(&ron1).unwrap();
        assert_eq!(parsed, path_meta);
        assert_eq!(parsed.to_ron_string().unwrap(), ron1);

        let untitled_meta = RecoveryMeta {
            origin: RecoveryOrigin::Untitled,
            display_name: "Untitled 2".to_owned(),
            saved_at: UNIX_EPOCH + Duration::from_secs(1_700_000_456),
        };
        let ron2 = untitled_meta.to_ron_string().unwrap();
        let parsed2 = RecoveryMeta::from_ron_str(&ron2).unwrap();
        assert_eq!(parsed2, untitled_meta);
        assert_eq!(parsed2.to_ron_string().unwrap(), ron2);

        let empty_name = RecoveryMeta {
            origin: RecoveryOrigin::Untitled,
            display_name: String::new(),
            saved_at: UNIX_EPOCH + Duration::from_secs(10),
        };
        assert!(empty_name.to_ron_string().is_err());

        let empty_path = RecoveryMeta {
            origin: RecoveryOrigin::Path(PathBuf::new()),
            display_name: "blank".to_owned(),
            saved_at: UNIX_EPOCH + Duration::from_secs(10),
        };
        assert!(empty_path.to_ron_string().is_err());
    }

    #[test]
    fn next_recovery_id_is_unique_and_well_formed() {
        let a = next_recovery_id();
        let b = next_recovery_id();
        assert_ne!(a, b);
        assert_eq!(a.split('-').count(), 3);
        assert_eq!(b.split('-').count(), 3);
    }

    #[test]
    fn scan_recovery_dir_sorts_newest_first_and_skips_orphans_corrupt_and_tmp() {
        let dir = TempDir::new("scan");
        let meta_old = RecoveryMeta {
            origin: RecoveryOrigin::Untitled,
            display_name: "Untitled 1".to_owned(),
            saved_at: UNIX_EPOCH + Duration::from_secs(100),
        };
        let meta_new = RecoveryMeta {
            origin: RecoveryOrigin::Path(PathBuf::from("/tmp/amp.omnia")),
            display_name: "amp".to_owned(),
            saved_at: UNIX_EPOCH + Duration::from_secs(200),
        };
        let cancel = AtomicBool::new(false);
        assert!(
            write_recovery_copy(dir.path(), "id-old", b"(version: 3)", &meta_old, &cancel).unwrap()
        );
        assert!(
            write_recovery_copy(dir.path(), "id-new", b"(version: 3)", &meta_new, &cancel).unwrap()
        );

        // Orphan .ron without .omnia, orphan .omnia without .ron, corrupt .ron, and .tmp file.
        fs::write(
            dir.path().join("orphan-meta.ron"),
            meta_old.to_ron_string().unwrap(),
        )
        .unwrap();
        fs::write(dir.path().join("orphan-doc.omnia"), b"x").unwrap();
        fs::write(dir.path().join("corrupt.omnia"), b"x").unwrap();
        fs::write(dir.path().join("corrupt.ron"), b"not-valid-ron").unwrap();
        fs::write(dir.path().join(".id-old.ron.1.tmp"), b"temp").unwrap();

        let entries = scan_recovery_dir(dir.path());
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "id-new");
        assert_eq!(entries[1].id, "id-old");

        // Missing directory returns empty without error.
        assert!(scan_recovery_dir(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn write_recovery_copy_honors_cancel_flag_before_writing() {
        let dir = TempDir::new("cancel");
        let meta = RecoveryMeta {
            origin: RecoveryOrigin::Untitled,
            display_name: "Untitled 1".to_owned(),
            saved_at: UNIX_EPOCH + Duration::from_secs(50),
        };
        let cancel = AtomicBool::new(true);
        let wrote = write_recovery_copy(dir.path(), "cancelled", b"bytes", &meta, &cancel).unwrap();
        assert!(!wrote);
        let (doc_path, meta_path) = recovery_paths(dir.path(), "cancelled");
        assert!(!doc_path.exists());
        assert!(!meta_path.exists());
    }

    mod gpui_tests {
        use super::*;
        use crate::{
            keymap,
            persist::{Prefs, RecentFiles},
            shell::Shell,
            shell::test_support::{SHEET_POINT, click_on, keys, to_mouse},
            theme::ActiveTheme,
            workspace::Workspace,
        };
        use gpui::{
            Modifiers, ScrollDelta, ScrollEvent, TestAppContext, TouchPhase, VisualTestContext,
            point, px, size,
        };
        use omnia_doc::{Command, Doc, GRID_NM, Orient, Pt};
        use omnia_symbols::SymbolLibrary;

        struct RecoveryTestFixture {
            shell: Entity<Shell>,
            workspace: Entity<Workspace>,
        }

        fn open_shell_with_recovery<'a>(
            recovery_dir: &Path,
            paths: Vec<PathBuf>,
            cx: &'a mut TestAppContext,
        ) -> (RecoveryTestFixture, &'a mut VisualTestContext) {
            cx.update(|cx| {
                ActiveTheme::install(cx);
                cx.clear_key_bindings();
                cx.bind_keys(keymap::default_bindings());
                cx.set_global(RecoveryDir(recovery_dir.to_path_buf()));
                if !cx.has_global::<RecentFiles>() {
                    cx.set_global(RecentFiles::default());
                }
                if !cx.has_global::<Prefs>() {
                    cx.set_global(Prefs::default());
                }
            });
            let (shell, vcx) = cx.add_window_view(|window, cx| {
                let workspace = if paths.is_empty() {
                    cx.new(|cx| Workspace::new(None).with_sheet(cx))
                } else {
                    cx.new(|cx| Workspace::new(None).with_paths(paths, cx))
                };
                Shell::new(workspace, window, cx)
            });
            vcx.simulate_resize(size(px(1440.0), px(900.0)));
            vcx.update(|window, _| window.activate_window());
            vcx.run_until_parked();
            let workspace = vcx.update(|_, cx| shell.read(cx).workspace().unwrap().clone());
            (RecoveryTestFixture { shell, workspace }, vcx)
        }

        fn drop_window_without_quit(vcx: &mut VisualTestContext) {
            vcx.update(|window, _| window.remove_window());
            vcx.run_until_parked();
        }

        fn place_resistor_cmd(designator: &str, grid_x: i32) -> Command {
            let lib = SymbolLibrary::builtin();
            let symbol = lib.by_name("Resistor-IEEE-Standard").unwrap();
            lib.place_command(
                symbol,
                Pt {
                    x: grid_x * GRID_NM,
                    y: 0,
                },
                Orient::default(),
                designator.into(),
                "1k".into(),
            )
        }

        fn modify_doc(
            doc_handle: &Entity<Document>,
            designator: &str,
            grid_x: i32,
            cx: &mut VisualTestContext,
        ) -> omnia_doc::ItemId {
            let doc_entity = cx.update(|_, cx| doc_handle.read(cx).doc().clone());
            let id = cx.update(|_, cx| {
                doc_entity.update(cx, |doc, cx| {
                    let change = doc.apply(place_resistor_cmd(designator, grid_x)).unwrap();
                    cx.notify();
                    change.added[0]
                })
            });
            cx.run_until_parked();
            id
        }

        fn write_saved_omnia(path: &Path, parts: i32) {
            let mut doc = Doc::new();
            for i in 0..parts {
                let designator = format!("R{}", i + 1);
                doc.apply(place_resistor_cmd(&designator, i * 6)).unwrap();
            }
            let (bytes, _) = files::serialize_doc(&doc).unwrap();
            files::save_bytes(path, &bytes).unwrap();
        }

        #[gpui::test]
        fn utc_recovery_restore_and_save_back_to_original_path(cx: &mut TestAppContext) {
            let root = TempDir::new("utc_restore");
            let recovery_dir = root.path().join("recovery");
            let orig_path = root.path().join("circuit.omnia");
            write_saved_omnia(&orig_path, 1);

            // Session 1: open saved file, edit it, wait 60 s for autosave, drop without quitting.
            {
                let (f1, vcx) =
                    open_shell_with_recovery(&recovery_dir, vec![orig_path.clone()], cx);
                let doc_handle =
                    vcx.update(|_, cx| f1.workspace.read(cx).active_document().unwrap().clone());
                vcx.update(|_, cx| {
                    assert!(!f1.workspace.read(cx).has_active_autosave_timer());
                });

                modify_doc(&doc_handle, "R2", 12, vcx);
                vcx.update(|_, cx| {
                    assert!(
                        f1.workspace.read(cx).has_active_autosave_timer(),
                        "UINV9: timer armed while document has unsaved, un-autosaved changes"
                    );
                });

                vcx.executor().advance_clock(AUTOSAVE_INTERVAL);
                vcx.run_until_parked();

                let entries = scan_recovery_dir(&recovery_dir);
                assert_eq!(entries.len(), 1, "UD9: recovery pair written");
                assert_eq!(
                    entries[0].meta.origin,
                    RecoveryOrigin::Path(files::absolutize_path(orig_path.clone()))
                );
                let disk_orig = files::load_doc(&orig_path, &SymbolLibrary::builtin()).unwrap();
                assert_eq!(
                    disk_orig.parts().count(),
                    1,
                    "UD9: autosave never writes the user's file"
                );
                vcx.update(|_, cx| {
                    assert!(
                        !f1.workspace.read(cx).has_active_autosave_timer(),
                        "UINV9: timer drops once unsaved changes are autosaved"
                    );
                });

                drop_window_without_quit(vcx);
                assert_eq!(
                    scan_recovery_dir(&recovery_dir).len(),
                    1,
                    "simulated crash keeps recovery files"
                );
            }

            // Session 2: relaunch -> RecoveryDialog offers Restore; Restore opens modified doc
            // bound to orig_path; Save writes orig_path and deletes both recovery files.
            let (f2, vcx) = open_shell_with_recovery(&recovery_dir, Vec::new(), cx);
            assert!(vcx.debug_bounds("dialog-recovery").is_some());
            assert!(vcx.debug_bounds("dialog-recovery-restore").is_some());
            vcx.update(|window, cx| {
                let modal = f2.shell.read(cx).modal_layer().read(cx);
                assert!(modal.is_open());
                let dlg = modal
                    .active_dialog()
                    .unwrap()
                    .clone()
                    .downcast::<RecoveryDialog>()
                    .unwrap();
                assert!(
                    dlg.read(cx).default_focus().is_focused(window),
                    "safe default Restore holds focus"
                );
            });

            click_on(vcx, "dialog-recovery-restore");
            assert!(vcx.debug_bounds("dialog-recovery").is_none());

            let restored_doc =
                vcx.update(|_, cx| f2.workspace.read(cx).active_document().unwrap().clone());
            vcx.update(|window, cx| {
                let d = restored_doc.read(cx);
                assert!(
                    d.is_modified(cx),
                    "UTC-recovery: restored doc starts modified"
                );
                assert_eq!(d.part_count(cx), 2, "UTC-recovery: edit is present");
                assert_eq!(
                    d.path(),
                    Some(files::absolutize_path(orig_path.clone()).as_path()),
                    "UTC-recovery: bound to original path"
                );
                assert!(
                    !f2.workspace.read(cx).has_active_autosave_timer(),
                    "UINV9: already autosaved until next edit"
                );
                assert!(
                    d.canvas().read(cx).focus_handle().is_focused(window),
                    "sheet focus restored to recovered tab"
                );
            });
            assert_eq!(scan_recovery_dir(&recovery_dir).len(), 1);

            keys(vcx, "ctrl-s");
            let disk_after_save = files::load_doc(&orig_path, &SymbolLibrary::builtin()).unwrap();
            assert_eq!(disk_after_save.parts().count(), 2);
            vcx.update(|_, cx| {
                assert!(!restored_doc.read(cx).is_modified(cx));
                assert!(!f2.workspace.read(cx).has_active_autosave_timer());
            });
            assert!(
                scan_recovery_dir(&recovery_dir).is_empty(),
                "UD9: saving removes both recovery files"
            );
        }

        #[gpui::test]
        fn utc_recovery_discard_deletes_both_files(cx: &mut TestAppContext) {
            let root = TempDir::new("utc_discard");
            let recovery_dir = root.path().join("recovery");
            let orig_path = root.path().join("discarded.omnia");
            let mut doc = Doc::new();
            doc.apply(place_resistor_cmd("R1", 0)).unwrap();
            let (bytes, _) = files::serialize_doc(&doc).unwrap();
            let meta = RecoveryMeta {
                origin: RecoveryOrigin::Path(orig_path),
                display_name: "discarded".to_owned(),
                saved_at: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            };
            let id = next_recovery_id();
            assert!(
                write_recovery_copy(&recovery_dir, &id, &bytes, &meta, &AtomicBool::new(false))
                    .unwrap()
            );
            let (doc_file, meta_file) = recovery_paths(&recovery_dir, &id);
            assert!(doc_file.exists() && meta_file.exists());

            let (f, vcx) = open_shell_with_recovery(&recovery_dir, Vec::new(), cx);
            assert!(vcx.debug_bounds("dialog-recovery").is_some());
            click_on(vcx, "dialog-recovery-discard");

            assert!(vcx.debug_bounds("dialog-recovery").is_none());
            assert!(
                !doc_file.exists(),
                "UTC-recovery: .omnia deleted on Discard"
            );
            assert!(!meta_file.exists(), "UTC-recovery: .ron deleted on Discard");
            vcx.update(|window, cx| {
                let ws = f.workspace.read(cx);
                assert_eq!(ws.documents().len(), 1);
                assert!(!ws.active_document().unwrap().read(cx).is_modified(cx));
                assert!(
                    ws.canvas()
                        .unwrap()
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)
                );
            });
        }

        #[gpui::test]
        fn utc_recovery_untitled_multi_entry_and_later_escape(cx: &mut TestAppContext) {
            let root = TempDir::new("utc_multi");
            let recovery_dir = root.path().join("recovery");
            let titled_path = root.path().join("board.omnia");

            let mut doc_untitled = Doc::new();
            doc_untitled.apply(place_resistor_cmd("R1", 0)).unwrap();
            let (untitled_bytes, _) = files::serialize_doc(&doc_untitled).unwrap();
            let mut doc_titled = Doc::new();
            doc_titled.apply(place_resistor_cmd("R2", 6)).unwrap();
            let (titled_bytes, _) = files::serialize_doc(&doc_titled).unwrap();

            let id_untitled = next_recovery_id();
            let id_titled = next_recovery_id();
            let id_corrupt = next_recovery_id();
            let cancel = AtomicBool::new(false);
            write_recovery_copy(
                &recovery_dir,
                &id_untitled,
                &untitled_bytes,
                &RecoveryMeta {
                    origin: RecoveryOrigin::Untitled,
                    display_name: "Untitled 3".to_owned(),
                    saved_at: UNIX_EPOCH + Duration::from_secs(300),
                },
                &cancel,
            )
            .unwrap();
            write_recovery_copy(
                &recovery_dir,
                &id_titled,
                &titled_bytes,
                &RecoveryMeta {
                    origin: RecoveryOrigin::Path(titled_path),
                    display_name: "board".to_owned(),
                    saved_at: UNIX_EPOCH + Duration::from_secs(200),
                },
                &cancel,
            )
            .unwrap();
            write_recovery_copy(
                &recovery_dir,
                &id_corrupt,
                b"(version: 3, broken",
                &RecoveryMeta {
                    origin: RecoveryOrigin::Untitled,
                    display_name: "Untitled 9".to_owned(),
                    saved_at: UNIX_EPOCH + Duration::from_secs(100),
                },
                &cancel,
            )
            .unwrap();

            // Launch 1: Esc (`Later`) closes modal without deleting any recovery file.
            {
                let (f1, vcx) = open_shell_with_recovery(&recovery_dir, Vec::new(), cx);
                assert!(vcx.debug_bounds("dialog-recovery-list").is_some());
                assert!(vcx.debug_bounds("dialog-recovery-item-0").is_some());
                assert!(vcx.debug_bounds("dialog-recovery-item-1").is_some());
                assert!(vcx.debug_bounds("dialog-recovery-item-2").is_some());

                keys(vcx, "escape");
                assert!(vcx.debug_bounds("dialog-recovery").is_none());
                assert_eq!(scan_recovery_dir(&recovery_dir).len(), 3);
                vcx.update(|window, cx| {
                    assert!(
                        f1.workspace
                            .read(cx)
                            .canvas()
                            .unwrap()
                            .read(cx)
                            .focus_handle()
                            .is_focused(window)
                    );
                });
                drop_window_without_quit(vcx);
            }

            // Launch 2: per-row Restore (untitled), per-row Discard (titled), then Restore on
            // remaining corrupt entry -> RecoveryDialog closes and ErrorDialog opens.
            let (f2, vcx) = open_shell_with_recovery(&recovery_dir, Vec::new(), cx);
            assert!(vcx.debug_bounds("dialog-recovery-list").is_some());
            click_on(vcx, "dialog-recovery-restore-0");
            assert!(
                vcx.debug_bounds("dialog-recovery").is_some(),
                "2 entries remain after restoring 1"
            );
            click_on(vcx, "dialog-recovery-discard-0");
            assert!(
                vcx.debug_bounds("dialog-recovery").is_some(),
                "1 corrupt entry remains -> dialog switches to single-entry mode"
            );
            assert!(vcx.debug_bounds("dialog-recovery-restore").is_some());
            click_on(vcx, "dialog-recovery-restore");
            assert!(vcx.debug_bounds("dialog-recovery").is_none());
            assert!(
                vcx.debug_bounds("dialog-error").is_some(),
                "UD11: corrupt recovery file surfaces error dialog"
            );
            click_on(vcx, "dialog-error-cancel");

            // Check untitled recovery properties and bumped next_untitled counter ("Untitled 4").
            vcx.update(|_, cx| {
                let ws = f2.workspace.read(cx);
                let restored = ws
                    .documents()
                    .iter()
                    .find(|d| d.read(cx).name().as_ref() == "Untitled 3")
                    .expect("Untitled 3 restored")
                    .read(cx);
                assert!(restored.is_untitled());
                assert!(restored.is_modified(cx));
                assert_eq!(restored.part_count(cx), 1);
            });
            keys(vcx, "ctrl-n");
            vcx.update(|_, cx| {
                assert_eq!(
                    f2.workspace
                        .read(cx)
                        .active_document()
                        .unwrap()
                        .read(cx)
                        .name()
                        .as_ref(),
                    "Untitled 4"
                );
            });
        }

        #[gpui::test]
        fn uinv9_no_timer_when_clean_saved_undone_autosaved_or_disabled(cx: &mut TestAppContext) {
            let root = TempDir::new("uinv9");
            let recovery_dir = root.path().join("recovery");
            let saved_path = root.path().join("clean.omnia");
            write_saved_omnia(&saved_path, 0);

            let (f, vcx) = open_shell_with_recovery(&recovery_dir, vec![saved_path], cx);
            let doc = vcx.update(|_, cx| f.workspace.read(cx).active_document().unwrap().clone());
            vcx.update(|_, cx| {
                assert!(!f.workspace.read(cx).has_active_autosave_timer());
            });

            // Edit -> timer active; undo back to clean -> timer removed.
            modify_doc(&doc, "R1", 0, vcx);
            vcx.update(|_, cx| assert!(f.workspace.read(cx).has_active_autosave_timer()));
            keys(vcx, "ctrl-z");
            vcx.update(|_, cx| {
                assert!(!doc.read(cx).is_modified(cx));
                assert!(!f.workspace.read(cx).has_active_autosave_timer());
            });

            // Edit -> save before 60 s -> timer removed.
            modify_doc(&doc, "R1", 0, vcx);
            vcx.update(|_, cx| assert!(f.workspace.read(cx).has_active_autosave_timer()));
            keys(vcx, "ctrl-s");
            vcx.update(|_, cx| {
                assert!(!doc.read(cx).is_modified(cx));
                assert!(!f.workspace.read(cx).has_active_autosave_timer());
            });

            // Edit -> wait 60 s -> autosaved -> timer removed.
            modify_doc(&doc, "R2", 6, vcx);
            vcx.executor().advance_clock(AUTOSAVE_INTERVAL);
            vcx.run_until_parked();
            assert_eq!(scan_recovery_dir(&recovery_dir).len(), 1);
            vcx.update(|_, cx| assert!(!f.workspace.read(cx).has_active_autosave_timer()));

            // Edit -> disable Prefs.autosave -> timer removed and no new recovery written.
            modify_doc(&doc, "R3", 12, vcx);
            vcx.update(|_, cx| {
                assert!(f.workspace.read(cx).has_active_autosave_timer());
                cx.global_mut::<Prefs>().autosave = false;
                f.workspace.update(cx, |ws, cx| ws.sync_autosave_prefs(cx));
                assert!(!f.workspace.read(cx).has_active_autosave_timer());
            });
            vcx.executor().advance_clock(AUTOSAVE_INTERVAL * 2);
            vcx.run_until_parked();
            let entry = &scan_recovery_dir(&recovery_dir)[0];
            let on_disk = files::load_doc(&entry.doc_path, &SymbolLibrary::builtin()).unwrap();
            assert_eq!(
                on_disk.parts().count(),
                2,
                "disabled autosave wrote no further changes"
            );
        }

        #[gpui::test]
        fn uk12_defers_autosave_until_two_seconds_without_input(cx: &mut TestAppContext) {
            let root = TempDir::new("uk12_input");
            let recovery_dir = root.path().join("recovery");
            let (f, vcx) = open_shell_with_recovery(&recovery_dir, Vec::new(), cx);
            let doc = vcx.update(|_, cx| f.workspace.read(cx).active_document().unwrap().clone());

            modify_doc(&doc, "R1", 0, vcx);
            vcx.executor().advance_clock(Duration::from_secs(59));
            vcx.run_until_parked();

            // Keystroke at t = 59 s defers autosave until t = 61 s.
            keys(vcx, "f19");
            vcx.executor().advance_clock(Duration::from_secs(1));
            vcx.run_until_parked();
            assert!(
                scan_recovery_dir(&recovery_dir).is_empty(),
                "UK12: deferred at t = 60 s because key input occurred 1 s ago"
            );
            vcx.update(|_, cx| assert!(f.workspace.read(cx).has_active_autosave_timer()));

            vcx.executor().advance_clock(Duration::from_millis(500));
            vcx.run_until_parked();
            assert!(
                scan_recovery_dir(&recovery_dir).is_empty(),
                "still within 2 s quiet window at t = 60.5 s"
            );

            vcx.executor().advance_clock(Duration::from_millis(600));
            vcx.run_until_parked();
            assert_eq!(scan_recovery_dir(&recovery_dir).len(), 1);
            vcx.update(|_, cx| assert!(!f.workspace.read(cx).has_active_autosave_timer()));

            // Second cycle: ScrollEvent over the sheet (whose bubble propagation SheetCanvas stops)
            // still updates the input clock in DispatchPhase::Capture and defers autosave.
            modify_doc(&doc, "R2", 6, vcx);
            vcx.executor().advance_clock(Duration::from_secs(59));
            vcx.run_until_parked();
            vcx.simulate_event(ScrollEvent {
                position: SHEET_POINT,
                delta: ScrollDelta::Pixels(point(px(20.0), px(0.0))),
                touch_phase: TouchPhase::Moved,
                ..Default::default()
            });
            vcx.run_until_parked();
            vcx.executor().advance_clock(Duration::from_secs(1));
            vcx.run_until_parked();
            let on_disk = files::load_doc(
                &scan_recovery_dir(&recovery_dir)[0].doc_path,
                &SymbolLibrary::builtin(),
            )
            .unwrap();
            assert_eq!(
                on_disk.parts().count(),
                1,
                "UK12: ScrollEvent deferred second autosave past 60 s"
            );

            vcx.executor().advance_clock(Duration::from_secs(1));
            vcx.run_until_parked();
            let on_disk_after = files::load_doc(
                &scan_recovery_dir(&recovery_dir)[0].doc_path,
                &SymbolLibrary::builtin(),
            )
            .unwrap();
            assert_eq!(on_disk_after.parts().count(), 2);
        }

        #[gpui::test]
        fn uk12_ub10_defers_autosave_during_active_gesture(cx: &mut TestAppContext) {
            let root = TempDir::new("uk12_gesture");
            let recovery_dir = root.path().join("recovery");
            let (f, vcx) = open_shell_with_recovery(&recovery_dir, Vec::new(), cx);
            let (doc, canvas) = vcx.update(|_, cx| {
                let d = f.workspace.read(cx).active_document().unwrap().clone();
                let c = d.read(cx).canvas().clone();
                (d, c)
            });

            let r1_id = modify_doc(&doc, "R1", 0, vcx);
            vcx.executor().advance_clock(Duration::from_secs(58));
            vcx.run_until_parked();

            // Start an active move gesture on the canvas; advance past t = 61 s (> 2 s idle).
            let started = vcx.update(|_, cx| {
                let overlay = canvas.read(cx).overlay().unwrap();
                overlay.update(cx, |o, cx| {
                    o.set_move_preview(
                        [r1_id],
                        Pt { x: GRID_NM, y: 0 },
                        Orient::IDENTITY,
                        false,
                        cx,
                    )
                })
            });
            assert!(started);
            vcx.run_until_parked();

            vcx.executor().advance_clock(Duration::from_secs(3));
            vcx.run_until_parked();
            assert!(
                scan_recovery_dir(&recovery_dir).is_empty(),
                "UB10/UK12: autosave never runs during an active canvas gesture"
            );
            vcx.update(|_, cx| assert!(f.workspace.read(cx).has_active_autosave_timer()));

            // End gesture cleanly -> next retry succeeds and drops timer.
            vcx.update(|window, cx| {
                canvas.update(cx, |c, cx| c.cancel(window, cx));
            });
            vcx.run_until_parked();
            vcx.executor().advance_clock(GESTURE_RETRY_DELAY);
            vcx.run_until_parked();

            assert_eq!(scan_recovery_dir(&recovery_dir).len(), 1);
            vcx.update(|_, cx| assert!(!f.workspace.read(cx).has_active_autosave_timer()));
        }

        #[gpui::test]
        fn ud9_deletion_on_save_discard_close_and_clean_quit(cx: &mut TestAppContext) {
            let root = TempDir::new("ud9_delete");
            let recovery_dir = root.path().join("recovery");
            let path_a = root.path().join("a.omnia");
            let path_c = root.path().join("c.omnia");
            write_saved_omnia(&path_a, 1);
            write_saved_omnia(&path_c, 1);

            let (f, vcx) =
                open_shell_with_recovery(&recovery_dir, vec![path_a.clone(), path_c.clone()], cx);
            let (doc_a, doc_c) = vcx.update(|_, cx| {
                let docs = f.workspace.read(cx).documents();
                (docs[0].clone(), docs[1].clone())
            });
            // Tab 2: untitled tab that will be closed with Don't Save.
            keys(vcx, "ctrl-n");
            let doc_u1 =
                vcx.update(|_, cx| f.workspace.read(cx).active_document().unwrap().clone());
            // Tab 3: untitled tab kept until clean quit.
            keys(vcx, "ctrl-n");
            let doc_u2 =
                vcx.update(|_, cx| f.workspace.read(cx).active_document().unwrap().clone());

            modify_doc(&doc_a, "R2", 6, vcx);
            modify_doc(&doc_c, "R2", 12, vcx);
            modify_doc(&doc_u1, "R1", 0, vcx);
            modify_doc(&doc_u2, "R1", 0, vcx);

            vcx.executor().advance_clock(AUTOSAVE_INTERVAL);
            vcx.run_until_parked();
            assert_eq!(scan_recovery_dir(&recovery_dir).len(), 4);

            // 1. Save doc_a -> deletes doc_a's recovery files.
            vcx.update(|window, cx| {
                f.workspace.update(cx, |ws, cx| {
                    ws.activate(0, window, cx);
                    ws.save_active(window, cx);
                });
            });
            vcx.run_until_parked();
            assert_eq!(scan_recovery_dir(&recovery_dir).len(), 3);

            // 2. Undo doc_c back to clean -> deletes doc_c's recovery files.
            vcx.update(|window, cx| {
                f.workspace.update(cx, |ws, cx| {
                    ws.activate(1, window, cx);
                });
            });
            keys(vcx, "ctrl-z");
            assert_eq!(scan_recovery_dir(&recovery_dir).len(), 2);

            // 3. Close doc_u1 with Don't Save -> deletes doc_u1's recovery files.
            vcx.update(|window, cx| {
                f.workspace.update(cx, |ws, cx| {
                    ws.activate(2, window, cx);
                });
            });
            keys(vcx, "ctrl-w");
            click_on(vcx, "dialog-unsaved-dont-save");
            assert_eq!(scan_recovery_dir(&recovery_dir).len(), 1);

            // 4. Clean quit (Don't Save) -> leaves zero recovery files (`UD9`).
            keys(vcx, "ctrl-q");
            click_on(vcx, "dialog-unsaved-dont-save");
            assert!(
                scan_recovery_dir(&recovery_dir).is_empty(),
                "UD9: clean quit leaves zero recovery files"
            );

            // 5. In-flight autosave cancellation: edit, trigger timer without parking background
            //    write, then remove/quit cleanly before background finishes -> zero files survive.
            let (f2, vcx2) = open_shell_with_recovery(&recovery_dir, Vec::new(), cx);
            let doc2 =
                vcx2.update(|_, cx| f2.workspace.read(cx).active_document().unwrap().clone());
            modify_doc(&doc2, "R9", 0, vcx2);
            vcx2.update(|_, cx| {
                f2.workspace.update(cx, |ws, cx| {
                    ws.record_user_input(cx);
                });
            });
            vcx2.executor().advance_clock(AUTOSAVE_INTERVAL);
            vcx2.update(|window, cx| {
                f2.workspace.update(cx, |ws, cx| {
                    ws.persist_state_on_close(window, cx);
                });
            });
            vcx2.run_until_parked();
            assert!(
                scan_recovery_dir(&recovery_dir).is_empty(),
                "UD9: clean quit cancels any in-flight autosave"
            );
        }

        #[gpui::test]
        fn ud9_ud11_failed_autosave_shows_one_toast_and_retries_next_interval(
            cx: &mut TestAppContext,
        ) {
            let root = TempDir::new("ud9_fail_toast");
            let blocker = root.path().join("recovery-blocker");
            fs::write(&blocker, b"not-a-dir").unwrap();
            let recovery_dir = blocker.join("recovery");

            let (f, vcx) = open_shell_with_recovery(&recovery_dir, Vec::new(), cx);
            let (doc, toast_layer) = vcx.update(|_, cx| {
                let ws = f.workspace.read(cx);
                (
                    ws.active_document().unwrap().clone(),
                    ws.toast_layer().unwrap().clone(),
                )
            });

            modify_doc(&doc, "R1", 0, vcx);
            vcx.executor().advance_clock(AUTOSAVE_INTERVAL);
            vcx.run_until_parked();

            vcx.update(|_, cx| {
                let layer = toast_layer.read(cx);
                assert_eq!(
                    layer.toasts().len(),
                    1,
                    "UD9: failed autosave shows one toast"
                );
                assert_eq!(layer.toasts()[0].kind, crate::toast::ToastKind::Warning);
                assert!(layer.toasts()[0].title.starts_with("Autosave failed"));
                assert!(
                    f.workspace.read(cx).has_active_autosave_timer(),
                    "retry scheduled at next interval"
                );
            });

            // Additional edit within the 8 s toast lifetime does not spam duplicate failure toasts.
            vcx.executor().advance_clock(Duration::from_secs(3));
            vcx.run_until_parked();
            modify_doc(&doc, "R2", 6, vcx);
            vcx.update(|_, cx| {
                assert_eq!(toast_layer.read(cx).toasts().len(), 1);
            });

            // Remove disk blocker so the retry at +60 s succeeds and drops the timer.
            fs::remove_file(&blocker).unwrap();
            vcx.executor().advance_clock(Duration::from_secs(57));
            vcx.run_until_parked();

            let entries = scan_recovery_dir(&recovery_dir);
            assert_eq!(entries.len(), 1);
            let saved = files::load_doc(&entries[0].doc_path, &SymbolLibrary::builtin()).unwrap();
            assert_eq!(saved.parts().count(), 2);
            vcx.update(|_, cx| assert!(!f.workspace.read(cx).has_active_autosave_timer()));
        }

        #[gpui::test]
        fn uinv2_autosave_and_input_tracking_cause_zero_sheet_paints(cx: &mut TestAppContext) {
            let root = TempDir::new("uinv2_recovery");
            let recovery_dir = root.path().join("recovery");
            let (f, vcx) = open_shell_with_recovery(&recovery_dir, Vec::new(), cx);
            let (doc, canvas) = vcx.update(|_, cx| {
                let d = f.workspace.read(cx).active_document().unwrap().clone();
                let c = d.read(cx).canvas().clone();
                (d, c)
            });

            let h = crate::shell::test_support::H {
                shell: f.shell.clone(),
                workspace: f.workspace.clone(),
                canvas: canvas.clone(),
            };
            assert_eq!(to_mouse(&h, vcx), (0, 0));

            // Commit the edit and let its single sheet paint settle before counting autosave paints.
            modify_doc(&doc, "R1", 0, vcx);
            let paints_before = h.sheet_paints(vcx);

            vcx.executor().advance_clock(Duration::from_secs(30));
            vcx.run_until_parked();
            vcx.simulate_mouse_move(
                point(SHEET_POINT.x + px(10.0), SHEET_POINT.y),
                None,
                Modifiers::none(),
            );
            vcx.run_until_parked();
            vcx.executor().advance_clock(Duration::from_secs(31));
            vcx.run_until_parked();

            assert_eq!(scan_recovery_dir(&recovery_dir).len(), 1);
            assert_eq!(
                h.sheet_paints(vcx),
                paints_before,
                "UINV2: input tracking and autosave never paint the sheet"
            );
        }
    }
}
