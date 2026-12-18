//! Schematic canvas views, camera, and tools.

pub mod camera;
pub mod camera_anim;
pub mod input;
pub mod instrument_host;
pub mod keymap;
pub mod overlay;
pub mod selection;
pub mod sheet;
pub mod snap_px;
pub mod tool;

pub use camera::Camera;
pub use camera_anim::{
    CameraAnimation, FIT_FILL_FRACTION, VIEW_ANIM_DURATION, ViewAnimation, doc_bounds, ease_out,
    fit_area_camera, fit_rect_camera, fit_sheet_camera, selection_bounds, zoom_to_selection_camera,
};
pub use input::{CanvasEvent, CanvasStatus, Navigator, SheetCanvas};
pub use instrument_host::{
    DEFAULT_INSTRUMENT_SIZE, DEFAULT_TRACE_COLUMNS, InstrumentPaintScope, InstrumentRate,
    InstrumentStub, frame_stride,
};
pub use overlay::{
    AgentGhostMovedPart, AgentGhostPart, AgentPreviewGhost, CachedSheet, NetHighlight,
    OverlayEvent, OverlayPaintScope, OverlayView,
};
pub use selection::{RubberBand, Selection, SelectionState};
pub use sheet::{PreparedTextCache, SheetView};
pub use tool::{
    CanvasClipboard, CanvasNotice, FOLLOW_PREVIEW_CAP, FollowPreview, LabelEditTarget,
    LabelGesture, LabelTarget, PasteGesture, PlacePrefixProvider, PlaceProvider, PlaceRequest,
};

/// Render-only layer flags (canvas-plan D5, T8.2; ui-plan UD22, UK15).
///
/// A rendering preference, never document data: it does not reach `Doc`, never creates a
/// command and never changes the revision (INV11). Hidden label kinds are neither drawn nor
/// hit; their layout is still computed for the full label set, so visible labels never move.
/// `Default` is every flag on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayerVisibility {
    /// Part designators (`R1`).
    pub designators: bool,
    /// Part values (`10k`).
    pub values: bool,
    /// Net label text; a hidden net label is also unselectable.
    pub net_names: bool,
    /// Pin numbers.
    pub pin_numbers: bool,
    /// Grid dots; the paper stays.
    pub grid: bool,
}

impl LayerVisibility {
    /// Every layer shown (the default).
    pub const ALL: Self = Self {
        designators: true,
        values: true,
        net_names: true,
        pin_numbers: true,
        grid: true,
    };
}

impl Default for LayerVisibility {
    fn default() -> Self {
        Self::ALL
    }
}
