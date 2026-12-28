//! The Toolbox's Visibility pane: which sheet layers are drawn (UD22, UK15, UQ23, UQ24).
//!
//! Five layers the sheet can back, in the study's groups: Schematic (Designators, Values, Net
//! names, Pin numbers) and Canvas (Grid). ERC marks, Probes and Notes join when those features
//! draw on the sheet (UQ24); until then their rows are omitted. Each layer is a
//! `Role::CheckBox` and a UINV12 stop, under the "N of 5 layers visible" count and a Restore
//! all button.
//!
//! The values are user-level `prefs.ron` preferences ([`VisibilityPrefsFile`]), never document
//! data (UINV16). The pane only asks: a toggle emits [`VisibilityEvent::Set`] with the next
//! value and the workspace writes the `Prefs` global, saves it and hands the new
//! `LayerVisibility` to every `SheetCanvas` (canvas-plan D5). The pane shows its own request at
//! once and is told the stored value after every preference change, so it never disagrees with
//! `prefs.ron`.
//!
//! Pointer activation uses the chrome button path (`activation`): no GPUI focus move and no
//! mouse-down refresh (UG15, UG16, UQ14), so hovering or pressing a row paints the sheet 0
//! times; only the toggle's own change repaints the shown sheet, once.

use super::reveal::Reveal;
use crate::{
    fonts,
    persist::{Prefs, VisibilityPrefsFile},
    theme::{self, ThemeObserver},
    widgets::{
        button::{ClickHandler, activation},
        icon::Icon,
    },
};
use gpui::{
    AnyElement, App, Context, ElementId, EventEmitter, FocusHandle, FontWeight, IntoElement,
    Render, Role, SharedString, Toggled, Window, div, prelude::*, px,
};
use omnia_theme::Theme;
use std::rc::Rc;

/// Layer row height (UK15).
pub const ROW_HEIGHT: f32 = 28.0;
/// Space between the groups (UK15).
pub const GROUP_GAP: f32 = 10.0;
/// Checkbox box size and corner radius (UK15).
pub const BOX_SIZE: f32 = 14.0;
pub const BOX_RADIUS: f32 = 4.0;
/// The check glyph inside an on box (UK15).
const CHECK_SIZE: f32 = 10.0;
/// Restore all icon size (UK15).
const RESTORE_ICON: f32 = 14.0;
/// Restore all button hit size.
const RESTORE_SIZE: f32 = 24.0;

/// A layer the sheet can hide (UD22).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Layer {
    Designators,
    Values,
    NetNames,
    PinNumbers,
    Grid,
}

impl Layer {
    /// Every layer in display order.
    pub const ALL: [Self; 5] = [
        Self::Designators,
        Self::Values,
        Self::NetNames,
        Self::PinNumbers,
        Self::Grid,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Designators => "Designators",
            Self::Values => "Values",
            Self::NetNames => "Net names",
            Self::PinNumbers => "Pin numbers",
            Self::Grid => "Grid",
        }
    }

    /// The `debug_selector` and element id (UD22 Selectors).
    pub const fn selector(self) -> &'static str {
        match self {
            Self::Designators => "visibility-layer-designators",
            Self::Values => "visibility-layer-values",
            Self::NetNames => "visibility-layer-net-names",
            Self::PinNumbers => "visibility-layer-pin-numbers",
            Self::Grid => "visibility-layer-grid",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }

    /// Whether this layer is shown in `layers`.
    pub fn is_on(self, layers: &VisibilityPrefsFile) -> bool {
        match self {
            Self::Designators => layers.designators,
            Self::Values => layers.values,
            Self::NetNames => layers.net_names,
            Self::PinNumbers => layers.pin_numbers,
            Self::Grid => layers.grid,
        }
    }

    /// `layers` with this layer set to `on`.
    pub fn with(self, mut layers: VisibilityPrefsFile, on: bool) -> VisibilityPrefsFile {
        match self {
            Self::Designators => layers.designators = on,
            Self::Values => layers.values = on,
            Self::NetNames => layers.net_names = on,
            Self::PinNumbers => layers.pin_numbers = on,
            Self::Grid => layers.grid = on,
        }
        layers
    }
}

