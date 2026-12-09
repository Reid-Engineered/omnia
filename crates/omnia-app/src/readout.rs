//! The status bar's dynamic readouts (UD18): simulation time, cursor, grid, zoom and counts,
//! painted by [`Readout`], a custom element that paints each character from a cached shaped
//! glyph line in Source Code Pro. The face is monospaced, so each character sits at a fixed
//! advance and nothing is reshaped or allocated per frame (UB5).
//!
//! The readouts live in the small `.cached()` [`Readouts`] view, notified by
//! [`CanvasEvent::Status`] and placed as a sibling of the static `.cached()` `StatusBar` in
//! the bottom row: GPUI's `mark_view_dirty` walks ancestor views, so nesting this view inside
//! `StatusBar` would re-render `StatusBar` on every status update (US3, U0.6). `StatusBar`
//! then re-renders only when a message, hint, ERC state or the active tab changes.
//!
//! Text too long for the view gives up whole slots rather than spilling over the status bar
//! (UD12): the counts first, then the simulation time. The cursor, grid and zoom stay. The
//! choice is made at paint from the view's own width, as a slice of the one formatted text.

use crate::theme;
use gpui::{
    App, Bounds, Context, Element, ElementId, Entity, GlobalElementId, Hsla, InspectorElementId,
    IntoElement, LayoutId, Pixels, Render, ShapedLine, SharedString, Style, Subscription, TextRun,
    Window, font, point, px, relative,
};
use omnia_canvas::{CanvasEvent, CanvasStatus, SheetCanvas};
use omnia_doc::Pt;
use omnia_theme::Theme;
use std::rc::Rc;

const NM_PER_MM: f64 = 1_000_000.0;
const READOUT_FONT_SIZE: f32 = 11.5;
/// Right inset of the readout text inside its view (UK6's right alignment).
const READOUT_RIGHT_INSET: f32 = 14.0;
/// Slots are separated by five spaces (UK6, kept from T1.5's `format_status`).
const SLOT_GAP: &str = "     ";

/// Simulation time while idle (UD18, UD19: em dash; this build's `SimState` is
/// `Unavailable`).
pub const SIM_TIME_IDLE: &str = "Tran: —";
/// Counts until U2.2 supplies `Doc` counts (UD18 section 14, U1.8's task line).
pub const COUNTS_PLACEHOLDER: &str = "— parts · — nets";
/// The bottom-row width reserved for the readouts view: ordinary readout text at Source
/// Code Pro's advance, plus its right inset. Longer text drops slots (UD12).
pub const READOUTS_WIDTH: f32 = 600.0;

// ---- Fixed-capacity stack text -------------------------------------------------------------

/// Stack-allocated UTF-8 buffer for formatting readouts without heap allocation (UB5).
/// Ported from the US3 prototype in `omnia-bench` (`spike/shell_cache.rs`).
#[derive(Clone, Copy)]
pub struct FixedText<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> FixedText<N> {
    pub fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    pub fn as_str(&self) -> &str {
        // SAFETY: only valid UTF-8 slices are ever pushed into `buf`.
        unsafe { std::str::from_utf8_unchecked(&self.buf[..self.len]) }
    }

    fn push_str(&mut self, s: &str) {
        let bytes = s.as_bytes();
        let avail = N.saturating_sub(self.len);
        let take = bytes.len().min(avail);
        if take == 0 {
            return;
        }
        // Keep UTF-8 boundary when truncating.
        let mut end = take;
        while end > 0 && (bytes[end - 1] & 0b1100_0000) == 0b1000_0000 && end < bytes.len() {
            end -= 1;
        }
        if end < bytes.len() && (bytes[end] & 0b1100_0000) == 0b1000_0000 {
            while end > 0 && !s.is_char_boundary(end) {
                end -= 1;
            }
        }
        self.buf[self.len..self.len + end].copy_from_slice(&bytes[..end]);
        self.len += end;
    }

    fn pop_byte(&mut self) {
        if self.len > 0 {
            self.len -= 1;
        }
    }
}

impl<const N: usize> Default for FixedText<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> core::fmt::Write for FixedText<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.push_str(s);
        Ok(())
    }
}

fn format_sim_time_into(out: &mut FixedText<192>, sim_time_ms: Option<u64>) {
    use core::fmt::Write as _;
    match sim_time_ms {
        None => out.push_str(SIM_TIME_IDLE),
        Some(ms) if ms < 1_000 => {
            let _ = write!(out, "Tran: {ms} ms");
        }
        Some(ms) => {
            let _ = write!(out, "Tran: {:.2} s", ms as f64 / 1_000.0);
        }
    }
}

