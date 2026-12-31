//! Open schematic documents: one [`Doc`], one [`SheetCanvas`], save point and metadata (UD4, UD6).
//!
//! Each tab in [`crate::Workspace`] owns one [`Document`] entity. Its [`SheetCanvas`] (and
//! attached [`OverlayView`]) stays alive across tab switches so camera, selection, tool state
//! and undo history are preserved (UINV8). Dirty tracking compares [`Doc::history_cursor`]
//! against the cursor captured at the last save ([`HistoryMark::Cursor`], U2.1, UINV6).

use crate::{
    chrome::{tab_order, tab_strip::TabInfo},
    files::FileError,
};
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, EventEmitter, SharedString, Subscription,
};
use omnia_canvas::{Camera, OverlayEvent, OverlayView, PreparedTextCache, SheetCanvas};
use omnia_doc::{Doc, Pt};
use omnia_theme::Theme;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

/// Lifecycle state of an open document (UD7, section 10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocState {
    Loading,
    Ready,
    Saving,
    Failed,
}

/// Save point in the document's undo history (UD6, U2.1, UD9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryMark {
    Cursor(u64),
    /// Restored from an autosave recovery copy (`UD9`, `UTC-recovery`): modified until saved.
    Unsaved,
}

/// Events emitted by [`Document`] when its modified flag, history, counts, name or file state change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentEvent {
    Modified(bool),
    HistoryChanged {
        can_undo: bool,
        can_redo: bool,
    },
    CountsChanged {
        parts: usize,
        nets: usize,
    },
    SelectionChanged(bool),
    /// The single selected part or the selection size changed. Emitted only while
    /// [`Document::set_track_selection_target`] is on (the Toolbox inspector is open), so a
    /// closed inspector adds no work to selecting (UB5).
    SelectionTargetChanged(SelectionTarget),
    PartActivated(omnia_doc::PartId),
    Changed,
    Renamed,
    Saved,
    Loaded,
    Failed(FileError),
}

/// What the Toolbox inspector shows for a selection: its size and, when exactly one part or
/// label is selected, that item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectionTarget {
    pub count: usize,
    pub part: Option<omnia_doc::PartId>,
    pub label: Option<omnia_doc::LabelId>,
}

impl SelectionTarget {
    /// Reads `selection` without allocating.
    pub fn of(selection: &[omnia_doc::ItemId]) -> Self {
        let (part, label) = match selection {
            [omnia_doc::ItemId::Part(id)] => (Some(*id), None),
            [omnia_doc::ItemId::Label(id)] => (None, Some(*id)),
            _ => (None, None),
        };
        Self {
            count: selection.len(),
            part,
            label,
        }
    }
}

/// An open document and its canvas (UD4, UD6).
pub struct Document {
    doc: Entity<Doc>,
    canvas: Entity<SheetCanvas>,
    path: Option<PathBuf>,
    /// The project folder Save As offers until the design has a path (`UD26`).
    save_folder: Option<PathBuf>,
    name: SharedString,
    saved: HistoryMark,
    state: DocState,
    last_cursor: u64,
    last_modified: bool,
    last_can_undo: bool,
    last_can_redo: bool,
    last_counts: (usize, usize),
    last_has_selection: bool,
    track_selection_target: bool,
    last_selection_target: SelectionTarget,
    pending_place_source: Rc<RefCell<Option<Arc<str>>>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DocumentEvent> for Document {}

struct MountedCanvas {
    canvas: Entity<SheetCanvas>,
    pending_place_source: Rc<RefCell<Option<Arc<str>>>>,
    cursor: u64,
    can_undo: bool,
    can_redo: bool,
    counts: (usize, usize),
    has_selection: bool,
    subscriptions: Vec<Subscription>,
}

/// Inputs for completing a background file load (`UD7`, `UB10`, `D8`).
pub struct LoadedDoc {
    pub doc: Entity<Doc>,
    pub path: PathBuf,
    pub camera: Camera,
    pub theme: &'static Theme,
    pub prepared_text: Option<PreparedTextCache>,
}

/// Inputs for completing a background recovery load (`UD9`, `UB10`, `D8`).
pub struct RecoveredDoc {
    pub doc: Entity<Doc>,
    pub path: Option<PathBuf>,
    pub name: SharedString,
    pub camera: Camera,
    pub theme: &'static Theme,
    pub prepared_text: Option<PreparedTextCache>,
}

struct MountedDoc {
    doc: Entity<Doc>,
    path: Option<PathBuf>,
    name: SharedString,
    camera: Camera,
    recovered: bool,
    theme: &'static Theme,
    prepared_text: Option<PreparedTextCache>,
}

impl Document {
    /// Display name of the `n`-th untitled document in a session (UK14).
    pub fn untitled_name(n: u32) -> SharedString {
        format!("Untitled {n}").into()
    }