/// The groups drawn, in order (UD22).
const GROUPS: [(&str, &[Layer]); 2] = [
    (
        "SCHEMATIC",
        &[
            Layer::Designators,
            Layer::Values,
            Layer::NetNames,
            Layer::PinNumbers,
        ],
    ),
    ("CANVAS", &[Layer::Grid]),
];

/// What the Visibility pane tells the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisibilityEvent {
    /// The user asked for these layer flags (a toggle or Restore all).
    Set(VisibilityPrefsFile),
}

/// The Visibility pane view (UD22).
pub struct VisibilityPane {
    layers: VisibilityPrefsFile,
    layer_focus: [FocusHandle; 5],
    restore_focus: FocusHandle,
    reveal: Reveal<FocusHandle>,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl EventEmitter<VisibilityEvent> for VisibilityPane {}

impl VisibilityPane {
    /// A pane showing the layers in the `Prefs` global (every layer on without one).
    pub fn new(cx: &mut Context<Self>) -> Self {
        // Restore all comes first on screen, so first in the pane's tab order.
        let restore_focus = cx.focus_handle().tab_index(1).tab_stop(true);
        let layer_focus = Layer::ALL.map(|layer| {
            cx.focus_handle()
                .tab_index(layer.index() as isize + 2)
                .tab_stop(true)
        });
        Self {
            layers: cx
                .try_global::<Prefs>()
                .map(|prefs| prefs.visibility)
                .unwrap_or_default(),
            layer_focus,
            restore_focus,
            reveal: Reveal::new(),
            renders: 0,
            theme_observer: ThemeObserver::default(),
        }
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// The layer flags shown.
    pub fn layers(&self) -> VisibilityPrefsFile {
        self.layers
    }

    /// The focus handle of `layer`'s checkbox (a UINV12 stop).
    pub fn layer_focus(&self, layer: Layer) -> &FocusHandle {
        &self.layer_focus[layer.index()]
    }

    /// The focus handle of the Restore all button (a UINV12 stop).
    pub fn restore_focus(&self) -> &FocusHandle {
        &self.restore_focus
    }

    /// Whether GPUI focus is on a checkbox or Restore all.
    pub fn holds_focus(&self, window: &Window, _cx: &App) -> bool {
        self.restore_focus.is_focused(window)
            || self
                .layer_focus
                .iter()
                .any(|focus| focus.is_focused(window))
    }

    /// Shows the stored layer flags; repaints only if they changed.
    pub fn set_layers(&mut self, layers: VisibilityPrefsFile, cx: &mut Context<Self>) {
        if self.layers != layers {
            self.layers = layers;
            cx.notify();
        }
    }

    /// Turns `layer` on or off.
    pub fn toggle(&mut self, layer: Layer, cx: &mut Context<Self>) {
        let next = layer.with(self.layers, !layer.is_on(&self.layers));
        self.request(next, cx);
    }

    /// Sets every layer on (Restore all); does nothing when every layer is already on.
    pub fn restore_all(&mut self, cx: &mut Context<Self>) {
        self.request(VisibilityPrefsFile::ALL, cx);
    }

    fn request(&mut self, next: VisibilityPrefsFile, cx: &mut Context<Self>) {
        if self.layers == next {
            return;
        }
        self.layers = next;
        cx.emit(VisibilityEvent::Set(next));
        cx.notify();
    }

    fn render_header(
        &self,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = cx.entity().downgrade();
        let handler: ClickHandler = Rc::new(move |_, _, cx| {
            let _ = pane.update(cx, |pane, cx| pane.restore_all(cx));
        });
        let id: ElementId = "visibility-restore-all".into();
        let button = div()
            .id(id.clone())
            .debug_selector(|| "visibility-restore-all".to_owned())
            .track_focus(&self.restore_focus)
            .role(Role::Button)
            .aria_label("Restore all")
            .flex_none()
            .size(px(RESTORE_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .border_2()
            .border_color(gpui::transparent_black())
            .focus_visible(|style| style.border_color(theme::color(active.focus_ring)))
            .cursor_pointer()
            .child(
                Icon::new("rotate-clockwise")
                    .size(px(RESTORE_ICON))
                    .color(active.text_primary),
            );
        let button = activation(button, &id, Some(handler), window, cx);
        let count = self.layers.visible_count();
        div()
            .flex_none()
            .h(px(RESTORE_SIZE))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("visibility-count")
                    .debug_selector(|| "visibility-count".to_owned())
                    .font_family(fonts::MONO)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(10.5))
                    // UQ1/UD20: `text/secondary` on `bg/panel` keeps 4.5:1 in both themes.
                    .text_color(theme::color(active.text_secondary))
                    .child(format!("{count} of {} layers visible", Layer::ALL.len())),
            )
            .child(button)
            .into_any_element()
    }

    /// `row`, scrolled into view when `control` takes focus.
    fn revealed_on_focus(
        &self,
        row: AnyElement,
        control: &FocusHandle,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let control = control.clone();
        self.reveal.row(row, cx.entity_id(), move |window| {
            control.is_focused(window).then(|| control.clone())
        })
    }

    fn render_layer(
        &self,
        layer: Layer,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on = layer.is_on(&self.layers);
        let selector = layer.selector();
        let pane = cx.entity().downgrade();
        let handler: ClickHandler = Rc::new(move |_, _, cx| {
            let _ = pane.update(cx, |pane, cx| pane.toggle(layer, cx));
        });
        let checkbox = div()
            .flex_none()
            .size(px(BOX_SIZE))
            .rounded(px(BOX_RADIUS))
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .when(on, |bx| {
                bx.bg(theme::color(active.text_primary))
                    .border_color(theme::color(active.text_primary))
                    .child(
                        Icon::new("check")
                            .size(px(CHECK_SIZE))
                            .color(active.button_on_primary),
                    )
            })
            .when(!on, |bx| {
                bx.bg(theme::color(active.bg_inset))
                    .border_color(theme::color(active.rule))
            });
        let row = div()
            .id(selector)
            .debug_selector(move || selector.to_owned())
            .track_focus(&self.layer_focus[layer.index()])
            .role(Role::CheckBox)
            .aria_label(SharedString::from(layer.label()))
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .flex_none()
            .h(px(ROW_HEIGHT))
            .px(px(4.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .rounded(px(6.0))
            // The focus ring replaces this transparent border when the row has keyboard focus
            // (UD20).
            .border_2()
            .border_color(gpui::transparent_black())
            .focus_visible(|style| style.border_color(theme::color(active.focus_ring)))
            .hover(|style| style.bg(theme::color(active.bg_raised)))
            .cursor_pointer()
            .child(checkbox)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(12.5))
                    // UQ1: `text/secondary` for an off layer keeps 4.5:1 on `bg/panel` and on
                    // the hovered `bg/raised` row in both themes (tested).
                    .text_color(theme::color(if on {
                        active.text_primary
                    } else {
                        active.text_secondary
                    }))
                    .child(layer.label()),
            );
        activation(row, &selector.into(), Some(handler), window, cx).into_any_element()
    }
}

impl Render for VisibilityPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        if !self.holds_focus(window, cx) {
            self.reveal.reset();
        }
        let header = self.render_header(active, window, cx);
        let header = self.revealed_on_focus(header, &self.restore_focus, cx);
        let mut groups = Vec::new();
        for (n, (heading, layers)) in GROUPS.iter().enumerate() {
            let mut rows = Vec::new();
            for layer in *layers {
                let row = self.render_layer(*layer, active, window, cx);
                rows.push(self.revealed_on_focus(row, self.layer_focus(*layer), cx));
            }
            groups.push(
                div()
                    .id(ElementId::Name(format!("visibility-group-{n}").into()))
                    .role(Role::Group)
                    .aria_label(SharedString::from(*heading))
                    .flex_none()
                    .mt(px(if n == 0 { 12.0 } else { GROUP_GAP }))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .h(px(20.0))
                            .flex()
                            .items_center()
                            .px(px(4.0))
                            .font_family(fonts::MONO)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(10.0))
                            // UQ1: the study's `text/muted` takes `text/secondary`.
                            .text_color(theme::color(active.text_secondary))
                            .child(*heading),
                    )
                    .children(rows),
            );
        }
        // The pane scrolls in a short dock, and the focused control stays in view.
        div().size_full().flex().flex_col().child(
            self.reveal
                .area("visibility-scroll")
                .child(header)
                .children(groups),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UQ1/UD20: every text pair the pane draws keeps 4.5:1 in both themes, including the off
    /// label on the hovered row.
    #[test]
    fn uk15_visibility_text_pairs_meet_contrast_in_both_themes() {
        use crate::theme::contrast_ratio;
        for (name, t) in [
            ("Graphite", &omnia_theme::GRAPHITE),
            ("Gray", &omnia_theme::GRAY),
        ] {
            for (pair, fg, bg) in [
                ("count on panel", t.text_secondary, t.bg_panel),
                ("heading on panel", t.text_secondary, t.bg_panel),
                ("on label on panel", t.text_primary, t.bg_panel),
                ("off label on panel", t.text_secondary, t.bg_panel),
                ("on label on hovered row", t.text_primary, t.bg_raised),
                ("off label on hovered row", t.text_secondary, t.bg_raised),
                ("check on box", t.button_on_primary, t.text_primary),
            ] {
                let ratio = contrast_ratio(fg, bg);
                assert!(ratio >= 4.5, "{name} {pair}: {ratio:.2}");
            }
        }
    }

    #[test]
    fn ud22_layers_map_to_the_prefs_block_and_selectors() {
        let mut layers = VisibilityPrefsFile::ALL;
        for layer in Layer::ALL {
            assert!(layer.is_on(&layers));
            layers = layer.with(layers, false);
            assert!(!layer.is_on(&layers));
        }
        assert_eq!(layers.visible_count(), 0);
        let selectors: Vec<_> = Layer::ALL.iter().map(|layer| layer.selector()).collect();
        assert_eq!(
            selectors,
            [
                "visibility-layer-designators",
                "visibility-layer-values",
                "visibility-layer-net-names",
                "visibility-layer-pin-numbers",
                "visibility-layer-grid"
            ]
        );
    }
}