fn format_cursor_into(out: &mut FixedText<192>, cursor: Option<Pt>) {
    use core::fmt::Write as _;
    match cursor {
        Some(p) => {
            let _ = write!(
                out,
                "{:.2}, {:.2} mm",
                f64::from(p.x) / NM_PER_MM,
                f64::from(p.y) / NM_PER_MM
            );
        }
        None => out.push_str("—"),
    }
}

fn format_grid_into(out: &mut FixedText<192>, step_nm: i32) {
    use core::fmt::Write as _;
    let mut tmp = FixedText::<32>::new();
    let _ = write!(tmp, "{:.6}", f64::from(step_nm) / NM_PER_MM);
    let dot = tmp.as_str().find('.').unwrap_or(tmp.len);
    while tmp.as_str().ends_with('0') && tmp.len - dot > 3 {
        tmp.pop_byte();
    }
    out.push_str(tmp.as_str());
}

/// The formatted readout text and where its droppable slots begin (UD12), all on the stack.
#[derive(Clone, Copy)]
struct ReadoutText {
    all: FixedText<192>,
    /// Byte offset of the cursor slot: before it are the simulation time and its gap.
    cursor_start: usize,
    /// Byte offset of the gap before the counts: from it to the end goes with the counts.
    counts_start: usize,
}

impl ReadoutText {
    /// Formats every slot in UD18's order; allocates nothing.
    fn new(
        status: &CanvasStatus,
        counts: Option<(usize, usize)>,
        sim_time_ms: Option<u64>,
    ) -> Self {
        use core::fmt::Write as _;
        let mut out = FixedText::<192>::new();
        format_sim_time_into(&mut out, sim_time_ms);
        out.push_str(SLOT_GAP);
        let cursor_start = out.len;
        format_cursor_into(&mut out, status.cursor);
        out.push_str(SLOT_GAP);
        out.push_str("grid ");
        format_grid_into(&mut out, status.grid);
        out.push_str(SLOT_GAP);
        let _ = write!(out, "zoom {:.0}%", f64::from(status.zoom) * 100.0);
        let counts_start = out.len;
        out.push_str(SLOT_GAP);
        match counts {
            Some((parts, nets)) => {
                let _ = write!(out, "{parts} parts · {nets} nets");
            }
            None => out.push_str(COUNTS_PLACEHOLDER),
        }
        Self {
            all: out,
            cursor_start,
            counts_start,
        }
    }

    /// The widest of UD12's forms whose characters, `advance` apart, fit in `room`: every
    /// slot; without the counts; without the counts and the simulation time. The last is
    /// returned even when it does not fit: nothing further is dropped.
    fn fitting(&self, advance: Pixels, room: Pixels) -> &str {
        let all = self.all.as_str();
        let fits = |text: &str| advance * text.chars().count() as f32 <= room;
        if fits(all) {
            return all;
        }
        let without_counts = &all[..self.counts_start];
        if fits(without_counts) {
            return without_counts;
        }
        &all[self.cursor_start..self.counts_start]
    }
}

/// The whole right-hand readout text in UD18's order: simulation time, cursor (UQ8: kept
/// from T1.5, before grid), grid, zoom, counts. Counts are the active document's
/// `(parts, nets)` once the workspace supplies them (U2.2), and the placeholder before
/// that. Formatted on the stack; allocates nothing.
pub fn format_readouts(status: &CanvasStatus, counts: Option<(usize, usize)>) -> FixedText<192> {
    format_readouts_with_sim_time(status, counts, None)
}

/// Same as [`format_readouts`], overriding the simulation-time slot (`UD18`, `S3.6`).
pub fn format_readouts_with_sim_time(
    status: &CanvasStatus,
    counts: Option<(usize, usize)>,
    sim_time_ms: Option<u64>,
) -> FixedText<192> {
    ReadoutText::new(status, counts, sim_time_ms).all
}

// ---- Cached glyph lines --------------------------------------------------------------------

/// Cached single-character `ShapedLine`s in Source Code Pro for zero-allocation painting.
/// Built once per `Readouts` view (warm-up); painting then only reads it.
struct ReadoutCache {
    /// ASCII `0x20..=0x7E` at indices `0..95`, `'—'` at `95`, `'·'` at `96`.
    lines: Vec<ShapedLine>,
    advance: Pixels,
    ascent: Pixels,
    descent: Pixels,
    font_size: Pixels,
}

