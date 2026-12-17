//! Theme plumbing and runtime switching for the shell (UD13, UINV1, UQ6).
//!
//! `ActiveTheme` is the app global every shell view reads at render; `color` is the
//! only token-to-GPUI conversion in `omnia-app`.
//!
//! A switch sets the global once, through [`set_choice`] (View > Theme, Preferences, First
//! boot) or [`follow_appearance`] (the window appearance, while the preference is `System`).
//! Every shell view observes it through a [`ThemeObserver`], which notifies the view once per
//! change of theme. `Workspace` also hands the theme to what stores one: the status bar, the
//! readouts and the active tab's sheet ([`theme_sheet`], D7). Another tab's sheet gets it when
//! it becomes active.

use gpui::{App, Context, Entity, Global, Hsla, Subscription, WindowAppearance};
use omnia_canvas::SheetCanvas;
use omnia_theme::{GRAPHITE, GRAY, Rgba, Theme};

/// The user's theme preference (UD13).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    #[default]
    Graphite,
    Gray,
    System,
}

impl ThemeChoice {
    /// The theme for this choice before any window appearance is known: `System` falls back
    /// to Graphite. [`resolve_in`](Self::resolve_in) follows an appearance.
    pub const fn resolve(self) -> &'static Theme {
        match self {
            Self::Graphite | Self::System => &GRAPHITE,
            Self::Gray => &GRAY,
        }
    }

    /// The theme for this choice in a window of `appearance` (UD13).
    pub const fn resolve_in(self, appearance: WindowAppearance) -> &'static Theme {
        match self {
            Self::Graphite => &GRAPHITE,
            Self::Gray => &GRAY,
            Self::System => theme_for_appearance(appearance),
        }
    }
}

/// What `System` shows in a window of `appearance`: dark appearances are Graphite, light
/// ones Gray (UD13).
pub const fn theme_for_appearance(appearance: WindowAppearance) -> &'static Theme {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => &GRAPHITE,
        WindowAppearance::Light | WindowAppearance::VibrantLight => &GRAY,
    }
}

/// The active theme global (UD13).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveTheme {
    pub theme: &'static Theme,
    pub choice: ThemeChoice,
}

impl ActiveTheme {
    pub const fn new(choice: ThemeChoice) -> Self {
        Self {
            theme: choice.resolve(),
            choice,
        }
    }

    /// `choice` as it shows in a window of `appearance` (UD13).
    pub const fn in_appearance(choice: ThemeChoice, appearance: WindowAppearance) -> Self {
        Self {
            theme: choice.resolve_in(appearance),
            choice,
        }
    }

    /// Installs the default global when none is present yet.
    pub fn install(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
    }
}

impl Default for ActiveTheme {
    fn default() -> Self {
        Self::new(ThemeChoice::default())
    }
}

impl Global for ActiveTheme {}

/// The window appearance `System` resolves against: the last one passed to
/// [`follow_appearance`].
#[derive(Clone, Copy)]
struct SystemAppearance(WindowAppearance);

impl Global for SystemAppearance {}

/// The last window appearance the shell followed, or the platform's before any window.
fn system_appearance(cx: &App) -> WindowAppearance {
    cx.try_global::<SystemAppearance>()
        .map_or_else(|| cx.window_appearance(), |system| system.0)
}

/// Switches the preference to `choice` (UD13). The global is set, and so observed, only when
/// the preference or the theme differs.
pub fn set_choice(choice: ThemeChoice, cx: &mut App) {
    activate(
        ActiveTheme::in_appearance(choice, system_appearance(cx)),
        cx,
    );
}

/// Records the window's appearance (`Window::appearance`, at launch and from
/// `observe_window_appearance`) and, while the preference is `System`, switches to its theme
/// (UD13). `Graphite` and `Gray` ignore it.
pub fn follow_appearance(appearance: WindowAppearance, cx: &mut App) {
    cx.set_global(SystemAppearance(appearance));
    let following = cx
        .try_global::<ActiveTheme>()
        .is_some_and(|active| active.choice == ThemeChoice::System);
    if following {
        activate(
            ActiveTheme::in_appearance(ThemeChoice::System, appearance),
            cx,
        );
    }
}

fn activate(next: ActiveTheme, cx: &mut App) {
    if cx.try_global::<ActiveTheme>() != Some(&next) {
        cx.set_global(next);
    }
}

/// One shell view's observation of [`ActiveTheme`] (UD13).
#[derive(Default)]
pub(crate) struct ThemeObserver(Option<Subscription>);

impl ThemeObserver {
    /// The theme for a render of the owning view. The first call starts observing
    /// [`ActiveTheme`], so each later change of theme notifies that view once. A change of
    /// preference that keeps the theme, such as Graphite to `System` in a dark window,
    /// notifies nothing.
    pub fn theme<V: 'static>(&mut self, cx: &mut Context<V>) -> &'static Theme {
        let current = theme(cx);
        self.0.get_or_insert_with(|| {
            let mut seen = current;
            cx.observe_global::<ActiveTheme>(move |_, cx| {
                let next = theme(cx);
                if !std::ptr::eq(seen, next) {
                    seen = next;
                    cx.notify();
                }
            })
        });
        current
    }
}

/// Gives `canvas`'s sheet the active theme, repainting it once if that changes it (D7). The
/// canvas's gesture owner holds the sheet's theme (`OverlayView::set_theme`).
pub(crate) fn theme_sheet(canvas: &Entity<SheetCanvas>, cx: &mut App) {
    let theme = theme(cx);
    if let Some(overlay) = canvas.read(cx).overlay() {
        overlay.update(cx, |overlay, cx| overlay.set_theme(theme, cx));
    }
}

/// The active theme, or Graphite when the global has not been installed.
pub fn theme(cx: &App) -> &'static Theme {
    cx.try_global::<ActiveTheme>()
        .map_or(&GRAPHITE, |active| active.theme)
}

/// The only token-to-GPUI conversion in `omnia-app` (UD13).
pub fn color(c: Rgba) -> Hsla {
    gpui::Rgba {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
    .into()
}

/// Identifies one of the 41 colour tokens in [`omnia_theme::Theme`] (`UINV11`, `UD20`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeToken {
    AccentMint,
    BgBackdrop,
    BgCard,
    BgInset,
    BgPanel,
    BgRaised,
    BgSheet,
    BrandMark,
    BrandTile,
    ButtonOnPrimary,
    ButtonPrimary,
    FocusRing,
    Highlight,
    InstrumentScreen,
    MarkConflict,
    MeterGlass,
    MeterHousing,
    MeterIndex,
    MeterInk,
    MeterKnob,
    MeterLabel,
    MeterRecess,
    MeterSegmentOff,

    ProbeA,
    ProbeB,
    RailActive,
    RailBg,
    RailIcon,
    RailIconActive,
    RailShell,
    Rule,
    Shadow,
    StageBoard,
    StageGrid,
    StageHover,
    StageInk,
    StageInkSecondary,
    StageInstrumentBody,
    StageNetHighlight,
    StagePaper,
    StageSelect,
    StageSelectHalo,
    StageSnap,
    StageTagBg,
    StageTagText,
    StatusWarning,
    TextMuted,
    TextPrimary,
    TextSecondary,
}

impl ThemeToken {
    /// The canonical `omnia.figcraft` / `canvas-tokens.toml` token name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::AccentMint => "accent/mint",
            Self::BgBackdrop => "bg/backdrop",
            Self::BgCard => "bg/card",
            Self::BgInset => "bg/inset",
            Self::BgPanel => "bg/panel",
            Self::BgRaised => "bg/raised",
            Self::BgSheet => "bg/sheet",
            Self::BrandMark => "brand/mark",
            Self::BrandTile => "brand/tile",
            Self::ButtonOnPrimary => "button/on-primary",
            Self::ButtonPrimary => "button/primary",
            Self::FocusRing => "focus/ring",
            Self::Highlight => "highlight",
            Self::InstrumentScreen => "instrument/screen",
            Self::MarkConflict => "mark/conflict",
            Self::MeterGlass => "meter/glass",
            Self::MeterHousing => "meter/housing",
            Self::MeterIndex => "meter/index",
            Self::MeterInk => "meter/ink",
            Self::MeterKnob => "meter/knob",
            Self::MeterLabel => "meter/label",
            Self::MeterRecess => "meter/recess",
            Self::MeterSegmentOff => "meter/segment-off",

            Self::ProbeA => "probe/a",
            Self::ProbeB => "probe/b",
            Self::RailActive => "rail/active",
            Self::RailBg => "rail/bg",
            Self::RailIcon => "rail/icon",
            Self::RailIconActive => "rail/icon-active",
            Self::RailShell => "rail/shell",
            Self::Rule => "rule",
            Self::Shadow => "shadow",
            Self::StageBoard => "stage/board",
            Self::StageGrid => "stage/grid",
            Self::StageHover => "stage/hover",
            Self::StageInk => "stage/ink",
            Self::StageInkSecondary => "stage/ink-secondary",
            Self::StageInstrumentBody => "stage/instrument-body",
            Self::StageNetHighlight => "stage/net-highlight",
            Self::StagePaper => "stage/paper",
            Self::StageSelect => "stage/select",
            Self::StageSelectHalo => "stage/select-halo",
            Self::StageSnap => "stage/snap",
            Self::StageTagBg => "stage/tag-bg",
            Self::StageTagText => "stage/tag-text",
            Self::StatusWarning => "status/warning",
            Self::TextMuted => "text/muted",
            Self::TextPrimary => "text/primary",
            Self::TextSecondary => "text/secondary",
        }
    }

    /// Resolves this token's `Rgba` value in `theme`.
    pub const fn resolve(self, theme: &Theme) -> Rgba {
        match self {
            Self::AccentMint => theme.accent_mint,
            Self::BgBackdrop => theme.bg_backdrop,
            Self::BgCard => theme.bg_card,
            Self::BgInset => theme.bg_inset,
            Self::BgPanel => theme.bg_panel,
            Self::BgRaised => theme.bg_raised,
            Self::BgSheet => theme.bg_sheet,
            Self::BrandMark => theme.brand_mark,
            Self::BrandTile => theme.brand_tile,
            Self::ButtonOnPrimary => theme.button_on_primary,
            Self::ButtonPrimary => theme.button_primary,
            Self::FocusRing => theme.focus_ring,
            Self::Highlight => theme.highlight,
            Self::InstrumentScreen => theme.instrument_screen,
            Self::MarkConflict => theme.mark_conflict,
            Self::MeterGlass => theme.meter_glass,
            Self::MeterHousing => theme.meter_housing,
            Self::MeterIndex => theme.meter_index,
            Self::MeterInk => theme.meter_ink,
            Self::MeterKnob => theme.meter_knob,
            Self::MeterLabel => theme.meter_label,
            Self::MeterRecess => theme.meter_recess,
            Self::MeterSegmentOff => theme.meter_segment_off,

            Self::ProbeA => theme.probe_a,
            Self::ProbeB => theme.probe_b,
            Self::RailActive => theme.rail_active,
            Self::RailBg => theme.rail_bg,
            Self::RailIcon => theme.rail_icon,
            Self::RailIconActive => theme.rail_icon_active,
            Self::RailShell => theme.rail_shell,
            Self::Rule => theme.rule,
            Self::Shadow => theme.shadow,
            Self::StageBoard => theme.stage_board,
            Self::StageGrid => theme.stage_grid,
            Self::StageHover => theme.stage_hover,
            Self::StageInk => theme.stage_ink,
            Self::StageInkSecondary => theme.stage_ink_secondary,
            Self::StageInstrumentBody => theme.stage_instrument_body,
            Self::StageNetHighlight => theme.stage_net_highlight,
            Self::StagePaper => theme.stage_paper,
            Self::StageSelect => theme.stage_select,
            Self::StageSelectHalo => theme.stage_select_halo,
            Self::StageSnap => theme.stage_snap,
            Self::StageTagBg => theme.stage_tag_bg,
            Self::StageTagText => theme.stage_tag_text,
            Self::StatusWarning => theme.status_warning,
            Self::TextMuted => theme.text_muted,
            Self::TextPrimary => theme.text_primary,
            Self::TextSecondary => theme.text_secondary,
        }
    }
}