    /// Display name of a file path: file name without extension (UQ4).
    pub fn name_for_path(path: &Path) -> SharedString {
        path.file_stem()
            .or_else(|| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Untitled".to_owned())
            .into()
    }

    /// Creates a new untitled document `"Untitled {n}"` with camera at origin and 100% zoom (UD7).
    pub fn untitled(n: u32, theme: &'static Theme, cx: &mut Context<Self>) -> Self {
        let doc = cx.new(|_| Doc::new());
        Self::from_doc(doc, None, Self::untitled_name(n), theme, cx)
    }

    /// Creates a loading placeholder document for `path` (`UD7`, `D8`).
    pub fn loading(path: PathBuf, theme: &'static Theme, cx: &mut Context<Self>) -> Self {
        let name = Self::name_for_path(&path);
        Self::loading_named(Some(path), name, theme, cx)
    }

    /// Creates a loading placeholder document with an explicit tab `name` (`UD9`).
    pub fn loading_named(
        path: Option<PathBuf>,
        name: SharedString,
        theme: &'static Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        let doc = cx.new(|_| Doc::new());
        let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
        let canvas = cx.new(|cx| SheetCanvas::new(camera, theme, cx));
        tab_order::configure_sheet_focus(canvas.read(cx).focus_handle());
        Self {
            doc,
            canvas,
            path,
            save_folder: None,
            name,
            saved: HistoryMark::Cursor(0),
            state: DocState::Loading,
            last_cursor: 0,
            last_modified: false,
            last_can_undo: false,
            last_can_redo: false,
            last_counts: (0, 0),
            last_has_selection: false,
            track_selection_target: false,
            last_selection_target: SelectionTarget::default(),
            pending_place_source: Rc::new(RefCell::new(None)),
            _subscriptions: Vec::new(),
        }
    }

    /// Wraps an existing `Doc` entity in a ready [`Document`] with its own [`SheetCanvas`] and
    /// [`OverlayView`], starting unmodified at `doc`'s current history cursor and default camera.
    pub fn from_doc(
        doc: Entity<Doc>,
        path: Option<PathBuf>,
        name: SharedString,
        theme: &'static Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::from_doc_with_camera(
            doc,
            path,
            name,
            Camera::new(Pt::ZERO, 1.0, Bounds::default()),
            theme,
            cx,
        )
    }

    fn from_mounted(spec: MountedDoc, cx: &mut Context<Self>) -> Self {
        let mounted = Self::build_canvas_and_subscriptions(
            &spec.doc,
            spec.camera,
            spec.theme,
            spec.prepared_text,
            cx,
        );
        let saved = if spec.recovered {
            HistoryMark::Unsaved
        } else {
            HistoryMark::Cursor(mounted.cursor)
        };
        Self {
            doc: spec.doc,
            canvas: mounted.canvas,
            path: spec.path,
            save_folder: None,
            name: spec.name,
            saved,
            state: DocState::Ready,
            last_cursor: mounted.cursor,
            last_modified: spec.recovered,
            last_can_undo: mounted.can_undo,
            last_can_redo: mounted.can_redo,
            last_counts: mounted.counts,
            last_has_selection: mounted.has_selection,
            track_selection_target: false,
            last_selection_target: SelectionTarget::default(),
            pending_place_source: mounted.pending_place_source,
            _subscriptions: mounted.subscriptions,
        }
    }

    /// Wraps an existing `Doc` entity in a ready [`Document`] with the given initial `camera`.
    pub fn from_doc_with_camera(
        doc: Entity<Doc>,
        path: Option<PathBuf>,
        name: SharedString,
        camera: Camera,
        theme: &'static Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::from_mounted(
            MountedDoc {
                doc,
                path,
                name,
                camera,
                recovered: false,
                theme,
                prepared_text: None,
            },
            cx,
        )
    }