impl ReadoutCache {
    fn new(font_size: Pixels, color: Hsla, window: &Window) -> Self {
        let mut lines = Vec::with_capacity(97);
        let scp = font("Source Code Pro");
        let text_system = window.text_system();
        let shape_char = |ch: char| {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            let text: SharedString = s.to_owned().into();
            let run = TextRun {
                len: text.len(),
                font: scp.clone(),
                color,
                ..Default::default()
            };
            text_system.shape_line(text, font_size, &[run], None)
        };
        for code in 0x20u8..=0x7Eu8 {
            lines.push(shape_char(code as char));
        }
        lines.push(shape_char('—'));
        lines.push(shape_char('·'));

        let zero = &lines[(b'0' - 0x20) as usize];
        Self {
            advance: zero.width(),
            ascent: zero.ascent,
            descent: zero.descent,
            font_size,
            lines,
        }
    }

    fn line_for(&self, ch: char) -> Option<&ShapedLine> {
        if ch.is_ascii() {
            let b = ch as u8;
            if (0x20..=0x7E).contains(&b) {
                return self.lines.get((b - 0x20) as usize);
            }
        }
        match ch {
            '—' => self.lines.get(95),
            '·' => self.lines.get(96),
            _ => None,
        }
    }
}

// ---- The Readout element -------------------------------------------------------------------

/// Custom element that paints a fixed-buffer readout string using cached `ShapedLine`
/// glyphs, right-aligned inside its bounds, dropping slots that do not fit (UD12). Once the
/// glyph cache is warm, `request_layout`, `prepaint` and `paint` allocate nothing from our
/// code (UB5).
pub struct Readout {
    text: ReadoutText,
    cache: Rc<ReadoutCache>,
    color: Hsla,
}

/// Runs `body` inside the unit-test allocator's counting scope (see `widgets::text_field`'s
/// test allocator); a no-op outside tests. `phase` indexes the test-only per-phase counters
/// (0 render, 1 layout, 2 prepaint, 3 paint) used to localise a warm-path allocation.
fn readout_paint<T>(phase: usize, body: impl FnOnce() -> T) -> T {
    #[cfg(test)]
    {
        let before = crate::widgets::text_field::tests::alloc_count();
        let out = crate::widgets::text_field::tests::with_paint_scope(body);
        phase_stats::record(
            phase,
            crate::widgets::text_field::tests::alloc_count() - before,
        );
        out
    }
    #[cfg(not(test))]
    {
        let _ = phase;
        body()
    }
}

#[cfg(test)]
mod phase_stats {
    use std::cell::Cell;

    thread_local! {
        static PHASE_ALLOCS: [Cell<usize>; 4] =
            const { [Cell::new(0), Cell::new(0), Cell::new(0), Cell::new(0)] };
    }

    pub fn record(phase: usize, delta: usize) {
        PHASE_ALLOCS.with(|p| p[phase].set(p[phase].get() + delta));
    }

    pub fn get() -> [usize; 4] {
        PHASE_ALLOCS.with(|p| [p[0].get(), p[1].get(), p[2].get(), p[3].get()])
    }

    pub fn reset() {
        PHASE_ALLOCS.with(|p| {
            for c in p.iter() {
                c.set(0);
            }
        });
    }
}

/// What the last paint drew, for the UD12 tests. Recording allocates nothing.
#[cfg(test)]
mod painted {
    use super::FixedText;
    use std::cell::Cell;

    thread_local! {
        static LAST: Cell<Option<FixedText<192>>> = const { Cell::new(None) };
    }

    pub fn record(text: &str) {
        let mut copy = FixedText::<192>::new();
        copy.push_str(text);
        LAST.set(Some(copy));
    }

    pub fn last() -> String {
        LAST.get().expect("a readout painted").as_str().to_owned()
    }
}