/// A foreground or background colour layer resolved from `omnia-theme` tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColorLayer {
    /// A token at its native alpha (alpha-blended over `bg` when used as a foreground).
    Token(ThemeToken),
    /// A token with alpha multiplied by `opacity` (alpha-blended over `bg` when used as a
    /// foreground).
    Alpha { token: ThemeToken, opacity: f32 },
    /// `token` with alpha multiplied by `opacity`, composited over `underlay`.
    Over {
        token: ThemeToken,
        opacity: f32,
        underlay: ThemeToken,
    },
}

impl ColorLayer {
    /// Resolves this layer in `theme`.
    pub fn resolve(self, theme: &Theme) -> Rgba {
        match self {
            Self::Token(token) => token.resolve(theme),
            Self::Alpha { token, opacity } => {
                let mut c = token.resolve(theme);
                c.a = (c.a * opacity).clamp(0.0, 1.0);
                c
            }
            Self::Over {
                token,
                opacity,
                underlay,
            } => {
                let mut top = token.resolve(theme);
                top.a = (top.a * opacity).clamp(0.0, 1.0);
                alpha_blend(top, underlay.resolve(theme))
            }
        }
    }

    fn label(self) -> String {
        match self {
            Self::Token(token) => token.name().to_owned(),
            Self::Alpha { token, opacity } => format!("{}@{opacity:.2}", token.name()),
            Self::Over {
                token,
                opacity,
                underlay,
            } => format!("{}@{opacity:.2} over {}", token.name(), underlay.name()),
        }
    }
}

/// Minimum WCAG 2.1 contrast threshold category for a declared shell pair (`UD20`, `UINV11`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContrastKind {
    /// Normal text: requires contrast ratio `>= 4.5:1`.
    Text,
    /// Meaningful icon or standalone indicator: requires contrast ratio `>= 3.0:1`.
    IconOrIndicator,
}

impl ContrastKind {
    /// Minimum required WCAG 2.1 contrast ratio.
    pub const fn min_ratio(self) -> f64 {
        match self {
            Self::Text => 4.5,
            Self::IconOrIndicator => 3.0,
        }
    }
}

/// A declared `(foreground, background)` token pair drawn by an `omnia-app` view (`UD20`,
/// `UINV11`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContrastPair {
    pub view: &'static str,
    pub element: &'static str,
    pub fg: ColorLayer,
    pub bg: ColorLayer,
    pub kind: ContrastKind,
}

impl ContrastPair {
    const fn text(
        view: &'static str,
        element: &'static str,
        fg: ThemeToken,
        bg: ThemeToken,
    ) -> Self {
        Self {
            view,
            element,
            fg: ColorLayer::Token(fg),
            bg: ColorLayer::Token(bg),
            kind: ContrastKind::Text,
        }
    }

    const fn icon(
        view: &'static str,
        element: &'static str,
        fg: ThemeToken,
        bg: ThemeToken,
    ) -> Self {
        Self {
            view,
            element,
            fg: ColorLayer::Token(fg),
            bg: ColorLayer::Token(bg),
            kind: ContrastKind::IconOrIndicator,
        }
    }

    const fn text_on_layer(
        view: &'static str,
        element: &'static str,
        fg: ThemeToken,
        bg: ColorLayer,
    ) -> Self {
        Self {
            view,
            element,
            fg: ColorLayer::Token(fg),
            bg,
            kind: ContrastKind::Text,
        }
    }
}