    /// Wraps a recovered `Doc` entity in a ready [`Document`] bound to `path` (or untitled when
    /// `None`), starting modified until explicitly saved (`UD9`, `UTC-recovery`).
    pub fn from_recovered(
        doc: Entity<Doc>,
        path: Option<PathBuf>,
        name: SharedString,
        camera: Camera,
        theme: &'static Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::from_mounted(
            MountedDoc {
                doc,
                path,
                name,
                camera,
                recovered: true,
                theme,
                prepared_text: None,
            },
            cx,
        )
    }

    fn build_canvas_and_subscriptions(
        doc: &Entity<Doc>,
        camera: Camera,
        theme: &'static Theme,
        prepared_text: Option<PreparedTextCache>,
        cx: &mut Context<Self>,
    ) -> MountedCanvas {
        let pending_place_source: Rc<RefCell<Option<Arc<str>>>> = Rc::new(RefCell::new(None));
        let place_source = Rc::clone(&pending_place_source);
        let prefix_source = Rc::clone(&pending_place_source);
        let overlay = cx.new(|cx| OverlayView::new(doc.clone(), camera.clone(), theme, cx));
        let canvas = cx.new(|cx| {
            let mut canvas = SheetCanvas::new(camera, theme, cx);
            match prepared_text {
                Some(prepared) => canvas.set_doc_prepared(doc.clone(), prepared, cx),
                None => canvas.set_doc(Some(doc.clone()), cx),
            }
            canvas.set_overlay(Some(overlay.clone()), cx);
            canvas.set_place_provider(
                Some(Rc::new(move |request| {
                    let catalog = omnia_parts::Catalog::builtin();
                    if let Some(source_id) = place_source.borrow().as_ref()
                        && let Ok(def) = catalog.resolve(source_id)
                        && def.embedded.symbol == request.symbol
                    {
                        return catalog
                            .place_command(
                                source_id,
                                request.at,
                                request.orient,
                                request.designator,
                            )
                            .ok();
                    }
                    catalog
                        .place_symbol(
                            request.symbol,
                            request.at,
                            request.orient,
                            request.designator,
                            None,
                        )
                        .ok()
                })),
                cx,
            );
            canvas.set_place_prefix_provider(
                Some(Rc::new(move |symbol| {
                    let catalog = omnia_parts::Catalog::builtin();
                    if let Some(source_id) = prefix_source.borrow().as_ref()
                        && let Ok(def) = catalog.resolve(source_id)
                        && def.embedded.symbol == symbol
                    {
                        let prefix = def.embedded.designator_prefix.clone();
                        if !prefix.is_empty() {
                            return Some(prefix);
                        }
                    }
                    catalog
                        .default_for_symbol(symbol)
                        .map(|def| def.embedded.designator_prefix.clone())
                        .filter(|prefix| !prefix.is_empty())
                })),
                cx,
            );
            canvas
        });
        tab_order::configure_sheet_focus(canvas.read(cx).focus_handle());
        let (cursor, can_undo, can_redo, parts, nets) = {
            let doc_ref = doc.read(cx);
            (
                doc_ref.history_cursor(),
                doc_ref.can_undo(),
                doc_ref.can_redo(),
                doc_ref.part_count(),
                doc_ref.net_count(),
            )
        };
        let has_selection = !overlay.read(cx).selection().is_empty();
        let history_sub = SheetCanvas::subscribe_history(&canvas, cx, |this, _history, cx| {
            this.sync(cx);
        });
        let doc_sub = cx.observe(doc, |this, _doc, cx| {
            this.sync(cx);
        });
        let selection_sub =
            cx.subscribe(
                &overlay,
                |this, overlay, event: &OverlayEvent, cx| match *event {
                    OverlayEvent::SelectionChanged => {
                        let selection = overlay.read(cx).selection();
                        let has_selection = !selection.is_empty();
                        let target = SelectionTarget::of(selection);
                        // `CommandState` follows only `has_selection`, so moving the selection
                        // from one part to another re-renders no menu or toolbar.
                        if has_selection != this.last_has_selection {
                            this.last_has_selection = has_selection;
                            cx.emit(DocumentEvent::SelectionChanged(has_selection));
                        }
                        if this.track_selection_target && target != this.last_selection_target {
                            this.last_selection_target = target;
                            cx.emit(DocumentEvent::SelectionTargetChanged(target));
                        }
                    }
                    OverlayEvent::PartActivated(part_id) => {
                        cx.emit(DocumentEvent::PartActivated(part_id));
                    }
                },
            );
        MountedCanvas {
            canvas,
            pending_place_source,
            cursor,
            can_undo,
            can_redo,
            counts: (parts, nets),
            has_selection,
            subscriptions: vec![history_sub, doc_sub, selection_sub],
        }
    }

    pub fn doc(&self) -> &Entity<Doc> {
        &self.doc
    }

    pub fn canvas(&self) -> &Entity<SheetCanvas> {
        &self.canvas
    }

    /// Sets the catalog `source_id` override used by the next interactive `Tool::Place`
    /// commits on this document (`None` reverts to the symbol's default built-in definition).
    pub fn set_pending_place_source(&self, source_id: Option<Arc<str>>) {
        *self.pending_place_source.borrow_mut() = source_id;
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn name(&self) -> &SharedString {
        &self.name
    }

    pub fn state(&self) -> DocState {
        self.state
    }

    pub fn saved_mark(&self) -> HistoryMark {
        self.saved
    }

    /// The project folder a design was started in, until it is saved somewhere (`UD26`).
    pub fn save_folder(&self) -> Option<&Path> {
        self.save_folder.as_deref()
    }

    pub fn set_save_folder(&mut self, folder: Option<PathBuf>) {
        self.save_folder = folder;
    }

    pub fn is_untitled(&self) -> bool {
        self.path.is_none()
    }

    /// Whether the document differs from its last saved state (`UD6`, `UINV6`).
    pub fn is_modified(&self, cx: &App) -> bool {
        if self.state == DocState::Loading {
            return false;
        }
        match self.saved {
            HistoryMark::Cursor(saved) => self.doc.read(cx).history_cursor() != saved,
            HistoryMark::Unsaved => true,
        }
    }

    pub fn can_undo(&self, cx: &App) -> bool {
        self.doc.read(cx).can_undo()
    }

    pub fn can_redo(&self, cx: &App) -> bool {
        self.doc.read(cx).can_redo()
    }

    pub fn part_count(&self, cx: &App) -> usize {
        self.doc.read(cx).part_count()
    }

    pub fn net_count(&self, cx: &App) -> usize {
        self.doc.read(cx).net_count()
    }

    /// Placed parts whose symbol is of the Instrument class in `library`, the classification the
    /// sheet's instrument drawing uses (UQ27, UD22). Not the open floating instrument frames.
    pub fn instrument_count(&self, library: &omnia_symbols::SymbolLibrary, cx: &App) -> usize {
        self.doc
            .read(cx)
            .parts()
            .filter(|(_, part)| {
                library
                    .try_get(part.symbol)
                    .is_some_and(|def| def.class == omnia_symbols::SymbolClass::Instrument)
            })
            .count()
    }

    /// `(part_count, net_count)` of this document (U2.1).
    pub fn counts(&self, cx: &App) -> (usize, usize) {
        let doc = self.doc.read(cx);
        (doc.part_count(), doc.net_count())
    }

    pub fn has_selection(&self, cx: &App) -> bool {
        self.canvas
            .read(cx)
            .overlay()
            .is_some_and(|overlay| !overlay.read(cx).selection().is_empty())
    }

    /// The current selection as the inspector sees it.
    pub fn selection_target(&self, cx: &App) -> SelectionTarget {
        self.canvas
            .read(cx)
            .overlay()
            .map_or_else(SelectionTarget::default, |overlay| {
                SelectionTarget::of(overlay.read(cx).selection())
            })
    }

    /// Turns [`DocumentEvent::SelectionTargetChanged`] on or off. Turning it on records the
    /// current target without emitting, since the caller syncs explicitly.
    pub fn set_track_selection_target(&mut self, track: bool, cx: &App) {
        self.track_selection_target = track;
        if track {
            self.last_selection_target = self.selection_target(cx);
        }
    }

    pub fn tab_info(&self, cx: &App) -> TabInfo {
        TabInfo {
            title: self.name.clone(),
            modified: self.is_modified(cx),
        }
    }

    fn apply_loaded(&mut self, spec: MountedDoc, cx: &mut Context<Self>) {
        let recovered = spec.recovered;
        let track = self.track_selection_target;
        *self = Self::from_mounted(spec, cx);
        self.set_track_selection_target(track, cx);
        cx.emit(DocumentEvent::Loaded);
        if recovered {
            cx.emit(DocumentEvent::Modified(true));
        }
        cx.notify();
    }

    /// Completes a background load by mounting the parsed `doc`, `camera`, and canvas (`UD7`, `D8`).
    pub fn finish_loading(
        &mut self,
        doc: Entity<Doc>,
        path: PathBuf,
        camera: Camera,
        theme: &'static Theme,
        cx: &mut Context<Self>,
    ) {
        self.finish_loading_prepared(
            LoadedDoc {
                doc,
                path,
                camera,
                theme,
                prepared_text: None,
            },
            cx,
        );
    }

    /// Completes a background load using an optional background-prepared [`PreparedTextCache`]
    /// so the first paint avoids re-running part-label placement on the UI thread (`UB10`, `B5`, `D8`).
    pub fn finish_loading_prepared(&mut self, loaded: LoadedDoc, cx: &mut Context<Self>) {
        let name = Self::name_for_path(&loaded.path);
        self.apply_loaded(
            MountedDoc {
                doc: loaded.doc,
                path: Some(loaded.path),
                name,
                camera: loaded.camera,
                recovered: false,
                theme: loaded.theme,
                prepared_text: loaded.prepared_text,
            },
            cx,
        );
    }

    /// Completes a background recovery load, keeping the document modified until saved (`UD9`).
    pub fn finish_recovering(
        &mut self,
        doc: Entity<Doc>,
        path: Option<PathBuf>,
        name: SharedString,
        camera: Camera,
        theme: &'static Theme,
        cx: &mut Context<Self>,
    ) {
        self.finish_recovering_prepared(
            RecoveredDoc {
                doc,
                path,
                name,
                camera,
                theme,
                prepared_text: None,
            },
            cx,
        );
    }

    /// Completes a background recovery load using an optional background-prepared
    /// [`PreparedTextCache`] (`UD9`, `UB10`, `D8`).
    pub fn finish_recovering_prepared(&mut self, recovered: RecoveredDoc, cx: &mut Context<Self>) {
        self.apply_loaded(
            MountedDoc {
                doc: recovered.doc,
                path: recovered.path,
                name: recovered.name,
                camera: recovered.camera,
                recovered: true,
                theme: recovered.theme,
                prepared_text: recovered.prepared_text,
            },
            cx,
        );
    }

    /// Transitions a loading document to `Failed` and emits [`DocumentEvent::Failed`].
    pub fn fail_loading(&mut self, error: FileError, cx: &mut Context<Self>) {
        self.state = DocState::Failed;
        cx.emit(DocumentEvent::Failed(error));
        cx.notify();
    }

    /// Updates the lifecycle state (for example `Ready` -> `Saving` -> `Ready`).
    pub fn set_state(&mut self, state: DocState, cx: &mut Context<Self>) {
        if self.state != state {
            self.state = state;
            cx.notify();
        }
    }

    /// Records the current history cursor as the saved point and emits [`DocumentEvent::Saved`]
    /// (plus [`DocumentEvent::Modified`] if the modified state changed).
    pub fn mark_saved(&mut self, cx: &mut Context<Self>) {
        let cursor = self.doc.read(cx).history_cursor();
        self.mark_saved_at(cursor, cx);
    }

    /// Records `cursor` (captured before an async write) as the saved point (`UD7`, `UINV7`).
    /// Any edits committed while the write was in flight advance the live cursor past `cursor`,
    /// keeping the document modified.
    pub fn mark_saved_at(&mut self, cursor: u64, cx: &mut Context<Self>) {
        self.state = DocState::Ready;
        self.saved = HistoryMark::Cursor(cursor);
        self.sync(cx);
        cx.emit(DocumentEvent::Saved);
    }

    /// Restores ready state after a failed save without moving the save point (`UD7`, `UINV7`).
    pub fn fail_saving(&mut self, error: FileError, cx: &mut Context<Self>) {
        self.state = DocState::Ready;
        cx.emit(DocumentEvent::Failed(error));
        cx.notify();
    }

    /// Binds a file path, updates the tab label to its stem (UQ4), and emits
    /// [`DocumentEvent::Renamed`] if the label changed.
    pub fn set_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let next_name = Self::name_for_path(&path);
        let renamed = next_name != self.name;
        self.path = Some(path);
        self.save_folder = None;
        if renamed {
            self.name = next_name;
            cx.emit(DocumentEvent::Renamed);
        }
    }

    /// Synchronizes cached modified, history and count snapshots with the underlying [`Doc`],
    /// emitting events for any values that changed.
    pub fn sync(&mut self, cx: &mut Context<Self>) {
        let (cursor, can_undo, can_redo, parts, nets) = {
            let doc = self.doc.read(cx);
            (
                doc.history_cursor(),
                doc.can_undo(),
                doc.can_redo(),
                doc.part_count(),
                doc.net_count(),
            )
        };
        let modified = match self.saved {
            HistoryMark::Cursor(saved) => cursor != saved,
            HistoryMark::Unsaved => true,
        };
        let doc_changed = cursor != self.last_cursor || (parts, nets) != self.last_counts;
        self.last_cursor = cursor;

        if modified != self.last_modified {
            self.last_modified = modified;
            cx.emit(DocumentEvent::Modified(modified));
        }
        if can_undo != self.last_can_undo || can_redo != self.last_can_redo {
            self.last_can_undo = can_undo;
            self.last_can_redo = can_redo;
            cx.emit(DocumentEvent::HistoryChanged { can_undo, can_redo });
        }
        if (parts, nets) != self.last_counts {
            self.last_counts = (parts, nets);
            cx.emit(DocumentEvent::CountsChanged { parts, nets });
        }
        if doc_changed {
            cx.emit(DocumentEvent::Changed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use omnia_doc::{Command, GRID_NM, Orient, Pt};
    use omnia_symbols::SymbolLibrary;
    use omnia_theme::GRAPHITE;
    use std::{cell::RefCell, rc::Rc};

    fn place_resistor_cmd(designator: &str, x: i32) -> Command {
        let lib = SymbolLibrary::builtin();
        let symbol = lib.by_name("Resistor-IEEE-Standard").unwrap();
        lib.place_command(
            symbol,
            Pt {
                x: x * GRID_NM,
                y: 0,
            },
            Orient::default(),
            designator.into(),
            "1k".into(),
        )
    }

    #[gpui::test]
    fn ud6_history_cursor_tracks_saved_point_and_branches(cx: &mut TestAppContext) {
        let document = cx.new(|cx| Document::untitled(1, &GRAPHITE, cx));
        let events: Rc<RefCell<Vec<DocumentEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let log = events.clone();
        cx.update(|cx| {
            cx.subscribe(&document, move |_, event: &DocumentEvent, _| {
                log.borrow_mut().push(event.clone());
            })
            .detach();
        });

        let doc_entity = cx.read(|cx| document.read(cx).doc().clone());
        assert!(!cx.read(|cx| document.read(cx).is_modified(cx)));
        assert_eq!(cx.read(|cx| document.read(cx).counts(cx)), (0, 0));

        // Apply A -> modified, 1 part (2 pins = 2 nets), can_undo.
        cx.update(|cx| {
            doc_entity.update(cx, |doc, cx| {
                doc.apply(place_resistor_cmd("R1", 0)).unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.read(|cx| document.read(cx).is_modified(cx)));
        assert_eq!(cx.read(|cx| document.read(cx).counts(cx)), (1, 2));
        assert!(cx.read(|cx| document.read(cx).can_undo(cx)));
        assert!(!cx.read(|cx| document.read(cx).can_redo(cx)));
        assert!(events.borrow().contains(&DocumentEvent::Modified(true)));

        // Save at A -> unmodified.
        cx.update(|cx| document.update(cx, |d, cx| d.mark_saved(cx)));
        cx.run_until_parked();
        assert!(!cx.read(|cx| document.read(cx).is_modified(cx)));

        // Apply B -> modified, then undo B -> back at saved point (unmodified).
        cx.update(|cx| {
            doc_entity.update(cx, |doc, cx| {
                doc.apply(place_resistor_cmd("R2", 6)).unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.read(|cx| document.read(cx).is_modified(cx)));
        assert_eq!(cx.read(|cx| document.read(cx).counts(cx)), (2, 4));

        cx.update(|cx| {
            doc_entity.update(cx, |doc, cx| {
                doc.undo().unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(!cx.read(|cx| document.read(cx).is_modified(cx)));
        assert_eq!(cx.read(|cx| document.read(cx).counts(cx)), (1, 2));

        // Undo A -> modified; apply C (discarding A's saved branch); undo C -> still modified.
        cx.update(|cx| {
            doc_entity.update(cx, |doc, cx| {
                doc.undo().unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.read(|cx| document.read(cx).is_modified(cx)));

        cx.update(|cx| {
            doc_entity.update(cx, |doc, cx| {
                doc.apply(place_resistor_cmd("R3", 12)).unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.read(|cx| document.read(cx).is_modified(cx)));

        cx.update(|cx| {
            doc_entity.update(cx, |doc, cx| {
                doc.undo().unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.read(|cx| document.read(cx).is_modified(cx)));
    }

    #[gpui::test]
    fn sheet_canvas_undo_and_redo_drive_document_events(cx: &mut TestAppContext) {
        use gpui::{AppContext as _, IntoElement, Render, Window};

        struct CanvasHost(Entity<SheetCanvas>);
        impl Render for CanvasHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.clone()
            }
        }

        let document = cx.new(|cx| Document::untitled(1, &GRAPHITE, cx));
        let (doc_entity, canvas) = cx.read(|cx| {
            let d = document.read(cx);
            (d.doc().clone(), d.canvas().clone())
        });
        let (_host, cx) = cx.add_window_view(|_, _| CanvasHost(canvas.clone()));
        let events: Rc<RefCell<Vec<DocumentEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let log = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&document, move |_, event: &DocumentEvent, _| {
                log.borrow_mut().push(event.clone());
            })
            .detach();
        });
        cx.update(|_, cx| {
            doc_entity.update(cx, |doc, cx| {
                doc.apply(place_resistor_cmd("R1", 0)).unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        events.borrow_mut().clear();

        // Undo and redo through SheetCanvas (no cx.notify on doc_entity): CanvasHistoryEvent
        // drives Document::sync and emits DocumentEvent.
        cx.update(|window, cx| {
            canvas.update(cx, |c, cx| c.undo(window, cx));
        });
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| document.read(cx).is_modified(cx)));
        assert_eq!(cx.update(|_, cx| document.read(cx).counts(cx)), (0, 0));
        assert!(events.borrow().contains(&DocumentEvent::Modified(false)));

        events.borrow_mut().clear();
        cx.update(|window, cx| {
            canvas.update(cx, |c, cx| c.redo(window, cx));
        });
        cx.run_until_parked();
        assert!(cx.update(|_, cx| document.read(cx).is_modified(cx)));
        assert_eq!(cx.update(|_, cx| document.read(cx).counts(cx)), (1, 2));
        assert!(events.borrow().contains(&DocumentEvent::Modified(true)));
    }

    #[gpui::test]
    fn ud9_from_recovered_starts_modified_until_saved(cx: &mut TestAppContext) {
        let doc_entity = cx.new(|_| Doc::new());
        let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
        let orig_path = PathBuf::from("/tmp/recovered.omnia");
        let document = cx.new(|cx| {
            Document::from_recovered(
                doc_entity.clone(),
                Some(orig_path.clone()),
                Document::name_for_path(&orig_path),
                camera,
                &GRAPHITE,
                cx,
            )
        });

        assert!(cx.read(|cx| document.read(cx).is_modified(cx)));
        assert_eq!(
            cx.read(|cx| document.read(cx).saved_mark()),
            HistoryMark::Unsaved
        );

        // Applying an edit and undoing back to cursor 0 keeps a recovered doc modified.
        cx.update(|cx| {
            doc_entity.update(cx, |doc, cx| {
                doc.apply(place_resistor_cmd("R1", 0)).unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.read(|cx| document.read(cx).is_modified(cx)));

        cx.update(|cx| {
            doc_entity.update(cx, |doc, cx| {
                doc.undo().unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.read(|cx| document.read(cx).is_modified(cx)));

        // Saving clears the modified state and moves HistoryMark to Cursor.
        cx.update(|cx| document.update(cx, |d, cx| d.mark_saved(cx)));
        cx.run_until_parked();
        assert!(!cx.read(|cx| document.read(cx).is_modified(cx)));
        assert_eq!(
            cx.read(|cx| document.read(cx).saved_mark()),
            HistoryMark::Cursor(0)
        );
    }
}