impl Element for Readout {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        readout_paint(1, || {
            let mut style = Style::default();
            style.size.width = relative(1.).into();
            style.size.height = relative(1.).into();
            (window.request_layout(style, [], cx), ())
        })
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        readout_paint(2, || {})
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        readout_paint(3, || {
            window.paint_layer(|window| {
                let text = self.text.fitting(
                    self.cache.advance,
                    bounds.size.width - px(READOUT_RIGHT_INSET),
                );
                #[cfg(test)]
                painted::record(text);
                let total_width = self.cache.advance * text.chars().count() as f32;
                let mut x = bounds.right() - total_width - px(READOUT_RIGHT_INSET);
                let baseline_y = bounds.origin.y
                    + (bounds.size.height - self.cache.ascent - self.cache.descent) / 2.0
                    + self.cache.ascent;
                for ch in text.chars() {
                    if let Some(line) = self.cache.line_for(ch) {
                        for run in &line.runs {
                            for glyph in &run.glyphs {
                                let _ = window.paint_glyph(
                                    point(x, baseline_y) + glyph.position,
                                    run.font_id,
                                    glyph.id,
                                    self.cache.font_size,
                                    self.color,
                                );
                            }
                        }
                    }
                    x += self.cache.advance;
                }
            });
        })
    }
}

// ---- The Readouts view ---------------------------------------------------------------------

/// The `.cached()` sibling of `StatusBar` holding only the dynamic readouts (UD18, US3).
/// It is fed only by [`CanvasEvent::Status`]: a status update re-renders this view and
/// nothing else (D7, UINV2). It never reads the canvas while rendering.
pub struct Readouts {
    status: CanvasStatus,
    /// The active document's `(parts, nets)`, supplied by the workspace (U2.2); `None`
    /// renders the placeholder.
    counts: Option<(usize, usize)>,
    /// Active or completed transient simulation time in milliseconds (`UD18`, `S3.6`).
    sim_time_ms: Option<u64>,
    theme: &'static Theme,
    cache: Option<Rc<ReadoutCache>>,
    renders: u64,
    _subscription: Subscription,
}

impl Readouts {
    pub fn new(
        canvas: &Entity<SheetCanvas>,
        theme: &'static Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            status: canvas.read(cx).status(),
            counts: None,
            sim_time_ms: None,
            theme,
            cache: None,
            renders: 0,
            _subscription: Self::subscribe(canvas, cx),
        }
    }

    fn subscribe(canvas: &Entity<SheetCanvas>, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe(canvas, |this, _, event: &CanvasEvent, cx| match event {
            CanvasEvent::Status(status) => this.update_status(*status, cx),
        })
    }

    /// Follows the active tab (UD4, UD18): replaces the `CanvasEvent` subscription with one
    /// on `canvas` and adopts its current status. Called on a tab switch (U2.2 and later);
    /// `Workspace::with_sheet` routes its one canvas through here at build time.
    pub fn follow(&mut self, canvas: &Entity<SheetCanvas>, cx: &mut Context<Self>) {
        self._subscription = Self::subscribe(canvas, cx);
        self.update_status(canvas.read(cx).status(), cx);
    }

    /// Adopts a new status, notifying only when it changed (T1.5's rule).
    pub fn update_status(&mut self, status: CanvasStatus, cx: &mut Context<Self>) {
        if self.status != status {
            self.status = status;
            cx.notify();
        }
    }

    /// Sets the active document's `(parts, nets)` counts (UD18; supplied by the
    /// workspace from U2.2's document counts), notifying only when they changed.
    pub fn set_counts(&mut self, counts: (usize, usize), cx: &mut Context<Self>) {
        if self.counts != Some(counts) {
            self.counts = Some(counts);
            cx.notify();
        }
    }

    pub fn counts(&self) -> Option<(usize, usize)> {
        self.counts
    }

    /// Sets the active/completed transient simulation time in milliseconds (`UD18`, `S3.6`),
    /// notifying only when it changed. `None` displays `Tran: —`.
    pub fn set_sim_time_ms(&mut self, sim_time_ms: Option<u64>, cx: &mut Context<Self>) {
        if self.sim_time_ms != sim_time_ms {
            self.sim_time_ms = sim_time_ms;
            cx.notify();
        }
    }

    pub fn sim_time_ms(&self) -> Option<u64> {
        self.sim_time_ms
    }

    pub fn status(&self) -> CanvasStatus {
        self.status
    }

    /// Updates the theme and invalidates the glyph cache so the next render rebuilds in the new
    /// colour (leaving warm-frame allocations at zero during normal updates).
    pub fn set_theme(&mut self, theme: &'static Theme, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            self.cache = None;
            cx.notify();
        }
    }

    pub fn theme(&self) -> &'static Theme {
        self.theme
    }

    /// How many times this view has rendered (tests check D7/UINV2 with it).
    pub fn render_count(&self) -> u64 {
        self.renders
    }
}