/// Every `(foreground, background)` token pair drawn by `omnia-app` views (`UD20`, `UINV11`).
///
/// Audited views/helpers that paint only containers/scrims or delegate colouring to child views
/// or parent containers without drawing text or standalone icons directly: `shell` (`bg/backdrop`
/// container and `shadow` modal scrim), `dialogs::mod` (`bg/card` container), `widgets::popover`
/// (`bg/card` container), and `widgets::icon` (inherits caller token or `text/secondary` inside
/// the caller's background).
pub const DECLARED_CONTRAST_PAIRS: &[ContrastPair] = &[
    // SD4 / S5.3 field meter materials are the same in both themes.
    ContrastPair::text(
        "instruments::multimeter",
        "LCD text and scale",
        ThemeToken::MeterInk,
        ThemeToken::MeterGlass,
    ),
    ContrastPair::text(
        "instruments::multimeter",
        "function and loading labels",
        ThemeToken::MeterLabel,
        ThemeToken::MeterHousing,
    ),
    ContrastPair::text(
        "instruments::multimeter",
        "selected function",
        ThemeToken::MeterIndex,
        ThemeToken::MeterHousing,
    ),
    ContrastPair::icon(
        "instruments::multimeter",
        "selector index",
        ThemeToken::MeterIndex,
        ThemeToken::MeterRecess,
    ),
    ContrastPair::icon(
        "instruments::multimeter",
        "range segments",
        ThemeToken::MeterInk,
        ThemeToken::MeterGlass,
    ),
    // ---- workspace.rs ----
    ContrastPair::text(
        "workspace",
        "root text",
        ThemeToken::TextPrimary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::text(
        "workspace",
        "loading and text-only sheet",
        ThemeToken::StageInk,
        ThemeToken::StagePaper,
    ),
    // ---- chrome/dock.rs ----
    ContrastPair::icon(
        "chrome::dock",
        "tool icon on the capsule (UK4)",
        ThemeToken::RailIcon,
        ThemeToken::RailBg,
    ),
    ContrastPair::icon(
        "chrome::dock",
        "hovered tool icon",
        ThemeToken::RailIcon,
        ThemeToken::RailActive,
    ),
    ContrastPair::icon(
        "chrome::dock",
        "active tool keycap icon",
        ThemeToken::RailBg,
        ThemeToken::RailIconActive,
    ),
    // ---- chrome/title_bar.rs ----
    ContrastPair::icon(
        "chrome::title_bar",
        "bare globe mark (UK2)",
        ThemeToken::TextPrimary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::text(
        "chrome::title_bar",
        "window title (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::icon(
        "chrome::title_bar",
        "window control icon",
        ThemeToken::TextSecondary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::icon(
        "chrome::title_bar",
        "window control icon hover",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    // ---- chrome/menu_bar.rs ----
    ContrastPair::text(
        "chrome::menu_bar",
        "menu bar label (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::text(
        "chrome::menu_bar",
        "menu bar label lit",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "chrome::menu_bar",
        "enabled menu item",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "chrome::menu_bar",
        "enabled menu item highlighted",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "chrome::menu_bar",
        "disabled menu item (UQ1)",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "chrome::menu_bar",
        "menu item shortcut",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "chrome::menu_bar",
        "menu item shortcut highlighted",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "chrome::menu_bar",
        "submenu chevron icon",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "chrome::menu_bar",
        "submenu chevron icon highlighted",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "chrome::menu_bar",
        "checked menu item checkmark",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "chrome::menu_bar",
        "checked menu item checkmark highlighted",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    // ---- chrome/toolbar.rs ----
    ContrastPair::text(
        "chrome::toolbar",
        "dropdown trigger enabled and disabled label (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    ContrastPair::icon(
        "chrome::toolbar",
        "dropdown trigger enabled and disabled chevron (UQ1)",
        ThemeToken::TextSecondary,
        ThemeToken::BgInset,
    ),
    ContrastPair::text(
        "chrome::toolbar",
        "overflow popover heading",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "chrome::toolbar",
        "analysis Transient label (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    ContrastPair::icon(
        "chrome::toolbar",
        "analysis picker chevron",
        ThemeToken::TextSecondary,
        ThemeToken::BgInset,
    ),
    ContrastPair::text(
        "chrome::toolbar",
        "analysis dropdown section heading",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "chrome::toolbar",
        "analysis dropdown row description",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "chrome::toolbar",
        "analysis dropdown disabled row label (UD19)",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "chrome::toolbar",
        "analysis dropdown enabled row label",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "chrome::toolbar",
        "analysis dropdown row label hovered or highlighted",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "chrome::toolbar",
        "analysis dropdown row description hovered or highlighted",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "chrome::toolbar",
        "analysis dropdown check enabled",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "chrome::toolbar",
        "analysis dropdown check hovered or highlighted",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "chrome::toolbar",
        "analysis dropdown check disabled (UD19)",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "chrome::toolbar",
        "simulation time pill",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    // ---- parts/picker.rs ----
    ContrastPair::text(
        "parts::picker",
        "popover heading",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "parts::picker",
        "in-use trigger enabled and disabled label (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    ContrastPair::icon(
        "parts::picker",
        "in-use trigger enabled and disabled chevron (UQ1)",
        ThemeToken::TextSecondary,
        ThemeToken::BgInset,
    ),
    // ---- chrome/tab_strip.rs ----
    ContrastPair::icon(
        "chrome::tab_strip",
        "scroll chevron enabled and disabled (UQ1)",
        ThemeToken::TextSecondary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::icon(
        "chrome::tab_strip",
        "scroll chevron hover",
        ThemeToken::TextSecondary,
        ThemeToken::BgInset,
    ),
    ContrastPair::text(
        "chrome::tab_strip",
        "active tab label",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "chrome::tab_strip",
        "inactive tab label (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::text(
        "chrome::tab_strip",
        "inactive tab label hover (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    ContrastPair::icon(
        "chrome::tab_strip",
        "active tab close icon",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "chrome::tab_strip",
        "active tab close icon hover",
        ThemeToken::TextSecondary,
        ThemeToken::BgInset,
    ),
    ContrastPair::icon(
        "chrome::tab_strip",
        "inactive tab close icon",
        ThemeToken::TextSecondary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::icon(
        "chrome::tab_strip",
        "inactive tab close icon hover",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "chrome::tab_strip",
        "active tab modified dot",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "chrome::tab_strip",
        "inactive tab modified dot",
        ThemeToken::TextSecondary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::icon(
        "chrome::tab_strip",
        "new tab plus icon",
        ThemeToken::TextSecondary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::icon(
        "chrome::tab_strip",
        "new tab plus icon hover",
        ThemeToken::TextSecondary,
        ThemeToken::BgInset,
    ),
    ContrastPair::text(
        "chrome::tab_strip",
        "open panel toggle label and shortcut (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "chrome::tab_strip",
        "closed panel toggle label and shortcut (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::text(
        "chrome::tab_strip",
        "closed panel toggle label and shortcut hover (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    // ---- panels/mod.rs ----
    ContrastPair::text(
        "panels",
        "dock panel title",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "panels",
        "dock stub body (UQ1)",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    // ---- status_bar.rs ----
    ContrastPair::text(
        "status_bar",
        "message, hint, and ERC text",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "status_bar",
        "ERC not-run indicator dot (UQ1)",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    // ---- sim/erc_bar.rs (U6.2) ----
    ContrastPair::text(
        "sim::erc_bar",
        "indicator label",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "sim::erc_bar",
        "indicator label, open",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "sim::erc_bar",
        "error dot",
        ThemeToken::MarkConflict,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "sim::erc_bar",
        "error dot, open",
        ThemeToken::MarkConflict,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "sim::erc_bar",
        "warning dot",
        ThemeToken::StatusWarning,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "sim::erc_bar",
        "warning dot, open",
        ThemeToken::StatusWarning,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "sim::erc_bar",
        "clear, pending or not-run dot and chevron",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "sim::erc_bar",
        "popover title, row titles and footer label",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "sim::erc_bar",
        "popover status, group labels and row hints",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "sim::erc_bar",
        "highlighted or hovered row text",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "sim::erc_bar",
        "error row icon",
        ThemeToken::MarkConflict,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "sim::erc_bar",
        "error row icon, highlighted",
        ThemeToken::MarkConflict,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "sim::erc_bar",
        "warning row icon",
        ThemeToken::StatusWarning,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "sim::erc_bar",
        "warning row icon, highlighted",
        ThemeToken::StatusWarning,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "sim::erc_bar",
        "clear check icon",
        ThemeToken::AccentMint,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "sim::erc_bar",
        "chevrons and footer icons",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    // ---- readout.rs ----
    ContrastPair::text(
        "readout",
        "monospace readout text",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    // ---- toast.rs ----
    ContrastPair::icon(
        "toast",
        "info toast icon",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "toast",
        "warning toast icon",
        ThemeToken::MarkConflict,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "toast",
        "toast title",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "toast",
        "toast detail",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    // ---- instruments/strip.rs ----
    ContrastPair::icon(
        "instruments::strip",
        "placed dot on panel",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "instruments::strip",
        "placed dot on active or hovered item",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    // ---- instruments/layer.rs ----
    ContrastPair::text(
        "instruments::layer",
        "frame designator",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "instruments::layer",
        "frame title",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    // ---- widgets/button.rs ----
    ContrastPair::icon(
        "widgets::button",
        "icon button inactive and disabled on inset (UQ1)",
        ThemeToken::TextSecondary,
        ThemeToken::BgInset,
    ),
    ContrastPair::icon(
        "widgets::button",
        "icon button inactive and disabled on panel (UQ1)",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "widgets::button",
        "icon button inactive and disabled on card (UQ1)",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "widgets::button",
        "icon button active or hovered",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "widgets::button",
        "primary text button",
        ThemeToken::ButtonOnPrimary,
        ThemeToken::ButtonPrimary,
    ),
    ContrastPair::text_on_layer(
        "widgets::button",
        "primary text button hover on panel",
        ThemeToken::ButtonOnPrimary,
        ColorLayer::Over {
            token: ThemeToken::ButtonPrimary,
            opacity: 0.90,
            underlay: ThemeToken::BgPanel,
        },
    ),
    ContrastPair::text_on_layer(
        "widgets::button",
        "primary text button hover on card",
        ThemeToken::ButtonOnPrimary,
        ColorLayer::Over {
            token: ThemeToken::ButtonPrimary,
            opacity: 0.90,
            underlay: ThemeToken::BgCard,
        },
    ),
    ContrastPair::text(
        "widgets::button",
        "plain text button label",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "widgets::button",
        "plain text button shortcut",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text_on_layer(
        "widgets::button",
        "plain text button label hover on card",
        ThemeToken::TextPrimary,
        ColorLayer::Over {
            token: ThemeToken::BgRaised,
            opacity: 0.86,
            underlay: ThemeToken::BgCard,
        },
    ),
    ContrastPair::text_on_layer(
        "widgets::button",
        "plain text button shortcut hover on card",
        ThemeToken::TextSecondary,
        ColorLayer::Over {
            token: ThemeToken::BgRaised,
            opacity: 0.86,
            underlay: ThemeToken::BgCard,
        },
    ),
    ContrastPair::text(
        "widgets::button",
        "ghost text button label on inset (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    ContrastPair::text(
        "widgets::button",
        "ghost text button label hovered",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "widgets::button",
        "disabled text button label and shortcut (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    // ---- widgets/text_field.rs ----
    ContrastPair::text(
        "widgets::text_field",
        "value and placeholder text (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    ContrastPair::text_on_layer(
        "widgets::text_field",
        "selected text over selection halo",
        ThemeToken::TextPrimary,
        ColorLayer::Over {
            token: ThemeToken::StageSelectHalo,
            opacity: 0.25,
            underlay: ThemeToken::BgInset,
        },
    ),
    // ---- widgets/tooltip.rs ----
    ContrastPair::text(
        "widgets::tooltip",
        "tooltip label",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "widgets::tooltip",
        "tooltip shortcut",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    // ---- widgets/splitter.rs ----
    ContrastPair::icon(
        "widgets::splitter",
        "hovered splitter line",
        ThemeToken::TextSecondary,
        ThemeToken::BgBackdrop,
    ),
    // ---- dialogs/unsaved.rs ----
    ContrastPair::icon(
        "dialogs::unsaved",
        "warning icon",
        ThemeToken::MarkConflict,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::unsaved",
        "dialog title",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::unsaved",
        "dialog body",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "dialogs::unsaved",
        "file icon in document list",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "dialogs::unsaved",
        "document name in list and single path",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "dialogs::unsaved",
        "document path in list",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    // ---- dialogs/error.rs ----
    ContrastPair::icon(
        "dialogs::error",
        "warning icon",
        ThemeToken::MarkConflict,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::error",
        "title and file name",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::error",
        "reason",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::error",
        "detail text",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    // ---- dialogs/prefs.rs ----
    ContrastPair::text(
        "dialogs::prefs",
        "title, row label and category heading",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::prefs",
        "row note and group label",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::prefs",
        "sidebar title",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "dialogs::prefs",
        "sidebar category and footer path",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "dialogs::prefs",
        "selected category, selected segment and theme card title",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "dialogs::prefs",
        "theme card subtitle and shortcut chip",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "dialogs::prefs",
        "unselected segment, solver tolerances heading and labels",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    ContrastPair::text_on_layer(
        "dialogs::prefs",
        "theme card title hover on card",
        ThemeToken::TextPrimary,
        ColorLayer::Over {
            token: ThemeToken::BgRaised,
            opacity: 0.92,
            underlay: ThemeToken::BgCard,
        },
    ),
    ContrastPair::text_on_layer(
        "dialogs::prefs",
        "theme card subtitle hover on card",
        ThemeToken::TextSecondary,
        ColorLayer::Over {
            token: ThemeToken::BgRaised,
            opacity: 0.92,
            underlay: ThemeToken::BgCard,
        },
    ),
    ContrastPair::icon(
        "dialogs::prefs",
        "theme card radio ring and dot",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "dialogs::prefs",
        "unselected theme card radio ring",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "dialogs::prefs",
        "switch on: track on the card",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "dialogs::prefs",
        "switch on: knob on the track",
        ThemeToken::BgCard,
        ThemeToken::TextPrimary,
    ),
    ContrastPair::icon(
        "dialogs::prefs",
        "switch off: outline on the card",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "dialogs::prefs",
        "switch off: knob on the inset track",
        ThemeToken::TextSecondary,
        ThemeToken::BgInset,
    ),
    ContrastPair::icon(
        "dialogs::prefs",
        "header close icon",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "dialogs::prefs",
        "error banner icon",
        ThemeToken::MarkConflict,
        ThemeToken::BgInset,
    ),
    ContrastPair::text(
        "dialogs::prefs",
        "error banner message",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    // ---- dialogs/shortcuts.rs ----
    ContrastPair::icon(
        "dialogs::shortcuts",
        "keyboard icon",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::shortcuts",
        "title and action label",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::shortcuts",
        "group heading",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::shortcuts",
        "shortcut pill",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    // ---- dialogs/about.rs ----
    ContrastPair::icon(
        "dialogs::about",
        "info icon",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::about",
        "title",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::about",
        "notices heading",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "dialogs::about",
        "version pill and notice text",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    // ---- recovery.rs ----
    ContrastPair::icon(
        "recovery",
        "restore icon",
        ThemeToken::AccentMint,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "recovery",
        "dialog title",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "recovery",
        "dialog body",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "recovery",
        "file icon in item list",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "recovery",
        "item name",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "recovery",
        "item subtitle",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    // ---- home/mod.rs, home/sidebar.rs, home/cards.rs, home/preview.rs ----
    ContrastPair::text(
        "home::mod",
        "screen root text",
        ThemeToken::TextPrimary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::text(
        "home::mod",
        "Option B window fill text (UK8)",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "home::sidebar",
        "globe-O wordmark and rail globe mark (UK8)",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "home::sidebar",
        "wordmark, nav, and project name",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "home::sidebar",
        "tagline, headings, blurb, and disabled nav (UQ1)",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "home::sidebar",
        "search icon",
        ThemeToken::TextSecondary,
        ThemeToken::BgInset,
    ),
    ContrastPair::icon(
        "home::sidebar",
        "nav and project icons",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "home::sidebar",
        "selected or hovered nav and project icons",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "home::sidebar",
        "selected or hovered nav and project text",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "home::sidebar",
        "count pill",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "home::cards",
        "sheet headings, segments, card titles (UK8 bg/sheet)",
        ThemeToken::TextPrimary,
        ThemeToken::BgSheet,
    ),
    ContrastPair::text(
        "home::cards",
        "sheet secondary text and card metadata (UK8 bg/sheet)",
        ThemeToken::TextSecondary,
        ThemeToken::BgSheet,
    ),
    ContrastPair::icon(
        "home::cards",
        "search and card icons on the sheet",
        ThemeToken::TextSecondary,
        ThemeToken::BgSheet,
    ),
    ContrastPair::icon(
        "home::cards",
        "chirp waveform (UD15)",
        ThemeToken::AccentMint,
        ThemeToken::BgSheet,
    ),
    ContrastPair::text(
        "home::plugins",
        "popover title and bundle names",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "home::plugins",
        "bundle detail and note",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "home::plugins",
        "status pill label",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "home::cards",
        "main heading",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "home::cards",
        "main subtitle",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "home::cards",
        "view switch segment (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    ContrastPair::text(
        "home::cards",
        "view switch active segment",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "home::cards",
        "thumbnail preview ink (home::preview)",
        ThemeToken::StageInk,
        ThemeToken::StagePaper,
    ),
    ContrastPair::text(
        "home::cards",
        "thumbnail placeholder caption",
        ThemeToken::StageInkSecondary,
        ThemeToken::StagePaper,
    ),
    ContrastPair::text(
        "home::cards",
        "card title",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "home::cards",
        "missing card title and card metadata",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "home::cards",
        "card hover title",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "home::cards",
        "card hover metadata",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "home::cards",
        "recovery icon on card",
        ThemeToken::AccentMint,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "home::cards",
        "file icon on card",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "home::cards",
        "template card icon",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "home::cards",
        "template card title, subtitle, and empty state (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgInset,
    ),
    ContrastPair::text(
        "home::cards",
        "badge text",
        ThemeToken::StageTagText,
        ThemeToken::StageTagBg,
    ),
    ContrastPair::icon(
        "home::cards",
        "recovered badge dot",
        ThemeToken::AccentMint,
        ThemeToken::StageTagBg,
    ),
    ContrastPair::icon(
        "home::cards",
        "missing badge dot",
        ThemeToken::MarkConflict,
        ThemeToken::StageTagBg,
    ),
    // ---- first_boot.rs ----
    ContrastPair::text(
        "first_boot",
        "setup text on backdrop (UQ1)",
        ThemeToken::TextPrimary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::icon(
        "first_boot",
        "frameless window control icon",
        ThemeToken::TextPrimary,
        ThemeToken::BgBackdrop,
    ),
    ContrastPair::icon(
        "first_boot",
        "frameless window control icon hover",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "first_boot",
        "hero globe-O wordmark (UK9)",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "first_boot",
        "hero and card primary text",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "first_boot",
        "hero, card, and reserved secondary text",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "first_boot",
        "reserved card and simulator status icon",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "first_boot",
        "verified simulator status icon",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "first_boot",
        "section badge number",
        ThemeToken::TextPrimary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::text(
        "first_boot",
        "status pill label",
        ThemeToken::TextSecondary,
        ThemeToken::BgRaised,
    ),
    ContrastPair::icon(
        "first_boot",
        "symbol and theme thumbnail ink",
        ThemeToken::StageInk,
        ThemeToken::StagePaper,
    ),
    ContrastPair::icon(
        "first_boot",
        "theme thumbnail instrument trace",
        ThemeToken::ProbeA,
        ThemeToken::InstrumentScreen,
    ),
    // ---- approval.rs ----
    ContrastPair::text(
        "approval",
        "dialog heading, tab name, checkbox label, and primary text",
        ThemeToken::TextPrimary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "approval",
        "doc id and base revision subtitle",
        ThemeToken::TextSecondary,
        ThemeToken::BgCard,
    ),
    ContrastPair::text(
        "approval",
        "summary panel, path, digest, and badge text",
        ThemeToken::TextPrimary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::text(
        "approval",
        "operation breakdown, history label, and digest label",
        ThemeToken::TextSecondary,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "approval",
        "tier 1 and tier 2 dialog header icon",
        ThemeToken::StageSelect,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "approval",
        "tier 3 destructive dialog header icon",
        ThemeToken::MarkConflict,
        ThemeToken::BgCard,
    ),
    ContrastPair::icon(
        "approval",
        "tier 3 warning icon inside summary panel",
        ThemeToken::MarkConflict,
        ThemeToken::BgPanel,
    ),
    ContrastPair::icon(
        "approval",
        "session auto-approve checkbox checkmark",
        ThemeToken::ButtonOnPrimary,
        ThemeToken::ButtonPrimary,
    ),
    ContrastPair::text(
        "approval",
        "tier 3 destructive approve button label",
        ThemeToken::ButtonOnPrimary,
        ThemeToken::MarkConflict,
    ),
    ContrastPair::icon(
        "approval",
        "tier 3 destructive approve button icon",
        ThemeToken::ButtonOnPrimary,
        ThemeToken::MarkConflict,
    ),
];

/// Failure record returned by [`check_contrast_pairs`].
#[derive(Clone, Debug, PartialEq)]
pub struct ContrastFailure {
    pub theme_name: &'static str,
    pub view: &'static str,
    pub element: &'static str,
    pub fg_label: String,
    pub bg_label: String,
    pub kind: ContrastKind,
    pub ratio: f64,
    pub min_ratio: f64,
}

fn linearize_srgb(channel: f64) -> f64 {
    let c = channel.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Computes WCAG 2.1 relative luminance for an opaque sRGB colour in `[0.0, 1.0]`.
pub fn relative_luminance(rgba: Rgba) -> f64 {
    let r = linearize_srgb(f64::from(rgba.r));
    let g = linearize_srgb(f64::from(rgba.g));
    let b = linearize_srgb(f64::from(rgba.b));
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Composites straight-alpha `fg` over opaque `bg` using Porter-Duff source-over in sRGB.
pub fn alpha_blend(fg: Rgba, bg: Rgba) -> Rgba {
    let a = f64::from(fg.a).clamp(0.0, 1.0);
    let inv = 1.0 - a;
    Rgba::new(
        (f64::from(fg.r) * a + f64::from(bg.r) * inv) as f32,
        (f64::from(fg.g) * a + f64::from(bg.g) * inv) as f32,
        (f64::from(fg.b) * a + f64::from(bg.b) * inv) as f32,
        1.0,
    )
}

/// Computes the WCAG 2.1 contrast ratio of `fg` over `bg`, alpha-blending `fg` onto `bg` when
/// `fg.a < 1.0`.
pub fn contrast_ratio(fg: Rgba, bg: Rgba) -> f64 {
    let effective_fg = if fg.a < 1.0 { alpha_blend(fg, bg) } else { fg };
    let l1 = relative_luminance(effective_fg);
    let l2 = relative_luminance(bg);
    let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (lighter + 0.05) / (darker + 0.05)
}

/// Checks every `(fg, bg)` pair in `pairs` against both [`GRAPHITE`] and [`GRAY`] (`UINV11`).
pub fn check_contrast_pairs(pairs: &[ContrastPair]) -> Vec<ContrastFailure> {
    let themes = [("Graphite", &GRAPHITE), ("Gray", &GRAY)];
    let mut failures = Vec::new();
    for pair in pairs {
        let min_ratio = pair.kind.min_ratio();
        for &(theme_name, theme) in &themes {
            let fg = pair.fg.resolve(theme);
            let bg = pair.bg.resolve(theme);
            let ratio = if (bg.a - 1.0).abs() > 1e-5 {
                0.0
            } else {
                contrast_ratio(fg, bg)
            };
            if !ratio.is_finite() || ratio < min_ratio {
                failures.push(ContrastFailure {
                    theme_name,
                    view: pair.view,
                    element: pair.element,
                    fg_label: pair.fg.label(),
                    bg_label: pair.bg.label(),
                    kind: pair.kind,
                    ratio,
                    min_ratio,
                });
            }
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    const CALLS: [&str; 3] = ["rgb", "rgba", "hsla"];

    fn is_word(c: u8) -> bool {
        c.is_ascii_alphanumeric() || c == b'_'
    }

    /// Every colour literal in `text`, as `(line, excerpt)`. Mirrors INV6 in
    /// `omnia-theme/tests/inv6.rs`, extended to the shell by UINV1.
    fn colour_literals(text: &str) -> Vec<(usize, String)> {
        let bytes = text.as_bytes();
        let mut found = Vec::new();
        let line_of = |i: usize| text[..i].bytes().filter(|&b| b == b'\n').count() + 1;
        for i in 0..bytes.len() {
            let after_word = i > 0 && is_word(bytes[i - 1]);
            if bytes[i] == b'#' && !after_word {
                let digits = bytes[i + 1..]
                    .iter()
                    .take_while(|b| b.is_ascii_hexdigit())
                    .count();
                let end = i + 1 + digits;
                let whole = end == bytes.len() || !is_word(bytes[end]);
                if whole && matches!(digits, 3 | 4 | 6 | 8) {
                    found.push((line_of(i), text[i..end].to_owned()));
                }
            }
            if !after_word {
                for call in CALLS {
                    let Some(rest) = bytes[i..].strip_prefix(call.as_bytes()) else {
                        continue;
                    };
                    if rest.first().is_some_and(|&b| is_word(b)) {
                        continue;
                    }
                    if rest.trim_ascii_start().starts_with(b"(") {
                        found.push((line_of(i), format!("{call}(")));
                    }
                }
            }
        }
        found
    }

    fn scan(dir: &Path, hits: &mut Vec<String>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
            .map(|entry| entry.expect("directory entry").path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                scan(&path, hits);
                continue;
            }
            let bytes = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            let text = String::from_utf8_lossy(&bytes);
            for (line, literal) in colour_literals(&text) {
                hits.push(format!("{}:{line}: {literal}", path.display()));
            }
        }
    }

    #[test]
    fn uinv1_omnia_app_has_no_colour_literal() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        assert!(src.is_dir(), "{} is missing", src.display());
        let mut hits = Vec::new();
        scan(&src, &mut hits);
        assert!(
            hits.is_empty(),
            "UINV1: colour literals in omnia-app; take colours from omnia-theme via theme::color instead:\n{}",
            hits.join("\n")
        );
    }

    #[test]
    fn uinv1_detector_finds_planted_literals() {
        // Built without writing a literal in this scanned file.
        let hex = "#".to_owned() + "2F6FEB";
        let short = "#".to_owned() + "fff";
        let alpha = "#".to_owned() + "00000022";
        let call = "rgb".to_owned() + "(1)";
        let spaced = "hsla".to_owned() + " (0.5, 0.5, 0.5, 1.0)";
        for planted in [hex, short, alpha, call, spaced] {
            assert_eq!(colour_literals(&planted).len(), 1, "missed: {planted}");
        }
    }

    #[test]
    fn uinv1_detector_ignores_lookalikes() {
        let clean = [
            "#[derive(Clone)]",
            "fn to_rgb() {}",
            "let v = rgba_from(theme);",
            "use omnia_theme::Rgba;",
        ];
        for line in clean {
            assert!(colour_literals(line).is_empty(), "false positive: {line}");
        }
    }

    #[test]
    fn active_theme_defaults_to_graphite() {
        let active = ActiveTheme::default();
        assert_eq!(active.choice, ThemeChoice::Graphite);
        assert!(std::ptr::eq(active.theme, &GRAPHITE));
        assert!(std::ptr::eq(ThemeChoice::Gray.resolve(), &GRAY));
        assert!(std::ptr::eq(ThemeChoice::System.resolve(), &GRAPHITE));
    }

    #[test]
    fn ud13_system_maps_dark_appearances_to_graphite_and_light_ones_to_gray() {
        for (appearance, expected) in [
            (WindowAppearance::Dark, &GRAPHITE),
            (WindowAppearance::VibrantDark, &GRAPHITE),
            (WindowAppearance::Light, &GRAY),
            (WindowAppearance::VibrantLight, &GRAY),
        ] {
            assert!(std::ptr::eq(theme_for_appearance(appearance), expected));
            let system = ActiveTheme::in_appearance(ThemeChoice::System, appearance);
            assert!(std::ptr::eq(system.theme, expected));
            // A named theme ignores the window.
            assert!(std::ptr::eq(
                ThemeChoice::Graphite.resolve_in(appearance),
                &GRAPHITE
            ));
            assert!(std::ptr::eq(
                ThemeChoice::Gray.resolve_in(appearance),
                &GRAY
            ));
        }
    }

    #[test]
    fn color_preserves_alpha_and_matches_gpui_conversion() {
        let token = Rgba::new(0.25, 0.5, 0.75, 0.5);
        let expected: Hsla = gpui::Rgba {
            r: token.r,
            g: token.g,
            b: token.b,
            a: token.a,
        }
        .into();
        assert_eq!(color(token), expected);
        assert_eq!(color(token).a, 0.5);
    }

    #[test]
    fn uq6_overlay_tokens_have_default_values() {
        for theme in [&GRAPHITE, &GRAY] {
            assert_eq!(
                theme.brand_tile,
                Rgba::new(0.9490196, 0.9490196, 0.9490196, 1.0)
            );
            assert_eq!(
                theme.brand_mark,
                Rgba::new(0.06666667, 0.06666667, 0.07058824, 1.0)
            );
            assert_eq!(
                theme.instrument_screen,
                Rgba::new(0.05490196, 0.05882353, 0.06666667, 1.0)
            );
            assert_eq!(theme.focus_ring, theme.stage_select);
        }
    }

    #[test]
    fn uinv11_theme_token_enum_covers_all_tokens() {
        let all = [
            ThemeToken::AccentMint,
            ThemeToken::BgBackdrop,
            ThemeToken::BgCard,
            ThemeToken::BgInset,
            ThemeToken::BgPanel,
            ThemeToken::BgRaised,
            ThemeToken::BgSheet,
            ThemeToken::BrandMark,
            ThemeToken::BrandTile,
            ThemeToken::ButtonOnPrimary,
            ThemeToken::ButtonPrimary,
            ThemeToken::FocusRing,
            ThemeToken::Highlight,
            ThemeToken::InstrumentScreen,
            ThemeToken::MarkConflict,
            ThemeToken::MeterGlass,
            ThemeToken::MeterHousing,
            ThemeToken::MeterIndex,
            ThemeToken::MeterInk,
            ThemeToken::MeterKnob,
            ThemeToken::MeterLabel,
            ThemeToken::MeterRecess,
            ThemeToken::MeterSegmentOff,
            ThemeToken::ProbeA,
            ThemeToken::ProbeB,
            ThemeToken::RailActive,
            ThemeToken::RailBg,
            ThemeToken::RailIcon,
            ThemeToken::RailIconActive,
            ThemeToken::RailShell,
            ThemeToken::Rule,
            ThemeToken::Shadow,
            ThemeToken::StageBoard,
            ThemeToken::StageGrid,
            ThemeToken::StageHover,
            ThemeToken::StageInk,
            ThemeToken::StageInkSecondary,
            ThemeToken::StageInstrumentBody,
            ThemeToken::StageNetHighlight,
            ThemeToken::StagePaper,
            ThemeToken::StageSelect,
            ThemeToken::StageSelectHalo,
            ThemeToken::StageSnap,
            ThemeToken::StageTagBg,
            ThemeToken::StageTagText,
            ThemeToken::StatusWarning,
            ThemeToken::TextMuted,
            ThemeToken::TextPrimary,
            ThemeToken::TextSecondary,
        ];
        assert_eq!(all.len(), Theme::TOKEN_COUNT);
        for theme in [&GRAPHITE, &GRAY] {
            let expected: Vec<(&'static str, Rgba)> = theme.tokens().into_iter().collect();
            let actual: Vec<(&'static str, Rgba)> = all
                .iter()
                .map(|tok| (tok.name(), tok.resolve(theme)))
                .collect();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn uinv11_wcag_luminance_alpha_blend_and_ud20_reference_values() {
        let black = Rgba::new(0.0, 0.0, 0.0, 1.0);
        let white = Rgba::new(1.0, 1.0, 1.0, 1.0);
        assert!((contrast_ratio(white, black) - 21.0).abs() < 1e-6);
        assert!((contrast_ratio(black, black) - 1.0).abs() < 1e-6);

        // Alpha-blended 50% white over black produces sRGB 0.5 grey -> ~5.28:1, not 21:1.
        let half_white = Rgba::new(1.0, 1.0, 1.0, 0.5);
        let ratio = contrast_ratio(half_white, black);
        assert!(
            (ratio - 5.2808).abs() < 1e-3,
            "expected ~5.2808:1 for 50% white over black, got {ratio:.4}"
        );

        // Matches UD20's recorded measurements for Gray text/secondary.
        let gray_backdrop = contrast_ratio(GRAY.text_secondary, GRAY.bg_backdrop);
        let gray_inset = contrast_ratio(GRAY.text_secondary, GRAY.bg_inset);
        let gray_panel = contrast_ratio(GRAY.text_secondary, GRAY.bg_panel);
        let gray_raised = contrast_ratio(GRAY.text_secondary, GRAY.bg_raised);
        assert!((gray_backdrop - 4.25).abs() < 0.01, "got {gray_backdrop}");
        assert!((gray_inset - 4.43).abs() < 0.01, "got {gray_inset}");
        assert!((gray_panel - 4.95).abs() < 0.01, "got {gray_panel}");
        assert!((gray_raised - 6.23).abs() < 0.01, "got {gray_raised}");
    }

    #[test]
    fn uinv11_declared_pairs_cover_every_view_module() {
        let expected_views = [
            "workspace",
            "chrome::title_bar",
            "chrome::menu_bar",
            "chrome::toolbar",
            "parts::picker",
            "chrome::tab_strip",
            "panels",
            "status_bar",
            "readout",
            "toast",
            "instruments::strip",
            "instruments::layer",
            "widgets::button",
            "widgets::text_field",
            "widgets::tooltip",
            "widgets::splitter",
            "dialogs::unsaved",
            "dialogs::error",
            "dialogs::prefs",
            "dialogs::shortcuts",
            "dialogs::about",
            "recovery",
            "home::mod",
            "home::sidebar",
            "home::cards",
            "first_boot",
            "approval",
        ];
        for view in expected_views {
            assert!(
                DECLARED_CONTRAST_PAIRS.iter().any(|pair| pair.view == view),
                "missing contrast declaration for view module `{view}`"
            );
        }
    }

    #[test]
    fn uinv11_all_declared_pairs_meet_contrast_in_both_themes() {
        let failures = check_contrast_pairs(DECLARED_CONTRAST_PAIRS);
        assert!(
            failures.is_empty(),
            "UINV11: contrast check failed for {} declared pair(s):\n{}",
            failures.len(),
            failures
                .iter()
                .map(|f| format!(
                    "  [{}] {} ({}) — {} on {} ({:?}) = {:.3}:1 < {:.1}:1",
                    f.theme_name,
                    f.view,
                    f.element,
                    f.fg_label,
                    f.bg_label,
                    f.kind,
                    f.ratio,
                    f.min_ratio
                ))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn uinv11_rejects_failing_contrast_pairs() {
        // 1. text/muted on bg/panel fails 4.5:1 in both Graphite (~3.57) and Gray (~2.70).
        let muted_text = [ContrastPair::text(
            "probe",
            "muted text on panel",
            ThemeToken::TextMuted,
            ThemeToken::BgPanel,
        )];
        let failures = check_contrast_pairs(&muted_text);
        assert_eq!(failures.len(), 2);
        assert_eq!(failures[0].theme_name, "Graphite");
        assert_eq!(failures[1].theme_name, "Gray");

        // 2. text/secondary on bg/backdrop and bg/inset passes Graphite but fails Gray (< 4.5:1).
        let gray_secondary_failures = [
            ContrastPair::text(
                "probe",
                "secondary on backdrop",
                ThemeToken::TextSecondary,
                ThemeToken::BgBackdrop,
            ),
            ContrastPair::text(
                "probe",
                "secondary on inset",
                ThemeToken::TextSecondary,
                ThemeToken::BgInset,
            ),
        ];
        let failures = check_contrast_pairs(&gray_secondary_failures);
        assert_eq!(failures.len(), 2);
        assert!(failures.iter().all(|f| f.theme_name == "Gray"));

        // 3. text/muted icon on bg/panel passes Graphite (>= 3.0) but fails Gray (~2.70 < 3.0).
        let muted_icon = [ContrastPair::icon(
            "probe",
            "muted icon on panel",
            ThemeToken::TextMuted,
            ThemeToken::BgPanel,
        )];
        let failures = check_contrast_pairs(&muted_icon);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].theme_name, "Gray");
        assert!(failures[0].ratio < 3.0);

        // 4. Alpha-blended foreground that drops below threshold is rejected.
        let translucent_fg = [ContrastPair {
            view: "probe",
            element: "translucent text",
            fg: ColorLayer::Alpha {
                token: ThemeToken::TextPrimary,
                opacity: 0.25,
            },
            bg: ColorLayer::Token(ThemeToken::BgPanel),
            kind: ContrastKind::Text,
        }];
        let failures = check_contrast_pairs(&translucent_fg);
        assert_eq!(failures.len(), 2);
        assert!(failures.iter().all(|f| f.ratio < 4.5));
    }
}

#[cfg(test)]
mod utc_theme {
    //! `UTC-theme` (ui-plan.md section 8): switch Graphite, Gray, Match system with the system
    //! dark. Every shown view re-renders once per switch, each shown sheet paints once, a
    //! hidden tab's sheet takes the theme when it becomes active, and the state afterwards is
    //! that of a fresh start in the theme. The pixel half is `tests/theme_golden.rs`.
    //!
    //! The pinned GPUI does not let another crate change the test window's appearance (it
    //! reports light), so a dark system is passed to [`follow_appearance`], which is all the
    //! shell's `observe_window_appearance` callback does with `Window::appearance`.

    use super::*;
    use crate::{
        Shell, Workspace,
        actions::{
            InstrumentKind, Quit, SetTheme, ShowHome, ToggleInstrument, ToggleResults,
            ToggleSpreadsheet, ToggleToolbox,
        },
        keymap,
        panels::Panel,
        persist::Prefs,
        shell::{Screen, test_support::*},
        toast::ToastKind,
        workspace::PrefsPath,
    };
    use gpui::{AppContext as _, TestAppContext, VisualTestContext, px, size};
    use omnia_canvas::OverlayView;
    use std::{fs, path::PathBuf};

    const FRAME: InstrumentKind = InstrumentKind::FunctionGenerator;

    fn switch(cx: &mut VisualTestContext, choice: ThemeChoice) {
        cx.dispatch_action(SetTheme { choice });
        cx.run_until_parked();
    }

    /// Dispatches an action on the test window without draining the background executor,
    /// so tests can verify close/Quit flush behavior while `saved_rev < latest_rev`.
    fn dispatch_without_draining(cx: &mut VisualTestContext, action: impl gpui::Action) {
        cx.update(|window, cx| window.dispatch_action(action.boxed_clone(), cx));
    }

    fn system_turns(cx: &mut VisualTestContext, appearance: WindowAppearance) {
        cx.update(|_, cx| follow_appearance(appearance, cx));
        cx.run_until_parked();
    }

    fn active_canvas(h: &H, cx: &mut VisualTestContext) -> Entity<SheetCanvas> {
        cx.update(|_, cx| h.workspace.read(cx).canvas().unwrap().clone())
    }

    fn overlay(canvas: &Entity<SheetCanvas>, cx: &mut VisualTestContext) -> Entity<OverlayView> {
        cx.update(|_, cx| canvas.read(cx).overlay().expect("a mounted gesture owner"))
    }

    fn sheet_theme(canvas: &Entity<SheetCanvas>, cx: &mut VisualTestContext) -> &'static Theme {
        let overlay = overlay(canvas, cx);
        cx.update(|_, cx| overlay.read(cx).theme())
    }

    fn sheet_paints(canvas: &Entity<SheetCanvas>, cx: &mut VisualTestContext) -> u64 {
        let overlay = overlay(canvas, cx);
        cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx))
    }

    /// Opens every shell view a workspace can show at once: both docks, a floating frame, a
    /// toast, and a second tab so one document is hidden.
    fn open_everything(cx: &mut TestAppContext) -> (H, &mut VisualTestContext) {
        let (h, cx) = open(cx);
        cx.dispatch_action(ToggleToolbox);
        cx.dispatch_action(ToggleSpreadsheet);
        cx.dispatch_action(ToggleResults);
        cx.dispatch_action(ToggleInstrument { kind: FRAME });
        cx.run_until_parked();
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.new_document(window, cx);
                ws.push_toast(ToastKind::Info, "A toast", None, cx);
            })
        });
        cx.run_until_parked();
        (h, cx)
    }

    /// Render counts of every shown shell view on the workspace screen, and the shown sheet's
    /// canvas renders, overlay renders and paints.
    fn counts(h: &H, cx: &mut VisualTestContext) -> Vec<(&'static str, u64)> {
        let canvas = active_canvas(h, cx);
        cx.update(|_, cx| {
            let shell = h.shell.read(cx);
            let ws = h.workspace.read(cx);
            let toolbar = ws.toolbar().unwrap().read(cx);
            let layer = ws.instrument_layer().unwrap().read(cx);
            let overlay = canvas.read(cx).overlay().unwrap();
            let overlay = overlay.read(cx);
            let panel = |panel| ws.panel(panel).unwrap().read(cx).render_count();
            vec![
                ("shell", shell.render_count()),
                ("modal layer", shell.modal_layer().read(cx).render_count()),
                ("workspace", ws.render_count()),
                ("title bar", ws.title_bar().unwrap().read(cx).render_count()),
                ("menu bar", ws.menu_bar().unwrap().read(cx).render_count()),
                ("toolbar", toolbar.render_count()),
                ("part picker", toolbar.picker().read(cx).render_count()),
                (
                    "instrument strip",
                    ws.instrument_strip().unwrap().read(cx).render_count(),
                ),
                ("instrument layer", layer.render_count()),
                (
                    "instrument frame",
                    layer.frame_render_count(FRAME, cx).unwrap(),
                ),
                ("toasts", ws.toast_layer().unwrap().read(cx).render_count()),
                ("tab strip", ws.tab_strip().unwrap().read(cx).render_count()),
                ("toolbox", panel(Panel::Toolbox)),
                ("spreadsheet", panel(Panel::Spreadsheet)),
                ("results", panel(Panel::Results)),
                (
                    "status bar",
                    ws.status_bar().unwrap().read(cx).render_count(),
                ),
                ("readouts", ws.readouts().unwrap().read(cx).render_count()),
                ("sheet canvas", canvas.read(cx).render_count()),
                ("sheet overlay", overlay.overlay_render_count()),
                ("sheet paint", overlay.sheet_paint_count(cx)),
            ]
        })
    }

    fn assert_each_rose_by(
        before: &[(&'static str, u64)],
        after: &[(&'static str, u64)],
        by: u64,
        step: &str,
    ) {
        let wrong: Vec<_> = before
            .iter()
            .zip(after)
            .filter(|((_, before), (_, after))| after - before != by)
            .map(|((name, before), (_, after))| format!("{name}: {}", after - before))
            .collect();
        assert!(
            wrong.is_empty(),
            "{step}: expected {by} each, got {wrong:?}"
        );
    }

    /// What holds a theme after a switch: the global, the menus' checked entry, the status
    /// views and the shown sheet.
    fn theme_state(
        h: &H,
        cx: &mut VisualTestContext,
    ) -> (ActiveTheme, ThemeChoice, [&'static Theme; 3]) {
        let canvas = active_canvas(h, cx);
        let sheet = sheet_theme(&canvas, cx);
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            (
                *cx.global::<ActiveTheme>(),
                ws.command_state().unwrap().read(cx).theme,
                [
                    ws.status_bar().unwrap().read(cx).theme(),
                    ws.readouts().unwrap().read(cx).theme(),
                    sheet,
                ],
            )
        })
    }

    /// A shell started with `choice` already active, the window's system then turning dark.
    fn fresh_start(
        choice: ThemeChoice,
        cx: &mut TestAppContext,
    ) -> (ActiveTheme, ThemeChoice, [&'static Theme; 3]) {
        cx.update(|cx| cx.set_global(ActiveTheme::new(choice)));
        let (h, cx) = open(cx);
        system_turns(cx, WindowAppearance::Dark);
        theme_state(&h, cx)
    }

    #[gpui::test]
    fn utc_theme_each_view_renders_and_each_shown_sheet_paints_once_per_switch(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open_everything(cx);
        // The system is dark; a named theme ignores it, so nothing draws.
        let before = counts(&h, cx);
        system_turns(cx, WindowAppearance::Dark);
        assert_each_rose_by(&before, &counts(&h, cx), 0, "dark system under Graphite");

        let documents = cx.update(|_, cx| h.workspace.read(cx).documents().to_vec());
        let [first, second] = &documents[..] else {
            panic!("two documents");
        };
        let (first, second) = cx.update(|_, cx| {
            (
                first.read(cx).canvas().clone(),
                second.read(cx).canvas().clone(),
            )
        });
        assert_eq!(active_canvas(&h, cx), second);
        let hidden_paints = sheet_paints(&first, cx);

        // Graphite -> Gray.
        let before = counts(&h, cx);
        switch(cx, ThemeChoice::Gray);
        assert_each_rose_by(&before, &counts(&h, cx), 1, "Graphite -> Gray");
        let gray = (
            ActiveTheme::new(ThemeChoice::Gray),
            ThemeChoice::Gray,
            [&GRAY; 3],
        );
        assert_eq!(theme_state(&h, cx), gray);
        // D7, UD13: the hidden tab's sheet neither paints nor changes.
        assert_eq!(sheet_paints(&first, cx), hidden_paints);
        assert!(std::ptr::eq(sheet_theme(&first, cx), &GRAPHITE));

        // It takes the theme, in one paint, when it becomes active.
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.activate(0, window, cx)));
        cx.run_until_parked();
        assert!(std::ptr::eq(sheet_theme(&first, cx), &GRAY));
        assert_eq!(sheet_paints(&first, cx), hidden_paints + 1);

        // Gray -> Match system, the system dark: Graphite.
        let hidden_paints = sheet_paints(&second, cx);
        let before = counts(&h, cx);
        switch(cx, ThemeChoice::System);
        assert_each_rose_by(&before, &counts(&h, cx), 1, "Gray -> Match system");
        let system = (
            ActiveTheme::in_appearance(ThemeChoice::System, WindowAppearance::Dark),
            ThemeChoice::System,
            [&GRAPHITE; 3],
        );
        assert_eq!(theme_state(&h, cx), system);
        assert_eq!(sheet_paints(&second, cx), hidden_paints);
        assert!(std::ptr::eq(sheet_theme(&second, cx), &GRAY));

        // Following the system, each change of it is a switch like any other.
        let before = counts(&h, cx);
        system_turns(cx, WindowAppearance::Light);
        assert_each_rose_by(&before, &counts(&h, cx), 1, "system turns light");
        let before = counts(&h, cx);
        system_turns(cx, WindowAppearance::VibrantLight);
        assert_each_rose_by(&before, &counts(&h, cx), 0, "light to vibrant light");
        let before = counts(&h, cx);
        system_turns(cx, WindowAppearance::Dark);
        assert_each_rose_by(&before, &counts(&h, cx), 1, "system turns dark");

        // A preference change that keeps the theme re-renders no cached view and paints no
        // sheet; it only moves the menus' check mark. The uncached root and workspace render
        // with any drawn frame (UG19).
        let before = counts(&h, cx);
        switch(cx, ThemeChoice::Graphite);
        let after = counts(&h, cx);
        for ((name, before), (_, after)) in before.iter().zip(&after) {
            let allowed = u64::from(matches!(*name, "shell" | "workspace"));
            assert!(
                after - before <= allowed,
                "Match system -> Graphite: {name}"
            );
        }
        assert_eq!(theme_state(&h, cx).1, ThemeChoice::Graphite);

        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.activate(1, window, cx)));
        cx.run_until_parked();
        assert!(std::ptr::eq(sheet_theme(&second, cx), &GRAPHITE));
        assert_eq!(sheet_paints(&second, cx), hidden_paints + 1);
    }

    #[gpui::test]
    fn utc_theme_state_after_switching_equals_a_fresh_start_gray(cx: &mut TestAppContext) {
        let (h, vcx) = open(cx);
        switch(vcx, ThemeChoice::Gray);
        let switched = theme_state(&h, vcx);
        assert_eq!(switched, fresh_start(ThemeChoice::Gray, cx));
    }

    #[gpui::test]
    fn utc_theme_state_after_switching_equals_a_fresh_start_system(cx: &mut TestAppContext) {
        let (h, vcx) = open(cx);
        switch(vcx, ThemeChoice::Gray);
        system_turns(vcx, WindowAppearance::Dark);
        switch(vcx, ThemeChoice::System);
        let switched = theme_state(&h, vcx);
        assert_eq!(switched, fresh_start(ThemeChoice::System, cx));
    }

    /// UG12: a shell opened while the preference is `System` reads `Window::appearance`
    /// (light on the test platform), including for the sheet built before the window's shell.
    #[gpui::test]
    fn ud13_system_reads_the_window_appearance_at_launch(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(ActiveTheme::new(ThemeChoice::System)));
        let (h, cx) = open(cx);
        assert_eq!(
            theme_state(&h, cx),
            (
                ActiveTheme::in_appearance(ThemeChoice::System, WindowAppearance::Light),
                ThemeChoice::System,
                [&GRAY; 3],
            )
        );
    }

    #[gpui::test]
    fn utc_theme_on_home_each_shown_view_renders_once_and_the_sheet_follows(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        cx.dispatch_action(ShowHome);
        cx.run_until_parked();
        let home = cx.update(|_, cx| {
            let shell = h.shell.read(cx);
            assert!(matches!(shell.screen(), Screen::Home(_)));
            shell.home().clone()
        });
        let home_counts = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let view = home.read(cx);
                vec![
                    ("shell", h.shell.read(cx).render_count()),
                    (
                        "modal layer",
                        h.shell.read(cx).modal_layer().read(cx).render_count(),
                    ),
                    ("home", view.render_count()),
                    ("title bar", view.title_bar().read(cx).render_count()),
                    ("menu bar", view.menu_bar().read(cx).render_count()),
                ]
            })
        };
        let hidden_paints = sheet_paints(&h.canvas, cx);
        let before = home_counts(cx);
        switch(cx, ThemeChoice::Gray);
        assert_each_rose_by(&before, &home_counts(cx), 1, "Gray on Home");
        assert_eq!(sheet_paints(&h.canvas, cx), hidden_paints);

        cx.update(|window, cx| {
            h.shell
                .update(cx, |shell, cx| shell.show_workspace(window, cx))
        });
        cx.run_until_parked();
        assert_eq!(sheet_paints(&h.canvas, cx), hidden_paints + 1);
        assert_eq!(theme_state(&h, cx).2, [&GRAY; 3]);
    }

    #[gpui::test]
    fn utc_theme_on_first_boot_the_screen_renders_once_per_switch(cx: &mut TestAppContext) {
        cx.update(ActiveTheme::install);
        let (shell, cx) = cx.add_window_view(|window, cx| {
            let workspace = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
            Shell::new_on_first_boot(workspace, None, window, cx)
        });
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.run_until_parked();
        system_turns(cx, WindowAppearance::Dark);
        let first_boot = cx.update(|_, cx| shell.read(cx).first_boot().unwrap().clone());
        let screen_counts = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                vec![
                    ("shell", shell.read(cx).render_count()),
                    (
                        "modal layer",
                        shell.read(cx).modal_layer().read(cx).render_count(),
                    ),
                    ("first boot", first_boot.read(cx).render_count()),
                ]
            })
        };
        for (choice, expected) in [(ThemeChoice::Gray, &GRAY), (ThemeChoice::System, &GRAPHITE)] {
            let before = screen_counts(cx);
            cx.update(|_, cx| first_boot.update(cx, |fb, cx| fb.set_theme_choice(choice, cx)));
            cx.run_until_parked();
            assert_each_rose_by(&before, &screen_counts(cx), 1, "First boot");
            cx.update(|_, cx| assert!(std::ptr::eq(theme(cx), expected)));
        }
        // View > Theme is disabled on First boot (UINV5).
        switch(cx, ThemeChoice::Gray);
        cx.update(|_, cx| assert_eq!(cx.global::<ActiveTheme>().choice, ThemeChoice::System));
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("omnia-u32-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// UD13, UD14: View > Theme and Preferences are one preference, applied at once and
    /// written to `prefs.ron`; an open dialog follows the theme with the rest.
    #[gpui::test]
    fn ud14_view_theme_and_preferences_share_one_stored_choice(cx: &mut TestAppContext) {
        let dir = TempDir::new("prefs");
        let prefs_path = dir.0.join("prefs.ron");
        cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(Prefs::default());
            ActiveTheme::install(cx);
            cx.bind_keys(keymap::default_bindings());
        });
        let (shell, cx) = cx.add_window_view(|window, cx| {
            let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
            Shell::new(workspace, window, cx)
        });
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.run_until_parked();

        // View > Theme > Gray, from the drawn menu.
        keys(cx, "alt-v");
        click_on(cx, "menu-sub-theme");
        click_on(cx, "menu-item-view.theme.gray");
        cx.update(|_, cx| {
            assert_eq!(
                *cx.global::<ActiveTheme>(),
                ActiveTheme::new(ThemeChoice::Gray)
            );
            assert_eq!(cx.global::<Prefs>().theme, ThemeChoice::Gray);
        });
        assert_eq!(Prefs::load(&prefs_path).unwrap().theme, ThemeChoice::Gray);

        // Preferences opens on that choice, and its own choice applies at once.
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| shell.open_preferences_dialog(window, cx))
        });
        cx.run_until_parked();
        click_on(cx, "dialog-prefs-theme-graphite");
        let state = cx.update(|_, cx| {
            assert_eq!(cx.global::<Prefs>().theme, ThemeChoice::Graphite);
            let ws = shell.read(cx).workspace().unwrap().read(cx);
            (
                *cx.global::<ActiveTheme>(),
                ws.command_state().unwrap().read(cx).theme,
                ws.canvas().unwrap().read(cx).overlay().unwrap(),
            )
        });
        assert_eq!(state.0, ActiveTheme::new(ThemeChoice::Graphite));
        assert_eq!(state.1, ThemeChoice::Graphite);
        cx.update(|_, cx| assert!(std::ptr::eq(state.2.read(cx).theme(), &GRAPHITE)));
        assert_eq!(
            Prefs::load(&prefs_path).unwrap().theme,
            ThemeChoice::Graphite
        );

        // Match system with the dialog open: the dialog and its layer follow once each.
        click_on(cx, "dialog-prefs-theme-system");
        let dialog_counts = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let modal = shell.read(cx).modal_layer().read(cx);
                let dialog = modal
                    .active_dialog()
                    .unwrap()
                    .clone()
                    .downcast::<crate::dialogs::PreferencesDialog>()
                    .unwrap();
                vec![
                    ("modal layer", modal.render_count()),
                    ("preferences", dialog.read(cx).render_count()),
                ]
            })
        };
        let before = dialog_counts(cx);
        system_turns(cx, WindowAppearance::Dark);
        assert_each_rose_by(&before, &dialog_counts(cx), 1, "dark system, dialog open");
        cx.update(|_, cx| assert!(std::ptr::eq(theme(cx), &GRAPHITE)));
    }

    /// `Quit` immediately after a theme change (`SetTheme` -> `Quit` without waiting for the
    /// background save task) flushes the updated preference synchronously before removing the window,
    /// while quitting without changing preferences leaves an absent or unreadable `prefs.ron`
    /// untouched (`UD10`, `UD14`).
    #[gpui::test]
    fn ud14_quit_immediately_after_theme_switch_persists_latest_choice(cx: &mut TestAppContext) {
        let dir = TempDir::new("quit-flush");
        let prefs_path = dir.0.join("prefs.ron");
        cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(Prefs::default());
            ActiveTheme::install(cx);
            cx.bind_keys(keymap::default_bindings());
        });
        let (_shell, cx) = cx.add_window_view(|window, cx| {
            let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
            Shell::new(workspace, window, cx)
        });
        cx.run_until_parked();

        // Dispatch `SetTheme` without draining, verify save is still pending, then immediately `Quit`.
        let (_io_lock, latest_rev, saved_rev) =
            cx.update(|_, cx| crate::shell::prefs_saver_handles(cx));
        dispatch_without_draining(
            cx,
            SetTheme {
                choice: ThemeChoice::Gray,
            },
        );
        assert_eq!(
            latest_rev.load(std::sync::atomic::Ordering::Acquire),
            1,
            "SetTheme must schedule revision 1"
        );
        assert_eq!(
            saved_rev.load(std::sync::atomic::Ordering::Acquire),
            0,
            "background save must still be pending before Quit"
        );
        assert!(
            !prefs_path.exists(),
            "prefs.ron must not exist yet before Quit flush"
        );
        dispatch_without_draining(cx, Quit);
        assert!(
            cx.windows().is_empty(),
            "Quit with clean sheet must close the window"
        );
        assert_eq!(
            saved_rev.load(std::sync::atomic::Ordering::Acquire),
            1,
            "Quit must flush revision 1 synchronously before draining"
        );
        assert_eq!(
            Prefs::load(&prefs_path)
                .expect("prefs.ron flushed synchronously on Quit")
                .theme,
            ThemeChoice::Gray
        );
    }

    /// Quitting without changing preferences leaves an unreadable `prefs.ron` untouched (`UD10`).
    #[gpui::test]
    fn ud10_quit_without_prefs_change_leaves_unreadable_prefs_untouched(cx: &mut TestAppContext) {
        let dir_bad = TempDir::new("quit-untouched");
        let bad_path = dir_bad.0.join("prefs.ron");
        let bad_contents = "Prefs(not_valid_ron";
        fs::write(&bad_path, bad_contents).unwrap();
        cx.update(|cx| {
            cx.set_global(PrefsPath(bad_path.clone()));
            cx.set_global(Prefs::default());
            ActiveTheme::install(cx);
            cx.bind_keys(keymap::default_bindings());
        });
        let (_shell, cx) = cx.add_window_view(|window, cx| {
            let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
            Shell::new(workspace, window, cx)
        });
        cx.run_until_parked();
        cx.dispatch_action(Quit);
        assert!(cx.windows().is_empty());
        assert_eq!(
            fs::read_to_string(&bad_path).unwrap(),
            bad_contents,
            "Quit without a preference change must leave existing prefs.ron untouched"
        );
    }

    /// An older background save cannot overwrite a newer `Quit` flush, whether the older save runs
    /// after `Quit` already flushed or was already holding the I/O lock when the newer preference
    /// flushed (`UD14`).
    #[gpui::test]
    fn ud14_older_background_save_cannot_overwrite_quit_flush(cx: &mut TestAppContext) {
        use std::sync::{
            atomic::{AtomicU64, Ordering},
            mpsc,
        };

        let dir = TempDir::new("older-bg-save");
        let prefs_path = dir.0.join("prefs.ron");
        cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(Prefs::default());
            ActiveTheme::install(cx);
            cx.bind_keys(keymap::default_bindings());
        });
        let (_shell, cx) = cx.add_window_view(|window, cx| {
            let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
            Shell::new(workspace, window, cx)
        });
        cx.run_until_parked();

        // Case A: Gray (`rev 1`) queued, immediately followed by Graphite (`rev 2`) + `Quit`
        // without draining the executor in between.
        let (io_lock, latest_rev, saved_rev) =
            cx.update(|_, cx| crate::shell::prefs_saver_handles(cx));
        dispatch_without_draining(
            cx,
            SetTheme {
                choice: ThemeChoice::Gray,
            },
        );
        dispatch_without_draining(
            cx,
            SetTheme {
                choice: ThemeChoice::Graphite,
            },
        );
        assert_eq!(latest_rev.load(Ordering::Acquire), 2);
        assert_eq!(saved_rev.load(Ordering::Acquire), 0);
        assert!(
            !prefs_path.exists(),
            "background writes must still be pending before Quit flush"
        );
        dispatch_without_draining(cx, Quit);
        assert!(cx.windows().is_empty());
        assert_eq!(saved_rev.load(Ordering::Acquire), 2);
        assert_eq!(
            Prefs::load(&prefs_path).unwrap().theme,
            ThemeChoice::Graphite
        );

        let gray_prefs = Prefs {
            theme: ThemeChoice::Gray,
            ..Prefs::default()
        };
        let stale_wrote = crate::shell::write_prefs_revision_locked(
            1,
            &prefs_path,
            &gray_prefs,
            &io_lock,
            &latest_rev,
            &saved_rev,
        )
        .unwrap();
        assert!(
            !stale_wrote,
            "older revision must be skipped after Quit flush"
        );
        cx.run_until_parked();
        assert_eq!(
            Prefs::load(&prefs_path).unwrap().theme,
            ThemeChoice::Graphite
        );

        // Case B: older `rev 1` (Gray) already holds `io_lock` when `rev 2` (Graphite) tries to
        // write; pause each writer inside its save callback and probe `io_lock.try_lock()` from
        // the coordinator, always releasing and joining both threads before asserting.
        let dir_inflight = TempDir::new("older-inflight-save");
        let inflight_path = dir_inflight.0.join("prefs.ron");
        let lock = std::sync::Mutex::new(());
        let latest = AtomicU64::new(1);
        let saved = AtomicU64::new(0);
        let t1_in_write = std::sync::atomic::AtomicBool::new(false);
        let t1_done_save = std::sync::atomic::AtomicBool::new(false);
        let t1_saw_overlap = std::sync::atomic::AtomicBool::new(false);
        let t2_entered = std::sync::atomic::AtomicBool::new(false);
        let graphite_prefs = Prefs::default();

        let lock_ref = &lock;
        let latest_ref = &latest;
        let saved_ref = &saved;
        let t1_in_write_ref = &t1_in_write;
        let t1_done_save_ref = &t1_done_save;
        let t1_saw_overlap_ref = &t1_saw_overlap;
        let t2_entered_ref = &t2_entered;
        let gray_ref = &gray_prefs;
        let graphite_ref = &graphite_prefs;
        let path_ref = &inflight_path;

        let (t1_res, t2_res, t1_held_lock, t2_held_lock, t2_entry) = std::thread::scope(|scope| {
            let (t1_writing_tx, t1_writing_rx) = mpsc::channel();
            let (t1_release_tx, t1_release_rx) = mpsc::channel();
            let (t2_writing_tx, t2_writing_rx) = mpsc::channel();
            let (t2_release_tx, t2_release_rx) = mpsc::channel();

            let t1 = scope.spawn(move || {
                crate::shell::write_prefs_revision_locked_with(
                    1,
                    path_ref,
                    gray_ref,
                    lock_ref,
                    latest_ref,
                    saved_ref,
                    |p, s| {
                        t1_in_write_ref.store(true, Ordering::SeqCst);
                        let _ = t1_writing_tx.send(());
                        let _ = t1_release_rx.recv();
                        let overlap = t2_entered_ref.load(Ordering::SeqCst);
                        let res = s.save(p);
                        t1_in_write_ref.store(false, Ordering::SeqCst);
                        t1_done_save_ref.store(true, Ordering::SeqCst);
                        t1_saw_overlap_ref.store(overlap, Ordering::SeqCst);
                        res
                    },
                )
            });

            let t1_entered = t1_writing_rx.recv().is_ok();
            let t1_held_lock = t1_entered
                && matches!(
                    lock_ref.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                );
            latest_ref.store(2, Ordering::Release);

            let t2 = scope.spawn(move || {
                crate::shell::write_prefs_revision_locked_with(
                    2,
                    path_ref,
                    graphite_ref,
                    lock_ref,
                    latest_ref,
                    saved_ref,
                    |p, s| {
                        t2_entered_ref.store(true, Ordering::SeqCst);
                        let saw_t1_active = t1_in_write_ref.load(Ordering::SeqCst);
                        let saw_t1_done = t1_done_save_ref.load(Ordering::SeqCst);
                        let _ = t2_writing_tx.send((saw_t1_active, saw_t1_done));
                        let _ = t2_release_rx.recv();
                        s.save(p)
                    },
                )
            });

            let _ = t1_release_tx.send(());
            let t2_entry = t2_writing_rx.recv().ok();
            let t2_held_lock = t2_entry.is_some()
                && matches!(
                    lock_ref.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                );
            let _ = t2_release_tx.send(());
            let t1_res = t1.join().unwrap();
            let t2_res = t2.join().unwrap();
            (t1_res, t2_res, t1_held_lock, t2_held_lock, t2_entry)
        });

        assert!(
            t1_held_lock,
            "older writer must hold io_lock while save callback is paused"
        );
        assert!(
            t2_held_lock,
            "newer writer must hold io_lock while save callback is paused"
        );
        assert!(
            !t1_saw_overlap.load(Ordering::SeqCst),
            "older writer observed concurrent newer writer inside save"
        );
        assert_eq!(
            t2_entry,
            Some((false, true)),
            "newer writer must enter only after older save finished"
        );
        assert!(t1_res.unwrap());
        assert!(t2_res.unwrap());
        assert_eq!(saved.load(Ordering::Acquire), 2);
        assert_eq!(
            Prefs::load(&inflight_path).unwrap().theme,
            ThemeChoice::Graphite
        );
    }

    /// Two open windows serialize preference writes through one app-scoped coordinator so one
    /// window completing or closing never clears another window's pending preference change
    /// (`UD14`).
    #[gpui::test]
    fn ud14_two_windows_serialize_saves_without_clearing_other_windows_pending_change(
        cx: &mut TestAppContext,
    ) {
        use std::sync::atomic::Ordering;

        let dir = TempDir::new("two-windows-prefs");
        let prefs_path = dir.0.join("prefs.ron");
        cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(Prefs::default());
            ActiveTheme::install(cx);
            cx.bind_keys(keymap::default_bindings());
        });
        let win_a = cx.add_window(|window, cx| {
            let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
            Shell::new(workspace, window, cx)
        });
        let win_b = cx.add_window(|window, cx| {
            let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
            Shell::new(workspace, window, cx)
        });

        // Park once for initial window setup, then dispatch both switches without draining.
        cx.run_until_parked();
        let (io_lock, latest_rev, saved_rev) = cx.update(crate::shell::prefs_saver_handles);

        // Window A switches to Gray (`rev 1`), then Window B switches to System (`rev 2`).
        {
            let mut vcx_a = VisualTestContext::from_window(win_a.into(), cx);
            dispatch_without_draining(
                &mut vcx_a,
                SetTheme {
                    choice: ThemeChoice::Gray,
                },
            );
        }
        assert_eq!(latest_rev.load(Ordering::Acquire), 1);
        assert_eq!(saved_rev.load(Ordering::Acquire), 0);
        assert!(!prefs_path.exists());

        {
            let mut vcx_b = VisualTestContext::from_window(win_b.into(), cx);
            dispatch_without_draining(
                &mut vcx_b,
                SetTheme {
                    choice: ThemeChoice::System,
                },
            );
        }
        assert_eq!(latest_rev.load(Ordering::Acquire), 2);
        assert_eq!(saved_rev.load(Ordering::Acquire), 0);
        assert!(!prefs_path.exists());

        // Even if Window A's `rev 1` runs after `rev 2` was scheduled, it is skipped.
        let stale_wrote = crate::shell::write_prefs_revision_locked(
            1,
            &prefs_path,
            &Prefs {
                theme: ThemeChoice::Gray,
                ..Prefs::default()
            },
            &io_lock,
            &latest_rev,
            &saved_rev,
        )
        .unwrap();
        assert!(!stale_wrote);
        assert!(!prefs_path.exists());

        // Closing Window A immediately flushes Window B's pending `System` (`rev 2`), not dropping it.
        {
            let mut vcx_a = VisualTestContext::from_window(win_a.into(), cx);
            assert!(vcx_a.simulate_close());
        }
        win_a
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        assert_eq!(Prefs::load(&prefs_path).unwrap().theme, ThemeChoice::System);
        assert_eq!(saved_rev.load(Ordering::Acquire), 2);

        // Window B switches to Graphite (`rev 3`) without draining (`saved_rev < latest_rev`), then
        // immediately quits and flushes `Graphite` before draining.
        {
            let mut vcx_b = VisualTestContext::from_window(win_b.into(), cx);
            dispatch_without_draining(
                &mut vcx_b,
                SetTheme {
                    choice: ThemeChoice::Graphite,
                },
            );
            assert_eq!(latest_rev.load(Ordering::Acquire), 3);
            assert_eq!(saved_rev.load(Ordering::Acquire), 2);
            assert_eq!(Prefs::load(&prefs_path).unwrap().theme, ThemeChoice::System);

            dispatch_without_draining(&mut vcx_b, Quit);
            assert_eq!(saved_rev.load(Ordering::Acquire), 3);
            assert_eq!(
                Prefs::load(&prefs_path).unwrap().theme,
                ThemeChoice::Graphite
            );
            vcx_b.run_until_parked();
        }
        assert_eq!(
            Prefs::load(&prefs_path).unwrap().theme,
            ThemeChoice::Graphite
        );
        assert!(cx.windows().is_empty());
    }

    /// UTC-theme (`10k` cadence parity): 20 consecutive theme switches matching the `600 / 30`
    /// cadence with `PrefsPath` persistence enabled increment every shown view and `sheet_paint`
    /// by exact `20` (no spurious extra refreshes from `apply_preferences_change` or
    /// `schedule_prefs_save`).
    #[gpui::test]
    fn utc_theme_twenty_switches_with_prefs_save_render_exact_twenty_times(
        cx: &mut TestAppContext,
    ) {
        let dir = TempDir::new("utc-20-switches");
        let prefs_path = dir.0.join("prefs.ron");
        cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(Prefs::default());
        });
        let (h, cx) = open_everything(cx);
        let baseline = counts(&h, cx);
        for step in 0..20 {
            let target = if step % 2 == 0 {
                ThemeChoice::Gray
            } else {
                ThemeChoice::Graphite
            };
            switch(cx, target);
        }
        assert_each_rose_by(&baseline, &counts(&h, cx), 20, "20 alternating switches");
        assert_eq!(
            Prefs::load(&prefs_path).unwrap().theme,
            ThemeChoice::Graphite
        );
    }
}