/// GPUI integration tests: the Visibility pane inside a real workspace and shell (UD22, UINV16,
/// headless).
#[cfg(test)]
mod workspace_tests {
    use super::*;
    use crate::{
        panels::toolbox::ToolboxTab,
        shell::test_support::*,
        workspace::{PrefsPath, Workspace},
    };
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use omnia_canvas::LayerVisibility;
    use omnia_doc::Doc;
    use std::path::PathBuf;

    struct Fx {
        workspace: Entity<Workspace>,
        pane: Entity<VisibilityPane>,
        prefs_path: PathBuf,
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            if let Some(dir) = self.prefs_path.parent() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    /// Two designs open (the second active), a `prefs.ron` path in a fresh directory and the
    /// default `Prefs` global.
    fn fixture(tag: &str, h: &H, cx: &mut VisualTestContext) -> Fx {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("omnia_u7_2_{tag}_{}_{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs_path = dir.join("prefs.ron");
        cx.update(|_, cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(Prefs::default());
        });
        let workspace = h.workspace.clone();
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let doc = cx.new(|_| Doc::new());
                ws.open_doc(
                    doc,
                    Some(PathBuf::from("/omnia-u72/second.omnia")),
                    "second".into(),
                    window,
                    cx,
                );
            })
        });
        cx.run_until_parked();
        let pane = cx.update(|_, cx| {
            workspace
                .read(cx)
                .toolbox()
                .unwrap()
                .read(cx)
                .visibility_pane()
                .clone()
        });
        Fx {
            workspace,
            pane,
            prefs_path,
        }
    }

    /// Opens the Toolbox on Visibility, ending in mouse modality with focus on the sheet.
    fn open_visibility(h: &H, cx: &mut VisualTestContext) {
        to_keyboard(h, cx);
        keys(cx, "ctrl-1");
        to_mouse(h, cx);
        click_on(cx, "toolbox-tab-visibility");
        assert!(
            cx.debug_bounds("visibility-count").is_some(),
            "Visibility is drawn"
        );
    }

    fn stored(cx: &mut VisualTestContext) -> VisibilityPrefsFile {
        cx.update(|_, cx| cx.global::<Prefs>().visibility)
    }

    /// `SheetView` paints of every open document, in tab order.
    fn sheet_paints(fx: &Fx, cx: &mut VisualTestContext) -> Vec<u64> {
        cx.update(|_, cx| {
            fx.workspace
                .read(cx)
                .documents()
                .iter()
                .map(|document| {
                    let canvas = document.read(cx).canvas().clone();
                    canvas
                        .read(cx)
                        .overlay()
                        .unwrap()
                        .read(cx)
                        .sheet_paint_count(cx)
                })
                .collect()
        })
    }

    fn canvas_layers(fx: &Fx, cx: &mut VisualTestContext) -> Vec<LayerVisibility> {
        cx.update(|_, cx| {
            fx.workspace
                .read(cx)
                .documents()
                .iter()
                .map(|document| document.read(cx).canvas().read(cx).layer_visibility())
                .collect()
        })
    }

    /// Per-document state, the autosave timer and the simulation versions.
    type Untouched = (Vec<(u64, u64, bool)>, bool, (u64, u64, u64, bool));

    /// Everything UINV16 says a layer change must not touch: per document `(revision, history
    /// cursor, modified)`, the autosave timer, and the simulation's result and ERC versions.
    fn untouched(fx: &Fx, cx: &mut VisualTestContext) -> Untouched {
        cx.update(|_, cx| {
            let ws = fx.workspace.read(cx);
            let docs = ws
                .documents()
                .iter()
                .map(|document| {
                    let document = document.read(cx);
                    let doc = document.doc().read(cx);
                    (
                        doc.revision(),
                        doc.history_cursor(),
                        document.is_modified(cx),
                    )
                })
                .collect();
            let sim = ws.sim_controller().unwrap().read(cx);
            (
                docs,
                ws.has_active_autosave_timer(),
                (
                    sim.result_version(),
                    sim.erc_version(),
                    sim.run_gen(),
                    sim.last_result().is_some(),
                ),
            )
        })
    }

    /// Whether GPUI focus is on the active design's sheet (`H` holds the first design's).
    fn sheet_focused(fx: &Fx, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            fx.workspace
                .read(cx)
                .canvas()
                .unwrap()
                .read(cx)
                .focus_handle()
                .is_focused(window)
        })
    }

    /// UTC-layer-visibility (UD22, UQ23, UINV10, UINV16): each layer off in turn, then Restore
    /// all, on two open designs. Each change paints the active sheet once and the other 0
    /// times, reaches both canvases, writes `prefs.ron`, and changes nothing a document, the
    /// autosave timer or the simulation holds. The other design shows the same layers.
    #[gpui::test]
    fn utc_layer_visibility(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture("utc", &h, cx);
        open_visibility(&h, cx);
        let before_all = untouched(&fx, cx);
        assert_eq!(stored(cx), VisibilityPrefsFile::ALL);
        assert_eq!(canvas_layers(&fx, cx), vec![LayerVisibility::ALL; 2]);
        assert!(
            cx.update(|_, cx| fx.pane.read(cx).layers()) == VisibilityPrefsFile::ALL,
            "every layer starts on"
        );
        for selector in ["visibility-restore-all", "visibility-count"] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector} is drawn");
        }

        let mut expected = VisibilityPrefsFile::ALL;
        for (n, layer) in Layer::ALL.into_iter().enumerate() {
            assert!(cx.debug_bounds(layer.selector()).is_some());
            let paints = sheet_paints(&fx, cx);
            click_on(cx, layer.selector());
            expected = layer.with(expected, false);
            assert_eq!(stored(cx), expected, "{layer:?} off");
            assert_eq!(
                canvas_layers(&fx, cx),
                vec![expected.layers(); 2],
                "every canvas gets the flags"
            );
            let delta: Vec<u64> = sheet_paints(&fx, cx)
                .iter()
                .zip(&paints)
                .map(|(after, before)| after - before)
                .collect();
            assert_eq!(
                delta,
                [0, 1],
                "{layer:?}: the shown sheet paints once, the other 0"
            );
            assert_eq!(expected.visible_count(), 4 - n);
            assert_eq!(untouched(&fx, cx), before_all, "UINV16 after {layer:?}");
        }
        assert_eq!(expected.visible_count(), 0);

        // Restore all.
        let paints = sheet_paints(&fx, cx);
        click_on(cx, "visibility-restore-all");
        assert_eq!(stored(cx), VisibilityPrefsFile::ALL);
        assert_eq!(canvas_layers(&fx, cx), vec![LayerVisibility::ALL; 2]);
        let delta: Vec<u64> = sheet_paints(&fx, cx)
            .iter()
            .zip(&paints)
            .map(|(after, before)| after - before)
            .collect();
        assert_eq!(delta, [0, 1], "Restore all paints the shown sheet once");
        assert_eq!(untouched(&fx, cx), before_all, "UINV16 after Restore all");
        // Restore all with every layer on changes and paints nothing.
        let paints = sheet_paints(&fx, cx);
        click_on(cx, "visibility-restore-all");
        assert_eq!(sheet_paints(&fx, cx), paints);

        // The file holds the flags; the other design shows the same layers when activated.
        click_on(cx, Layer::Grid.selector());
        click_on(cx, Layer::Values.selector());
        let expected = VisibilityPrefsFile {
            values: false,
            grid: false,
            ..VisibilityPrefsFile::ALL
        };
        assert_eq!(Prefs::load(&fx.prefs_path).unwrap().visibility, expected);
        click_on(cx, "tab-0");
        assert_eq!(
            cx.update(|_, cx| fx.workspace.read(cx).active_index()),
            Some(0)
        );
        assert_eq!(canvas_layers(&fx, cx), vec![expected.layers(); 2]);
        assert_eq!(cx.update(|_, cx| fx.pane.read(cx).layers()), expected);
    }

    /// UD22: the pane draws the count, the groups, and each row as a `Role::CheckBox`; the count
    /// follows the stored layers, including a change made outside the pane (a `prefs.ron`
    /// preference change reaches the pane without a toggle).
    #[gpui::test]
    fn ud22_visibility_count_and_stored_changes_reach_the_pane(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture("count", &h, cx);
        open_visibility(&h, cx);
        let drawn = |cx: &mut VisualTestContext| {
            Layer::ALL
                .iter()
                .map(|layer| cx.debug_bounds(layer.selector()).is_some())
                .collect::<Vec<_>>()
        };
        assert_eq!(drawn(cx), [true; 5]);
        // UK15: rows are 28 high.
        for layer in Layer::ALL {
            assert_eq!(rect(bounds(cx, layer.selector())).3, ROW_HEIGHT);
        }
        let paints = sheet_paints(&fx, cx);
        cx.update(|_, cx| {
            let mut next = cx.global::<Prefs>().clone();
            next.visibility.net_names = false;
            next.visibility.pin_numbers = false;
            cx.set_global(next);
        });
        cx.run_until_parked();
        let expected = VisibilityPrefsFile {
            net_names: false,
            pin_numbers: false,
            ..VisibilityPrefsFile::ALL
        };
        assert_eq!(cx.update(|_, cx| fx.pane.read(cx).layers()), expected);
        assert_eq!(expected.visible_count(), 3);
        assert_eq!(canvas_layers(&fx, cx), vec![expected.layers(); 2]);
        let after = sheet_paints(&fx, cx);
        assert_eq!(after[0] - paints[0], 0);
        // An unrelated preference change repaints no sheet and not the pane.
        let renders = cx.update(|_, cx| fx.pane.read(cx).render_count());
        let paints = sheet_paints(&fx, cx);
        cx.update(|_, cx| {
            let mut next = cx.global::<Prefs>().clone();
            next.simulator.itl1 = 150;
            cx.set_global(next);
        });
        cx.run_until_parked();
        assert_eq!(sheet_paints(&fx, cx), paints);
        assert_eq!(cx.update(|_, cx| fx.pane.read(cx).render_count()), renders);
    }

    /// UD22, UG15, UQ14: hovering the rows and Restore all paints the sheet 0 times, a keyboard
    /// move between stops costs at most one sheet refresh, Space and Enter toggle the focused
    /// row without moving focus, and a hidden pane renders 0 times (UINV15).
    #[gpui::test]
    fn ud22_visibility_pointer_and_keyboard_costs(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture("costs", &h, cx);
        open_visibility(&h, cx);
        let before_all = untouched(&fx, cx);

        // Put focus on the sheet first, as a user working on it has it.
        let canvas_focus = cx.update(|_, cx| {
            fx.workspace
                .read(cx)
                .canvas()
                .unwrap()
                .read(cx)
                .focus_handle()
                .clone()
        });
        cx.update(|window, cx| window.focus(&canvas_focus, cx));
        cx.run_until_parked();
        assert!(sheet_focused(&fx, cx));
        let before = sheet_paints(&fx, cx);
        for layer in Layer::ALL {
            move_to(cx, layer.selector());
        }
        move_to(cx, "visibility-restore-all");
        move_to(cx, "visibility-count");
        assert_eq!(sheet_paints(&fx, cx), before, "checkbox hover paints 0");
        assert!(
            sheet_focused(&fx, cx),
            "a pointer press and hover move no focus"
        );

        // A pointer toggle moves no focus either.
        click_on(cx, Layer::Designators.selector());
        assert!(sheet_focused(&fx, cx));
        click_on(cx, Layer::Designators.selector());

        // Keyboard: from the close button, Tab walks Restore all and the five checkboxes, then
        // the first bottom tab (UD24); each move costs at most one sheet paint.
        to_keyboard(&h, cx);
        let toolbox = cx.update(|_, cx| fx.workspace.read(cx).toolbox().unwrap().clone());
        let (close, first_tab) = cx.update(|_, cx| {
            let toolbox = toolbox.read(cx);
            (
                toolbox.close_focus().clone(),
                toolbox.tab_focus(ToolboxTab::Hierarchy).clone(),
            )
        });
        cx.update(|window, cx| window.focus(&close, cx));
        cx.run_until_parked();
        let paints = sheet_paints(&fx, cx);
        let mut stops = vec![cx.update(|_, cx| fx.pane.read(cx).restore_focus().clone())];
        for layer in Layer::ALL {
            stops.push(cx.update(|_, cx| fx.pane.read(cx).layer_focus(layer).clone()));
        }
        for (n, stop) in stops.iter().enumerate() {
            keys(cx, "tab");
            assert!(
                cx.update(|window, _| stop.is_focused(window)),
                "Tab stop {n}"
            );
        }
        keys(cx, "tab");
        assert!(
            cx.update(|window, _| first_tab.is_focused(window)),
            "the tabs follow the last checkbox"
        );
        let moved = sheet_paints(&fx, cx)[1] - paints[1];
        assert!(moved <= 7, "{moved} sheet paints for 7 focus moves");
        keys(cx, "shift-tab");
        assert!(cx.update(|window, _| stops[5].is_focused(window)));

        // Space and Enter toggle the focused checkbox and keep focus on it.
        keys(cx, "space");
        assert!(!stored(cx).grid);
        assert!(cx.update(|window, _| stops[5].is_focused(window)));
        keys(cx, "enter");
        assert!(stored(cx).grid);
        keys(cx, "shift-tab");
        keys(cx, "space");
        assert!(!stored(cx).pin_numbers);
        // Enter on Restore all.
        cx.update(|window, cx| window.focus(&stops[0], cx));
        cx.run_until_parked();
        keys(cx, "enter");
        assert_eq!(stored(cx), VisibilityPrefsFile::ALL);
        assert!(cx.update(|window, _| stops[0].is_focused(window)));
        assert_eq!(untouched(&fx, cx), before_all, "UINV16");

        // Hidden: Hierarchy unmounts the pane; no render, no stop (UINV15).
        click_on(cx, "toolbox-tab-hierarchy");
        let renders = cx.update(|_, cx| fx.pane.read(cx).render_count());
        cx.update(|_, cx| {
            let mut next = cx.global::<Prefs>().clone();
            next.visibility.grid = false;
            cx.set_global(next);
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| fx.pane.read(cx).render_count()), renders);
        assert!(cx.debug_bounds("visibility-count").is_none());
        click_on(cx, "toolbox-tab-visibility");
        assert!(!cx.update(|_, cx| fx.pane.read(cx).layers().grid));
    }

    /// UD22 Hidden focus: switching tabs while a checkbox has focus moves focus to the tab.
    #[gpui::test]
    fn ud22_visibility_hidden_focus_moves_to_the_tab(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture("hidden", &h, cx);
        open_visibility(&h, cx);
        to_keyboard(&h, cx);
        let stop = cx.update(|_, cx| fx.pane.read(cx).layer_focus(Layer::Values).clone());
        cx.update(|window, cx| window.focus(&stop, cx));
        cx.run_until_parked();
        let toolbox = cx.update(|_, cx| fx.workspace.read(cx).toolbox().unwrap().clone());
        cx.update(|window, cx| {
            toolbox.update(cx, |toolbox, cx| {
                toolbox.set_tab(ToolboxTab::Project, Some(window), cx)
            })
        });
        cx.run_until_parked();
        let tab = cx.update(|_, cx| toolbox.read(cx).tab_focus(ToolboxTab::Project).clone());
        assert!(cx.update(|window, _| tab.is_focused(window)));
    }

    /// UTC-layer-visibility in both themes: the same rows and selectors are drawn under Gray and
    /// Graphite, and a toggle still works after a theme change.
    #[gpui::test]
    fn ud22_visibility_draws_in_both_themes(cx: &mut TestAppContext) {
        use crate::theme::{ThemeChoice, set_choice};
        let (h, cx) = open(cx);
        let fx = fixture("themes", &h, cx);
        open_visibility(&h, cx);
        for choice in [ThemeChoice::Gray, ThemeChoice::Graphite] {
            cx.update(|_, cx| set_choice(choice, cx));
            cx.run_until_parked();
            for selector in [
                "visibility-count",
                "visibility-restore-all",
                "visibility-layer-designators",
                "visibility-layer-values",
                "visibility-layer-net-names",
                "visibility-layer-pin-numbers",
                "visibility-layer-grid",
            ] {
                assert!(
                    cx.debug_bounds(selector).is_some(),
                    "{selector} in {choice:?}"
                );
            }
        }
        click_on(cx, Layer::Grid.selector());
        assert!(!stored(cx).grid);
        let _ = fx;
    }
}