impl Render for Readouts {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let color = theme::color(self.theme.text_secondary);
        if self.cache.is_none() {
            self.cache = Some(Rc::new(ReadoutCache::new(
                px(READOUT_FONT_SIZE),
                color,
                window,
            )));
        }
        let cache = self.cache.as_ref().expect("cache built above").clone();
        // Return the element directly (as the US3 prototype did): wrapping it in a `div`
        // would make GPUI box it inside the counting scope, and that box is GPUI's
        // allocation, not ours (UB5 gates our code only, Q5).
        readout_paint(0, || Readout {
            text: ReadoutText::new(&self.status, self.counts, self.sim_time_ms),
            cache,
            color,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::text_field::tests::{alloc_count, reset_alloc_count, visit_count};
    use gpui::{Bounds, TestAppContext, div, prelude::*};
    use omnia_canvas::Camera;
    use omnia_doc::GRID_NM;
    use omnia_theme::GRAPHITE;

    #[test]
    fn formats_readouts_in_ud18_order() {
        let status = CanvasStatus {
            cursor: None,
            grid: GRID_NM,
            zoom: 1.0,
        };
        // No counts supplied yet: the U1.8 placeholder.
        assert_eq!(
            format_readouts(&status, None).as_str(),
            "Tran: —     —     grid 2.54     zoom 100%     — parts · — nets"
        );
        // U2.2's counts, wired by the workspace: real numbers replace the placeholder.
        assert_eq!(
            format_readouts(&status, Some((2, 4))).as_str(),
            "Tran: —     —     grid 2.54     zoom 100%     2 parts · 4 nets"
        );
        let text = format_readouts(
            &CanvasStatus {
                cursor: Some(Pt {
                    x: 12_700_000,
                    y: -5_080_000,
                }),
                grid: GRID_NM >> 5,
                zoom: 2f32.powf(0.25),
            },
            None,
        );
        assert_eq!(
            text.as_str(),
            "Tran: —     12.70, -5.08 mm     grid 0.079375     zoom 119%     — parts · — nets"
        );
        assert_eq!(
            format_readouts_with_sim_time(&status, Some((2, 4)), Some(40)).as_str(),
            "Tran: 40 ms     —     grid 2.54     zoom 100%     2 parts · 4 nets"
        );
        assert_eq!(
            format_readouts_with_sim_time(&status, Some((2, 4)), Some(1_250)).as_str(),
            "Tran: 1.25 s     —     grid 2.54     zoom 100%     2 parts · 4 nets"
        );
    }

    /// Large coordinates and counts: 97 characters, more than the 600 px view holds.
    const LONG_STATUS: CanvasStatus = CanvasStatus {
        cursor: Some(Pt {
            x: -1_270_000_000,
            y: -1_270_000_000,
        }),
        grid: GRID_NM >> 5,
        zoom: 64.0,
    };
    const LONG_COUNTS: (usize, usize) = (100_000, 200_000);
    const LONG_ALL: &str = "Tran: —     -1270.00, -1270.00 mm     grid 0.079375     zoom 6400%     100000 parts · 200000 nets";
    const LONG_NO_COUNTS: &str =
        "Tran: —     -1270.00, -1270.00 mm     grid 0.079375     zoom 6400%";
    const LONG_NO_TIME: &str = "-1270.00, -1270.00 mm     grid 0.079375     zoom 6400%";

    /// UD12 at the boundaries: each form is kept down to exactly its own width, then the
    /// counts go, then the simulation time, and the cursor, grid and zoom always stay.
    #[test]
    fn ud12_readouts_drop_counts_then_simulation_time() {
        let text = ReadoutText::new(&LONG_STATUS, Some(LONG_COUNTS), None);
        assert_eq!(
            format_readouts(&LONG_STATUS, Some(LONG_COUNTS)).as_str(),
            LONG_ALL,
            "format_readouts keeps every slot"
        );
        // A whole-pixel advance keeps the boundaries exact.
        let advance = px(7.0);
        let room = |form: &str| advance * form.chars().count() as f32;
        for (form, narrower) in [
            (LONG_ALL, LONG_NO_COUNTS),
            (LONG_NO_COUNTS, LONG_NO_TIME),
            (LONG_NO_TIME, LONG_NO_TIME),
        ] {
            assert_eq!(text.fitting(advance, room(form)), form);
            assert_eq!(text.fitting(advance, room(form) - px(1.0)), narrower);
        }
        assert_eq!(text.fitting(advance, px(0.0)), LONG_NO_TIME);

        // The placeholder counts are a counts slot too.
        let status = CanvasStatus {
            cursor: None,
            grid: GRID_NM,
            zoom: 1.0,
        };
        let text = ReadoutText::new(&status, None, None);
        let all = "Tran: —     —     grid 2.54     zoom 100%     — parts · — nets";
        assert_eq!(
            text.fitting(advance, room(all) - px(1.0)),
            "Tran: —     —     grid 2.54     zoom 100%"
        );
    }

    /// The painted element chooses from its own width: all five slots of ordinary text at
    /// 600 px; the long text without counts there; without the simulation time when
    /// narrower.
    #[gpui::test]
    fn ud12_painted_readouts_follow_the_view_width(cx: &mut TestAppContext) {
        let (host, cx) = cx.add_window_view(Host::new);
        let readouts = cx.update(|_, cx| host.read(cx).readouts.clone());
        let at_width = |cx: &mut gpui::VisualTestContext, width: f32| {
            cx.simulate_resize(gpui::size(px(width), px(40.0)));
            cx.run_until_parked();
            painted::last()
        };
        let status = CanvasStatus {
            cursor: Some(Pt {
                x: 12_700_000,
                y: -5_080_000,
            }),
            grid: GRID_NM,
            zoom: 1.0,
        };
        cx.update(|_, cx| {
            readouts.update(cx, |this, cx| {
                this.update_status(status, cx);
                this.set_counts((2, 4), cx);
            })
        });
        assert_eq!(
            at_width(cx, READOUTS_WIDTH),
            "Tran: —     12.70, -5.08 mm     grid 2.54     zoom 100%     2 parts · 4 nets",
            "ordinary text keeps all five slots at 600 px"
        );

        cx.update(|_, cx| {
            readouts.update(cx, |this, cx| {
                this.update_status(LONG_STATUS, cx);
                this.set_counts(LONG_COUNTS, cx);
            })
        });
        assert_eq!(at_width(cx, READOUTS_WIDTH), LONG_NO_COUNTS);
        let advance = cx.update(|_, cx| {
            let cache = readouts.read(cx).cache.as_ref().expect("warm").clone();
            f32::from(cache.advance)
        });
        // Half a character past each form's width, to stay clear of rounding.
        let width_for = |form: &str| {
            (advance * (form.chars().count() as f32 + 0.5) + READOUT_RIGHT_INSET).ceil()
        };
        assert_eq!(at_width(cx, width_for(LONG_ALL)), LONG_ALL);
        assert_eq!(at_width(cx, width_for(LONG_NO_COUNTS)), LONG_NO_COUNTS);
        assert_eq!(at_width(cx, width_for(LONG_NO_TIME)), LONG_NO_TIME);
    }

    struct Host {
        readouts: Entity<Readouts>,
    }

    impl Host {
        fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
            let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
            let canvas = cx.new(|cx| SheetCanvas::new(camera, &GRAPHITE, cx));
            let readouts = cx.new(|cx| Readouts::new(&canvas, &GRAPHITE, cx));
            Self { readouts }
        }
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.readouts.clone())
        }
    }

    /// UD18: `follow` replaces the subscription and adopts the new canvas's status.
    #[gpui::test]
    fn follow_adopts_the_new_canvas_status(cx: &mut TestAppContext) {
        let (host, cx) = cx.add_window_view(Host::new);
        let readouts = cx.update(|_, cx| host.read(cx).readouts.clone());
        let other = cx.update(|_, cx| {
            let camera = Camera::new(Pt::ZERO, 2.0, Bounds::default());
            cx.new(|cx| SheetCanvas::new(camera, &GRAPHITE, cx))
        });
        cx.update(|_, cx| readouts.update(cx, |this, cx| this.follow(&other, cx)));
        cx.update(|_, cx| {
            assert_eq!(readouts.read(cx).status().zoom, 2.0);
        });
    }

    /// UB5 / U1.8 done-when: once the glyph cache is warm, one readout update (subscribe ->
    /// render -> layout -> prepaint -> paint) allocates nothing from our code.
    #[gpui::test]
    fn ub5_warm_readout_update_allocates_nothing(cx: &mut TestAppContext) {
        let (host, cx) = cx.add_window_view(Host::new);
        let readouts = cx.update(|_, cx| host.read(cx).readouts.clone());
        // Warm: build the glyph cache and settle GPUI's layout/paint buffers.
        for i in 0..3 {
            cx.update(|_, cx| {
                readouts.update(cx, |this, cx| {
                    this.update_status(
                        CanvasStatus {
                            cursor: Some(Pt {
                                x: i * 1_000_000,
                                y: 0,
                            }),
                            grid: GRID_NM,
                            zoom: 1.0,
                        },
                        cx,
                    )
                })
            });
            cx.run_until_parked();
        }
        // Exercise the allocator itself so zero is meaningful (mirrors the U3.1 test).
        reset_alloc_count();
        crate::widgets::text_field::tests::with_paint_scope(|| {
            let _ = std::hint::black_box(Box::new(1));
        });
        assert_eq!(alloc_count(), 1, "the counting allocator records");

        reset_alloc_count();
        phase_stats::reset();
        let visits_before = visit_count();
        cx.update(|_, cx| {
            readouts.update(cx, |this, cx| {
                this.update_status(
                    CanvasStatus {
                        cursor: Some(Pt {
                            x: 42_000_000,
                            y: -5_080_000,
                        }),
                        grid: GRID_NM >> 1,
                        zoom: 2.0,
                    },
                    cx,
                )
            })
        });
        cx.run_until_parked();
        assert!(
            visit_count() >= visits_before + 4,
            "the warm draw entered the readout's render/layout/prepaint/paint (one visit each)"
        );
        assert_eq!(
            phase_stats::get(),
            [0, 0, 0, 0],
            "UB5: per-phase [render, layout, prepaint, paint] allocations"
        );
        assert_eq!(
            alloc_count(),
            0,
            "UB5: a warm readout update allocated from our code"
        );
        let _ = &readouts;
    }

    /// UB5 while slots are dropped (UD12): choosing the slice allocates nothing either.
    #[gpui::test]
    fn ub5_warm_update_with_dropped_slots_allocates_nothing(cx: &mut TestAppContext) {
        let (host, cx) = cx.add_window_view(Host::new);
        let readouts = cx.update(|_, cx| host.read(cx).readouts.clone());
        cx.simulate_resize(gpui::size(px(READOUTS_WIDTH), px(40.0)));
        let update = |cx: &mut gpui::VisualTestContext, zoom: f32| {
            cx.update(|_, cx| {
                readouts.update(cx, |this, cx| {
                    this.set_counts(LONG_COUNTS, cx);
                    this.update_status(
                        CanvasStatus {
                            zoom,
                            ..LONG_STATUS
                        },
                        cx,
                    )
                })
            });
            cx.run_until_parked();
        };
        for zoom in [64.0, 32.0, 64.0] {
            update(cx, zoom);
        }
        reset_alloc_count();
        phase_stats::reset();
        update(cx, 16.0);
        assert_eq!(
            painted::last(),
            "Tran: —     -1270.00, -1270.00 mm     grid 0.079375     zoom 1600%",
            "the measured frame painted, without the counts"
        );
        assert_eq!(
            phase_stats::get(),
            [0, 0, 0, 0],
            "UB5: per-phase allocations"
        );
        assert_eq!(alloc_count(), 0, "UB5: allocations from our code");
    }

    #[gpui::test]
    fn ub5_warm_sim_time_update_allocates_nothing(cx: &mut TestAppContext) {
        let (host, cx) = cx.add_window_view(Host::new);
        let readouts = cx.update(|_, cx| host.read(cx).readouts.clone());
        cx.update(|_, cx| {
            readouts.update(cx, |this, cx| {
                this.set_counts((14, 8), cx);
                this.set_sim_time_ms(Some(30), cx);
            });
        });
        cx.run_until_parked();

        reset_alloc_count();
        phase_stats::reset();
        let visits_before = visit_count();
        cx.update(|_, cx| {
            readouts.update(cx, |this, cx| {
                this.set_sim_time_ms(Some(40), cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(
            painted::last(),
            "Tran: 40 ms     —     grid 2.54     zoom 100%     14 parts · 8 nets"
        );
        assert!(visit_count() >= visits_before + 4);
        assert_eq!(phase_stats::get(), [0, 0, 0, 0]);
        assert_eq!(alloc_count(), 0, "UB5: sim time update must not allocate");
    }
}
