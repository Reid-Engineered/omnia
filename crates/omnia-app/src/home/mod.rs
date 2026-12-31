//! Home screen: the unified Option B sidebar beside an inset main sheet of recent designs,
//! bundled examples, project folders and recovery cards, with search and Grid/List (`UD15`,
//! `UK8`, `UK13`, `UD12`, `UQ3`, `UQ7`).
//!
//! `HomeScreen` sits inside `Shell` when active and reuses the `Shell`-hosted
//! [`crate::key_target::KeyTargetRouter`] (UD3, UQ14) and [`crate::widgets::text_field::TextField`]
//! (`U3.1`). All colours come from [`crate::theme`] tokens (`UINV1`).

pub mod cards;
pub mod plugins;
pub mod preview;
pub(crate) mod project_list;
pub mod projects;
pub mod sidebar;

use crate::{
    actions::{CommandState, KeyContext, NewDocument, Open, OpenRecent},
    chrome::{MenuBar, TitleBar, menu_bar::HOME_MENUS, title_bar::TITLE_BAR_HEIGHT},
    key_target::{KeyTarget, KeyTargetRouter, Nav, PopoverId},
    persist::{RECENT_FILES_MAX, RecentEntry, RecentFiles},
    recovery::{self, RecoveryDir, RecoveryEntry, RecoveryOrigin},
    theme::{self, ThemeObserver},
    toast::ToastLayer,
    widgets::{
        button::no_pointer_focus,
        text_field::{TextField, TextFieldEvent},
    },
};
use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement as _, Render, SharedString, Stateful, StyleRefinement, Subscription, Window, div,
    prelude::*, px,
};
use omnia_symbols::SymbolLibrary;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::SystemTime,
};

pub use sidebar::{SIDEBAR_COLLAPSED_WIDTH, SIDEBAR_WIDTH};

/// Corner radius of the inset main sheet (`UK8`).
pub const HOME_PANEL_RADIUS: f32 = 14.0;
/// Right and bottom margin around the main sheet (`UK8` Option B: the sheet is inset 8 px into
/// the `bg/panel` window, below the 36 px menu row of the main column).
pub const HOME_EDGE_INSET: f32 = 8.0;
/// The Plugins popover as a key target (`UD3`).
pub const PLUGINS_POPOVER: PopoverId = PopoverId("home-plugins");
/// Maximum number of cards shown on the unfiltered Home grid (`UK13`, `UD15`: recovery first).
pub(crate) const MAX_HOME_GRID_RECENT: usize = 6;

/// Active navigation section in the Home sidebar (`UD15`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HomeSection {
    /// Recent designs and bundled examples (the `Recent | Examples` filter).
    #[default]
    Home,
    /// Every recent design, uncapped (`UK13`).
    Recent,
    /// Project folders derived from recent files (`UQ3`).
    Projects,
    /// The built-in `Omnia basics` library.
    Library,
}

/// The `Recent | Examples` filter of the Home section (`UK8`, `UD15`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HomeFilter {
    #[default]
    Recent,
    Examples,
}

/// Layout mode of the Home main panel (`UD15`, `UK13`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HomeViewMode {
    #[default]
    Grid,
    List,
}

/// Parent folder derived from recent file paths (`UD15`, `UQ3`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectFolder {
    pub path: PathBuf,
    pub name: SharedString,
    pub count: usize,
}

/// Bundled sample template shown in "Start from a template" when samples exist (`UD15`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateItem {
    pub id: SharedString,
    pub title: SharedString,
    pub subtitle: SharedString,
    pub icon: &'static str,
    pub bytes: &'static [u8],
    /// The analysis the example is set up for, shown as its status pill (`UK8`).
    pub badge: Option<SharedString>,
}

/// The example circuits shipped in `examples/circuits/` (checked by `release_examples.rs`),
/// offered under `Examples` and as first-run starters (`UD15`).
pub fn bundled_examples() -> Vec<TemplateItem> {
    vec![
        TemplateItem {
            id: "rc-lowpass".into(),
            title: "RC low-pass".into(),
            subtitle: "1 k\u{3a9} \u{b7} 159 nF \u{b7} \u{2212}3 dB at 1 kHz".into(),
            icon: "wave-sine",
            bytes: include_bytes!("../../../../examples/circuits/rc-lowpass.omnia"),
            badge: Some("AC sweep".into()),
        },
        TemplateItem {
            id: "resistor-bridge".into(),
            title: "Resistor bridge".into(),
            subtitle: "10 V across 1k/2k and 3k/4k".into(),
            icon: "bolt",
            bytes: include_bytes!("../../../../examples/circuits/resistor-bridge.omnia"),
            badge: Some("DC op".into()),
        },
        TemplateItem {
            id: "wien-bridge-oscillator".into(),
            title: "Wien bridge oscillator".into(),
            subtitle: "Op-amp \u{b7} 10 k\u{3a9} \u{b7} 22 nF \u{b7} ~720 Hz".into(),
            icon: "wave-sine",
            bytes: include_bytes!("../../../../examples/circuits/wien-bridge-oscillator.omnia"),
            badge: Some("Tran".into()),
        },
    ]
}

/// One recent design card/row model derived from [`RecentFiles`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentCardData {
    pub path: PathBuf,
    pub name: SharedString,
    pub folder_name: SharedString,
    pub folder_path: Option<PathBuf>,
    pub relative_time: SharedString,
    /// `None` until a design found by a project scan has been read (`UD26`).
    pub parts: Option<u32>,
    pub missing: bool,
    pub preview: Option<preview::PreviewSummary>,
    /// Whether the design is a recent file, rather than only found in a project folder.
    pub in_recent: bool,
    /// The file's modified time, for designs found by a project scan.
    pub modified: Option<SystemTime>,
}

impl RecentCardData {
    /// Opens the design; only a recent file can offer to leave Recent when that fails.
    fn open_event(&self) -> HomeEvent {
        if self.in_recent {
            HomeEvent::OpenRecent(self.path.clone())
        } else {
            HomeEvent::OpenPaths(vec![self.path.clone()])
        }
    }
}

/// One recovery card/row model derived from [`recovery::scan_recovery_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryCardData {
    pub entry: RecoveryEntry,
    pub name: SharedString,
    pub subtitle: SharedString,
    pub folder_path: Option<PathBuf>,
    pub relative_time: SharedString,
}

/// Events emitted from [`HomeScreen`] to [`crate::Shell`].
#[derive(Clone, Debug)]
pub enum HomeEvent {
    NewDesign,
    OpenPrompt,
    OpenPaths(Vec<PathBuf>),
    OpenRecent(PathBuf),
    OpenRecentIndex(usize),
    RestoreRecovery(RecoveryEntry),
    DiscardRecovery(RecoveryEntry),
    RemoveRecent(PathBuf),
    OpenTemplate(TemplateItem),
    /// Opens the New project dialog (`UD26`).
    NewProject,
    /// Asks for a folder to save as a project (`UD26`).
    AddFolder,
    /// Saves a folder as a project (`UD26`).
    AddProject(PathBuf),
    /// Forgets a saved project; its folder is left alone (`UD26`).
    RemoveProject(PathBuf),
    /// The sidebar's Settings row (`UK8`): the Preferences dialog (`UD14`).
    OpenSettings,
}

impl EventEmitter<HomeEvent> for HomeScreen {}

/// The Home screen (`UD15`, `UK8`).
pub struct HomeScreen {
    title_bar: Entity<TitleBar>,
    menu_bar: Entity<MenuBar>,
    search_field: Entity<TextField>,
    search_query: String,
    section: HomeSection,
    filter: HomeFilter,
    sidebar_collapsed: bool,
    plugins_open: bool,
    /// The router the open Plugins popover is the key target of (`UD3`, `UQ14`).
    plugins_router: Option<gpui::WeakEntity<KeyTargetRouter>>,
    library_count: usize,
    /// Preview of each template, built the first time `Examples` is drawn (`UB1`).
    template_previews: Option<Vec<Option<preview::PreviewSummary>>>,
    view_mode: HomeViewMode,
    selected_project: Option<PathBuf>,
    recent_entries: Vec<RecentCardData>,
    recent_preview_generation: u64,
    recent_preview_task: Option<gpui::Task<()>>,
    projects: Vec<ProjectFolder>,
    saved_projects: Vec<projects::SavedProject>,
    scans: projects::ScanQueue,
    real_paths: projects::RealPaths,
    open_project: projects::OpenProject,
    recovery_entries: Vec<RecoveryCardData>,
    templates: Vec<TemplateItem>,
    toast_layer: Option<Entity<ToastLayer>>,
    focus_handle: FocusHandle,
    /// Held by `Show more`, which goes away with a project's last page.
    show_more_focus: FocusHandle,
    chirp_cache: cards::ChirpCache,
    renders: u64,
    _search_subscription: Subscription,
    theme_observer: ThemeObserver,
}

impl HomeScreen {
    /// Creates a new Home screen sharing the window's `command_state` and optional `toast_layer`,
    /// immediately populating entries from globals and the recovery directory.
    pub fn new(
        command_state: Entity<CommandState>,
        toast_layer: Option<Entity<ToastLayer>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut home = Self::new_deferred(command_state, toast_layer, cx);
        home.refresh_from_globals(cx);
        home
    }

    /// Creates a Home screen without performing startup disk I/O (`UB1`); callers must call
    /// [`Self::refresh`] before presenting it (as `Shell::apply_home_state` does).
    pub(crate) fn new_deferred(
        command_state: Entity<CommandState>,
        toast_layer: Option<Entity<ToastLayer>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let library = SymbolLibrary::builtin();
        let library_count = library.len();
        let menu_bar = cx.new(|cx| MenuBar::new(command_state, library, cx).with_menus(HOME_MENUS));
        let title_bar = cx.new(|_| TitleBar::new(menu_bar.clone()).bare());
        let search_field =
            cx.new(|cx| TextField::new("Search designs", "Search\u{2026}", cx).chromeless());

        let search_subscription = cx.subscribe(
            &search_field,
            |this, field, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Changed => {
                    let next = field.read(cx).text().to_owned();
                    if this.search_query != next {
                        this.search_query = next;
                        this.project_search_changed(cx);
                        cx.notify();
                    }
                }
                TextFieldEvent::Submit => this.activate_first_visible(cx),
                TextFieldEvent::Cancel => {
                    if !this.search_query.is_empty() {
                        this.search_query.clear();
                        this.project_search_changed(cx);
                        cx.notify();
                    }
                }
            },
        );

        Self {
            title_bar,
            menu_bar,
            search_field,
            search_query: String::new(),
            section: HomeSection::Home,
            filter: HomeFilter::Recent,
            sidebar_collapsed: false,
            plugins_open: false,
            plugins_router: None,
            library_count,
            template_previews: None,
            view_mode: HomeViewMode::Grid,
            selected_project: None,
            recent_entries: Vec::new(),
            recent_preview_generation: 0,
            recent_preview_task: None,
            projects: Vec::new(),
            saved_projects: Vec::new(),
            scans: projects::ScanQueue::default(),
            real_paths: projects::RealPaths::default(),
            open_project: projects::OpenProject::default(),
            recovery_entries: Vec::new(),
            templates: Vec::new(),
            toast_layer,
            focus_handle: cx.focus_handle(),
            show_more_focus: cx.focus_handle(),
            chirp_cache: Rc::new(RefCell::new(None)),
            renders: 0,
            _search_subscription: search_subscription,
            theme_observer: ThemeObserver::default(),
        }
    }

    pub fn title_bar(&self) -> &Entity<TitleBar> {
        &self.title_bar
    }

    pub fn menu_bar(&self) -> &Entity<MenuBar> {
        &self.menu_bar
    }

    pub fn search_field(&self) -> &Entity<TextField> {
        &self.search_field
    }

    pub fn section(&self) -> HomeSection {
        self.section
    }

    pub fn view_mode(&self) -> HomeViewMode {
        self.view_mode
    }

    pub fn filter(&self) -> HomeFilter {
        self.filter
    }

    /// Whether the sidebar is the compact icon rail (`UK8`).
    pub fn sidebar_collapsed(&self) -> bool {
        self.sidebar_collapsed
    }

    /// Whether the Plugins popover is open (`UD15`).
    pub fn plugins_open(&self) -> bool {
        self.plugins_open
    }

    /// Symbols in the built-in `Omnia basics` library (the sidebar count).
    pub fn library_count(&self) -> usize {
        self.library_count
    }

    /// Collapses the sidebar to the icon rail or expands it again (`UK8`).
    pub fn set_sidebar_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        if self.sidebar_collapsed != collapsed {
            self.sidebar_collapsed = collapsed;
            cx.notify();
        }
    }

    /// Flips [`Self::sidebar_collapsed`].
    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.set_sidebar_collapsed(!self.sidebar_collapsed, cx);
    }

    /// Opens the Plugins popover (`UD15`) and makes it the window's key target, so Esc
    /// (`NavCancel`) closes it without moving GPUI focus (`UD3`, `UQ14`, `UINV12`).
    pub fn open_plugins(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.plugins_open {
            return;
        }
        self.plugins_open = true;
        if let Some(router) = KeyTargetRouter::for_window(window, cx) {
            let home = cx.weak_entity();
            router.update(cx, |router, _| {
                router.open(
                    KeyTarget::Popover(PLUGINS_POPOVER),
                    home.clone(),
                    Rc::new(move |nav, _, cx| {
                        if nav == Nav::Cancel {
                            let _ = home.update(cx, |home, cx| home.close_plugins(cx));
                        }
                    }),
                )
            });
            self.plugins_router = Some(router.downgrade());
        }
        cx.notify();
    }

    /// Closes the Plugins popover and returns the key target to where it was.
    pub fn close_plugins(&mut self, cx: &mut Context<Self>) {
        if !self.plugins_open {
            return;
        }
        self.plugins_open = false;
        if let Some(router) = self.plugins_router.take().and_then(|r| r.upgrade()) {
            router.update(cx, |router, _| {
                router.close(KeyTarget::Popover(PLUGINS_POPOVER))
            });
        }
        cx.notify();
    }

    /// Switches the `Recent | Examples` filter (`UK8`).
    pub fn set_filter(&mut self, filter: HomeFilter, cx: &mut Context<Self>) {
        if self.filter != filter || self.section != HomeSection::Home {
            self.filter = filter;
            self.section = HomeSection::Home;
            cx.notify();
        }
    }

    /// The template previews, built once on first use (`UB1`: no parsing at startup).
    pub(crate) fn ensure_template_previews(&mut self) {
        if self.template_previews.as_ref().map(Vec::len) != Some(self.templates.len()) {
            let library = SymbolLibrary::builtin();
            self.template_previews = Some(
                self.templates
                    .iter()
                    .map(|tpl| {
                        crate::files::load_doc_from_bytes(tpl.bytes, &library)
                            .ok()
                            .and_then(|doc| preview::PreviewSummary::from_doc(&doc))
                    })
                    .collect(),
            );
        }
    }

    /// The templates whose title or subtitle contains the search query (all of them with no
    /// query), with their index in [`Self::templates`].
    pub(crate) fn matching_templates(&self) -> impl Iterator<Item = (usize, &TemplateItem)> {
        let query = self.search_query.trim().to_ascii_lowercase();
        self.templates.iter().enumerate().filter(move |(_, tpl)| {
            query.is_empty()
                || tpl.title.to_ascii_lowercase().contains(&query)
                || tpl.subtitle.to_ascii_lowercase().contains(&query)
        })
    }

    /// The preview of template `idx`, once [`Self::ensure_template_previews`] has run.
    pub(crate) fn template_preview(&self, idx: usize) -> Option<&preview::PreviewSummary> {
        self.template_previews.as_ref()?.get(idx)?.as_ref()
    }

    pub fn selected_project(&self) -> Option<&Path> {
        self.selected_project.as_deref()
    }

    pub fn recent_entries(&self) -> &[RecentCardData] {
        &self.recent_entries
    }

    pub fn recovery_entries(&self) -> &[RecoveryCardData] {
        &self.recovery_entries
    }

    /// Folders of recent files that are not in a saved project (`UD26`).
    pub fn projects(&self) -> &[ProjectFolder] {
        &self.projects
    }

    pub fn templates(&self) -> &[TemplateItem] {
        &self.templates
    }

    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// Sets bundled sample templates (`UD15`); empty hides the template row.
    pub fn set_templates(&mut self, templates: Vec<TemplateItem>, cx: &mut Context<Self>) {
        self.templates = templates;
        self.template_previews = None;
        cx.notify();
    }

    /// Closes any open menu popover on Home's menu bar (`UD2`) and the Plugins popover.
    pub(crate) fn close_overlays(&mut self, cx: &mut Context<Self>) {
        self.close_plugins(cx);
        self.menu_bar.update(cx, |bar, cx| bar.close(cx));
    }

    /// Refreshes recent files, project folders, and unlocked recovery entries from globals/disk.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_from_globals(cx);
        cx.notify();
    }

    /// Removes a discarded recovery entry immediately while background deletion finishes.
    pub(crate) fn remove_recovery_entry(&mut self, id: &str, cx: &mut Context<Self>) {
        let before = self.recovery_entries.len();
        self.recovery_entries.retain(|card| card.entry.id != id);
        if self.recovery_entries.len() != before {
            cx.notify();
        }
    }

    /// Switches between [`HomeViewMode::Grid`] and [`HomeViewMode::List`].
    pub fn set_view_mode(&mut self, mode: HomeViewMode, cx: &mut Context<Self>) {
        if self.view_mode != mode {
            self.view_mode = mode;
            cx.notify();
        }
    }

    /// Switches the primary section (`UK8`), clearing the folder filter.
    pub fn set_section(&mut self, section: HomeSection, cx: &mut Context<Self>) {
        if self.section != section || self.selected_project.is_some() {
            self.section = section;
            self.selected_project = None;
            self.reset_open_project();
            cx.notify();
        }
    }

    /// Toggles filtering by project folder `path`.
    pub fn toggle_project_filter(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.reset_open_project();
        if self.selected_project.as_ref() == Some(&path) {
            self.selected_project = None;
        } else {
            self.selected_project = Some(path);
        }
        cx.notify();
    }

    /// Clears active search query and project folder filter.
    pub(crate) fn clear_filters(&mut self, window: &Window, cx: &mut Context<Self>) {
        let mut changed = false;
        if self.selected_project.take().is_some() {
            self.reset_open_project();
            changed = true;
        }
        if !self.search_query.is_empty() {
            self.search_query.clear();
            self.search_field
                .update(cx, |field, cx| field.set_text("", window, cx));
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn refresh_from_globals(&mut self, cx: &mut Context<Self>) {
        let now = SystemTime::now();
        let raw_recent = cx
            .try_global::<RecentFiles>()
            .map(RecentFiles::entries)
            .unwrap_or(&[]);
        let home_dir = home_dir_path();
        self.recent_entries = raw_recent
            .iter()
            .take(RECENT_FILES_MAX)
            .map(|entry| build_recent_card(entry, now, home_dir.as_deref()))
            .collect();
        self.refresh_saved_projects(cx);
        self.rebuild_recent_folders(cx);
        self.resolve_recent_folders(cx);
        let saved = &self.saved_projects;
        if let Some(selected) = &self.selected_project
            && !self.projects.iter().any(|p| p.path == *selected)
            && !saved.iter().any(|p| p.path == *selected)
        {
            self.selected_project = None;
            self.reset_open_project();
        }

        let scanned = cx
            .try_global::<RecoveryDir>()
            .map(|dir| recovery::scan_recovery_dir(&dir.0))
            .unwrap_or_default();
        self.recovery_entries = scanned
            .into_iter()
            .map(|entry| build_recovery_card(entry, now))
            .collect();
        self.rebuild_project_cards(cx);
        self.refresh_legacy_recent_previews(cx);
    }

    /// Upgrade old box-only summaries off the UI thread (U4.6, UB1). Failed reads retain
    /// the cached preview; a generation check prevents an older refresh replacing new state.
    fn refresh_legacy_recent_previews(&mut self, cx: &mut Context<Self>) {
        self.recent_preview_generation += 1;
        let generation = self.recent_preview_generation;
        self.recent_preview_task = None;
        let paths: Vec<_> = self
            .recent_entries
            .iter()
            .filter(|card| {
                !card.missing
                    && card.preview.as_ref().is_none_or(|preview| {
                        !preview.boxes.is_empty() && preview.symbols.is_empty()
                    })
            })
            .map(|card| card.path.clone())
            .collect();
        if paths.is_empty() {
            return;
        }
        let read = cx.background_executor().spawn(async move {
            let library = SymbolLibrary::builtin();
            paths
                .into_iter()
                .filter_map(|path| {
                    let doc = crate::files::load_doc(&path, &library).ok()?;
                    Some((path, preview::PreviewSummary::from_doc(&doc)))
                })
                .collect::<Vec<_>>()
        });
        self.recent_preview_task = Some(cx.spawn(async move |this, cx| {
            let previews = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.recent_preview_generation != generation {
                    return;
                }
                let mut changed = false;
                for (path, preview) in previews {
                    if let Some(card) = this
                        .recent_entries
                        .iter_mut()
                        .find(|card| card.path == path)
                        && card.preview != preview
                    {
                        card.preview = preview;
                        changed = true;
                    }
                }
                if changed {
                    this.rebuild_project_cards(cx);
                    cx.notify();
                }
            });
        }));
    }

    /// Returns filtered `(recovery_cards, recent_cards)` according to section, view mode, search
    /// query, and project folder filter. A saved project gives every design its scan found.
    pub(crate) fn filtered_cards(&self) -> (Vec<&RecoveryCardData>, Vec<&RecentCardData>) {
        let query = self.search_query.trim().to_ascii_lowercase();
        let selected_project = self.selected_project.as_deref();
        let saved = self.open_saved_project().is_some();

        let mut recovery: Vec<&RecoveryCardData> =
            self.recovery_entries
                .iter()
                .filter(|card| {
                    if let Some(proj) = selected_project
                        && !card.folder_path.as_deref().is_some_and(|folder| {
                            folder == proj || (saved && folder.starts_with(proj))
                        })
                    {
                        return false;
                    }
                    if !query.is_empty() {
                        return card.name.to_ascii_lowercase().contains(&query);
                    }
                    true
                })
                .collect();

        let designs = if saved {
            self.project_cards()
        } else {
            &self.recent_entries
        };
        let mut recent: Vec<&RecentCardData> = designs
            .iter()
            .filter(|card| {
                if let Some(proj) = selected_project
                    && !saved
                    && card.folder_path.as_deref() != Some(proj)
                {
                    return false;
                }
                if !query.is_empty() {
                    return card.name.to_ascii_lowercase().contains(&query);
                }
                true
            })
            .collect();

        let cap_for_home_grid = self.section == HomeSection::Home
            && self.view_mode == HomeViewMode::Grid
            && query.is_empty()
            && selected_project.is_none();
        if cap_for_home_grid {
            // UK13 / UD15: Home shows 6 cards total, recovery cards first.
            recovery.truncate(MAX_HOME_GRID_RECENT);
            recent.truncate(MAX_HOME_GRID_RECENT.saturating_sub(recovery.len()));
        }

        (recovery, recent)
    }

    fn activate_first_visible(&mut self, cx: &mut Context<Self>) {
        let (recovery, recent) = self.filtered_cards();
        if let Some(rec) = recovery.first() {
            cx.emit(HomeEvent::RestoreRecovery(rec.entry.clone()));
        } else if let Some(card) = recent.first() {
            cx.emit(card.open_event());
        }
    }
}

impl Focusable for HomeScreen {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for HomeScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let showing_examples = self.section == HomeSection::Home
            && (self.filter == HomeFilter::Examples || self.is_first_run());
        if showing_examples {
            self.ensure_template_previews();
        }
        let viewport = window.viewport_size();
        let inset = if cfg!(target_os = "linux") {
            f32::from(window.client_inset().unwrap_or_default()) * 2.0
        } else {
            0.0
        };
        let sidebar_width = if self.sidebar_collapsed {
            SIDEBAR_COLLAPSED_WIDTH
        } else {
            SIDEBAR_WIDTH
        };
        let total_width = (f32::from(viewport.width) - inset).max(0.0);
        let main_panel_width = (total_width - sidebar_width - HOME_EDGE_INSET).max(0.0);

        // UK8 Option B: the sidebar runs the full height (its top row holds the traffic lights);
        // the main column carries the drawn menus and window controls above the inset sheet.
        let main_column = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                self.title_bar.clone().cached(
                    StyleRefinement::default()
                        .w_full()
                        .h(px(TITLE_BAR_HEIGHT))
                        .flex_none(),
                ),
            )
            .child(
                div()
                    .tab_group()
                    .tab_index(crate::chrome::tab_order::TOOLBAR_EDIT)
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .pr(px(HOME_EDGE_INSET))
                    .pb(px(HOME_EDGE_INSET))
                    .child(cards::render_main_panel(
                        self,
                        main_panel_width,
                        active,
                        window,
                        cx,
                    )),
            );

        // Tab order (UINV12): the menu bar (its own `MENU_BAR` stop), then the sidebar, then the
        // main sheet; the menu row sits inside the main column, so each region is its own group.
        let body = div()
            .flex()
            .flex_row()
            .size_full()
            .child(
                div()
                    .tab_group()
                    .tab_index(crate::chrome::tab_order::TOOLBAR_FILE)
                    .flex_none()
                    .h_full()
                    .child(sidebar::render_sidebar(self, active, window, cx)),
            )
            .child(main_column);

        div()
            .id("home-screen")
            .debug_selector(|| "home-screen".to_owned())
            .track_focus(&self.focus_handle)
            .key_context(KeyContext::Home.as_str())
            .relative()
            .size_full()
            .bg(theme::color(active.bg_panel))
            .text_color(theme::color(active.text_primary))
            .on_drop::<ExternalPaths>(cx.listener(|_, paths: &ExternalPaths, _, cx| {
                cx.emit(HomeEvent::OpenPaths(paths.paths().to_vec()));
            }))
            .on_action(cx.listener(|_, _: &NewDocument, _, cx| {
                cx.emit(HomeEvent::NewDesign);
            }))
            .on_action(cx.listener(|_, _: &Open, _, cx| {
                cx.emit(HomeEvent::OpenPrompt);
            }))
            .on_action(cx.listener(|_, action: &OpenRecent, _, cx| {
                cx.emit(HomeEvent::OpenRecentIndex(action.index));
            }))
            .child(body)
            .when(self.plugins_open, |this| {
                this.child(plugins::render_plugins_overlay(
                    sidebar_width,
                    self.library_count,
                    active,
                    cx,
                ))
            })
    }
}

impl HomeScreen {
    /// First run (`UD15`, `Home · blank`): nothing recent and nothing to recover.
    pub fn is_first_run(&self) -> bool {
        self.recent_entries.is_empty() && self.recovery_entries.is_empty()
    }
}

type ActivateHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Wires pointer activation without mouse-down focus (`UG15`, `UG16`, `UQ14`) plus Enter/Space
/// keyboard activation onto an interactive Home element.
pub(crate) fn interactive_surface(
    id: impl Into<gpui::ElementId>,
    debug_name: impl Into<String>,
    on_activate: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let id = id.into();
    let debug = debug_name.into();
    let active = theme::theme(cx);
    let pressed = window.use_keyed_state(
        gpui::ElementId::NamedChild(Arc::new(id.clone()), "home-press".into()),
        cx,
        |_, _| None::<MouseDownEvent>,
    );
    let down = pressed.clone();
    let up = pressed.clone();
    let out = pressed;
    let handler: ActivateHandler = Rc::new(on_activate);
    let on_up = handler.clone();
    let on_key = handler;

    no_pointer_focus(
        div()
            .id(id)
            .debug_selector(move || debug.clone())
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .border_2()
            .border_color(theme::color(active.rule))
            .focus_visible(|style| style.border_color(theme::color(active.focus_ring))),
    )
    .on_mouse_down(MouseButton::Left, move |event, _, cx| {
        down.update(cx, |state, _| *state = Some(event.clone()));
    })
    .on_mouse_up(MouseButton::Left, move |_, window, cx| {
        if up.update(cx, |state, _| state.take()).is_some() {
            on_up(window, cx);
        }
    })
    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
        out.update(cx, |state, _| *state = None);
    })
    .on_key_down(move |event: &KeyDownEvent, window, cx| {
        let stroke = &event.keystroke;
        if !event.is_held
            && !stroke.modifiers.modified()
            && matches!(stroke.key.as_str(), "enter" | "space")
        {
            cx.stop_propagation();
            on_key(window, cx);
        }
    })
}

/// Prevents clicks on nested action buttons from also activating an outer card's click handler.
pub(crate) fn stop_card_click_propagation(el: Stateful<Div>) -> Stateful<Div> {
    el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_key_down(|_, _, cx| cx.stop_propagation())
}

fn display_stem(path: &Path) -> SharedString {
    path.file_stem()
        .or_else(|| path.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.display().to_string())
        .into()
}

fn folder_label(folder: &Path) -> SharedString {
    folder
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| folder.display().to_string())
        .into()
}

fn home_dir_path() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

/// `folder` for a card footer (`UK8`): the full path, with the home directory shown as `~`.
fn folder_display(folder: &Path, home: Option<&Path>) -> SharedString {
    if let Some(home) = home
        && let Ok(rest) = folder.strip_prefix(home)
    {
        let rest = rest.display().to_string();
        return if rest.is_empty() {
            "~".into()
        } else {
            format!("~{}{rest}", std::path::MAIN_SEPARATOR).into()
        };
    }
    folder.display().to_string().into()
}

fn build_recent_card(entry: &RecentEntry, now: SystemTime, home: Option<&Path>) -> RecentCardData {
    let parent = entry.path.parent().map(Path::to_path_buf);
    let folder_name = parent
        .as_deref()
        .map(|p| folder_display(p, home))
        .unwrap_or_else(|| SharedString::from(""));
    let missing = !entry.path.is_file();
    RecentCardData {
        path: entry.path.clone(),
        name: display_stem(&entry.path),
        folder_name,
        folder_path: parent,
        relative_time: format_relative_time(now, entry.opened).into(),
        parts: Some(entry.parts),
        missing,
        preview: entry.preview.clone(),
        in_recent: true,
        modified: None,
    }
}

fn build_recovery_card(entry: RecoveryEntry, now: SystemTime) -> RecoveryCardData {
    let (subtitle, folder_path): (SharedString, Option<PathBuf>) = match &entry.meta.origin {
        RecoveryOrigin::Path(path) => {
            let parent = path.parent().map(Path::to_path_buf);
            let label = parent
                .as_deref()
                .map(folder_label)
                .unwrap_or_else(|| SharedString::from(""));
            (label, parent)
        }
        RecoveryOrigin::Untitled => (SharedString::from("Untitled document"), None),
    };
    let name: SharedString = entry.meta.display_name.clone().into();
    let relative_time: SharedString = format_relative_time(now, entry.meta.saved_at).into();
    RecoveryCardData {
        entry,
        name,
        subtitle,
        folder_path,
        relative_time,
    }
}

/// Extracts unique parent project folders from `entries` in order of most recent appearance (`UD15`,
/// `UQ3`).
pub fn build_project_folders(entries: &[RecentEntry]) -> Vec<ProjectFolder> {
    let mut folders: Vec<ProjectFolder> = Vec::new();
    for entry in entries {
        let Some(parent) = entry.path.parent() else {
            continue;
        };
        if parent.as_os_str().is_empty() {
            continue;
        }
        if let Some(existing) = folders.iter_mut().find(|f| f.path == parent) {
            existing.count += 1;
        } else {
            folders.push(ProjectFolder {
                path: parent.to_path_buf(),
                name: folder_label(parent),
                count: 1,
            });
        }
    }
    folders
}

/// Formats `then` relative to `now` deterministically (`UD15`).
pub fn format_relative_time(now: SystemTime, then: SystemTime) -> String {
    let Ok(elapsed) = now.duration_since(then) else {
        return "just now".to_owned();
    };
    let secs = elapsed.as_secs();
    if secs < 60 {
        return "just now".to_owned();
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("{mins} m ago");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours} h ago");
    }
    let days = hours / 24;
    if days == 1 {
        return "yesterday".to_owned();
    }
    if days < 7 {
        return format!("{days} days ago");
    }
    let weeks = days / 7;
    if weeks == 1 {
        return "last week".to_owned();
    }
    if days < 30 {
        return format!("{weeks} weeks ago");
    }
    let months = days / 30;
    if months < 12 {
        return format!("{months} mo ago");
    }
    let years = days / 365;
    format!("{years} y ago")
}

/// Wraps an optional `ToastLayer` overlay inside the Home main panel (`UD11`).
pub(crate) fn toast_overlay(toast_layer: Option<&Entity<ToastLayer>>) -> Option<AnyElement> {
    toast_layer.map(|layer| {
        layer
            .clone()
            .cached(
                StyleRefinement::default()
                    .absolute()
                    .top(px(12.0))
                    .right(px(12.0))
                    .bottom(px(12.0))
                    .left(px(12.0)),
            )
            .into_any_element()
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        RecentFilesPath,
        chrome::menu_bar::MenuBarMode,
        files,
        key_target::{KeyTarget, KeyTargetRouter},
        recovery::{RecoveryMeta, write_recovery_copy},
        shell::{Shell, test_support::*},
        theme::ActiveTheme,
        workspace::Workspace,
    };
    use gpui::{TestAppContext, VisualTestContext, size};
    use omnia_doc::Doc;
    use std::{
        fs,
        sync::atomic::AtomicBool,
        time::{Duration, UNIX_EPOCH},
    };

    pub(crate) struct HomeTempDir {
        pub(crate) path: PathBuf,
    }

    impl HomeTempDir {
        pub(crate) fn new(tag: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "omnia-home-test-{tag}-{}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for HomeTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn place_resistor_cmd(designator: &str, x_grid: i32) -> omnia_doc::Command {
        let lib = SymbolLibrary::builtin();
        let symbol = lib.by_name("Resistor-IEEE-Standard").unwrap();
        lib.place_command(
            symbol,
            omnia_doc::Pt {
                x: x_grid * omnia_doc::GRID_NM,
                y: 0,
            },
            omnia_doc::Orient::default(),
            designator.into(),
            "1k".into(),
        )
    }

    pub(crate) fn write_sample_omnia(path: &Path, parts: usize) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut doc = Doc::new();
        for i in 0..parts {
            doc.apply(place_resistor_cmd(&format!("R{}", i + 1), (i as i32) * 4))
                .unwrap();
        }
        let (bytes, _) = files::serialize_doc(&doc).unwrap();
        files::save_bytes(path, &bytes).unwrap();
    }

    pub(crate) fn open_on_home(
        cx: &mut TestAppContext,
        recent: RecentFiles,
        recovery_dir: Option<PathBuf>,
    ) -> (Entity<Shell>, Entity<HomeScreen>, &mut VisualTestContext) {
        cx.update(|cx| {
            ActiveTheme::install(cx);
            let bindings = crate::keymap::default_bindings();
            assert!(crate::keymap::conflicts(&bindings).is_empty(), "UINV4");
            cx.bind_keys(bindings);
            cx.set_global(recent);
            if let Some(dir) = recovery_dir {
                cx.set_global(RecoveryDir(dir));
            }
        });
        let (shell, cx) = cx.add_window_view(|window, cx| {
            let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
            Shell::new_on_home(ws, None, window, cx)
        });
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let home = cx.update(|_, cx| shell.read(cx).home().clone());
        (shell, home, cx)
    }

    fn recent_with(dir: &HomeTempDir, names: &[&str]) -> RecentFiles {
        let mut recent = RecentFiles::new();
        for name in names {
            let p = dir.path.join("lab").join(format!("{name}.omnia"));
            write_sample_omnia(&p, 1);
            recent.record(RecentEntry {
                path: p,
                opened: SystemTime::now(),
                center: (0, 0),
                zoom: 1.0,
                parts: 1,
                preview: None,
            });
        }
        recent
    }

    #[gpui::test]
    fn u4_6_legacy_recents_refresh_artwork_without_opening_or_changing_files(
        cx: &mut TestAppContext,
    ) {
        let dir = HomeTempDir::new("legacy-preview");
        let path = dir.path.join("circuit.omnia");
        write_sample_omnia(&path, 2);
        let bytes_before = fs::read(&path).unwrap();
        let doc = files::load_doc(&path, &SymbolLibrary::builtin()).unwrap();
        let mut legacy = preview::PreviewSummary::from_doc(&doc).unwrap();
        legacy.symbols = std::sync::Arc::from([]);
        let unreadable = dir.path.join("invalid.omnia");
        fs::write(&unreadable, b"invalid circuit").unwrap();
        let mut recent = RecentFiles::new();
        for path in [&path, &unreadable] {
            recent.record(RecentEntry {
                path: path.clone(),
                opened: SystemTime::now(),
                center: (0, 0),
                zoom: 1.0,
                parts: 2,
                preview: Some(legacy.clone()),
            });
        }
        let (_shell, home, cx) = open_on_home(cx, recent, None);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let entries = home.read(cx).recent_entries();
            let upgraded = entries.iter().find(|card| card.path == path).unwrap();
            assert_eq!(upgraded.preview.as_ref().unwrap().symbols.len(), 2);
            let failed = entries.iter().find(|card| card.path == unreadable).unwrap();
            assert_eq!(failed.preview.as_ref(), Some(&legacy));
        });
        assert_eq!(fs::read(path).unwrap(), bytes_before);
    }

    /// UK8 Option B: one sidebar that collapses into the compact icon rail and expands again;
    /// the expanded sidebar and the rail are never drawn together, and the main sheet follows.
    #[gpui::test]
    fn uk8_option_b_sidebar_collapses_to_icon_rail_and_expands(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("collapse");
        let recent = recent_with(&dir, &["low-pass-filter"]);
        let (_shell, home, cx) = open_on_home(cx, recent, None);

        assert_eq!(rect(bounds(cx, "home-sidebar")).2, SIDEBAR_WIDTH);
        assert!(cx.debug_bounds("home-sidebar-wordmark").is_some());
        assert!(cx.debug_bounds("home-sidebar-recent-0").is_some());
        assert!(cx.debug_bounds("home-sidebar-footer").is_some());
        assert!(cx.debug_bounds("home-sidebar-mark").is_none());
        // `New design` and `Open` live only in the main sheet's header.
        assert!(cx.debug_bounds("home-new-design").is_some());
        assert!(cx.debug_bounds("home-open").is_some());

        // The toggle sits on the top row's right, clear of the traffic lights at (12, 11).
        let toggle = rect(bounds(cx, "home-sidebar-collapse"));
        assert!(toggle.0 > 160.0 && toggle.1 + toggle.3 <= sidebar::SIDEBAR_TOP_ROW);

        click_on(cx, "home-sidebar-collapse");
        cx.update(|_, cx| assert!(home.read(cx).sidebar_collapsed()));
        assert_eq!(
            rect(bounds(cx, "home-sidebar")),
            (0.0, 0.0, SIDEBAR_COLLAPSED_WIDTH, 900.0)
        );
        assert!(cx.debug_bounds("home-sidebar-wordmark").is_none());
        assert!(cx.debug_bounds("home-sidebar-recent-0").is_none());
        assert!(cx.debug_bounds("home-sidebar-footer").is_none());
        assert!(cx.debug_bounds("home-sidebar-mark").is_some());
        assert_eq!(
            rect(bounds(cx, "home-main-panel")).0,
            SIDEBAR_COLLAPSED_WIDTH
        );
        // The rail keeps every destination as an icon.
        for sel in [
            "home-nav-home",
            "home-nav-projects",
            "home-nav-library",
            "home-sidebar-plugins",
            "home-sidebar-settings",
        ] {
            let r = rect(bounds(cx, sel));
            assert!(
                r.0 >= 0.0 && r.0 + r.2 <= SIDEBAR_COLLAPSED_WIDTH,
                "{sel}: {r:?}"
            );
        }
        // Below the traffic lights' row.
        assert!(rect(bounds(cx, "home-sidebar-expand")).1 >= sidebar::SIDEBAR_TOP_ROW);

        click_on(cx, "home-sidebar-expand");
        cx.update(|_, cx| assert!(!home.read(cx).sidebar_collapsed()));
        assert_eq!(rect(bounds(cx, "home-sidebar")).2, SIDEBAR_WIDTH);
        assert_eq!(rect(bounds(cx, "home-main-panel")).0, SIDEBAR_WIDTH);
        assert!(cx.debug_bounds("home-sidebar-mark").is_none());
    }

    /// UK8, UD15: Settings opens Preferences (UD14); Plugins opens the popover, and the press
    /// that closes it (on the Plugins row itself) does not reopen it.
    #[gpui::test]
    fn uk8_settings_and_plugins_rows_open_their_surfaces(cx: &mut TestAppContext) {
        let (shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);

        click_on(cx, "home-sidebar-settings");
        assert!(cx.debug_bounds("dialog-prefs-title").is_some());
        keys(cx, "escape");
        assert!(cx.debug_bounds("dialog-prefs-title").is_none());

        assert!(cx.debug_bounds("home-plugins-popover").is_none());
        click_on(cx, "home-sidebar-plugins");
        cx.update(|_, cx| assert!(home.read(cx).plugins_open()));
        assert!(cx.debug_bounds("home-plugins-popover").is_some());
        assert!(cx.debug_bounds("home-plugins-bundle-0").is_some());
        assert!(cx.debug_bounds("home-plugins-bundle-1").is_some());

        // A press inside the panel keeps it open.
        click_on(cx, "home-plugins-note");
        assert!(cx.debug_bounds("home-plugins-popover").is_some());

        // Pressing the Plugins row again lands on the scrim: closed, not reopened.
        click_on(cx, "home-sidebar-plugins");
        cx.update(|_, cx| assert!(!home.read(cx).plugins_open()));
        assert!(cx.debug_bounds("home-plugins-popover").is_none());

        // UINV12, UD3: Esc (NavCancel) closes it as the router's key target.
        click_on(cx, "home-sidebar-plugins");
        assert!(cx.debug_bounds("home-plugins-popover").is_some());
        keys(cx, "escape");
        cx.update(|_, cx| assert!(!home.read(cx).plugins_open()));
        assert!(cx.debug_bounds("home-plugins-popover").is_none());
        keys(cx, "escape");
        assert!(cx.debug_bounds("home-screen").is_some());

        // The same rows work from the collapsed rail.
        click_on(cx, "home-sidebar-collapse");
        click_on(cx, "home-sidebar-plugins");
        assert!(cx.debug_bounds("home-plugins-popover").is_some());
        let popover = rect(bounds(cx, "home-plugins-popover"));
        assert!(popover.0 >= SIDEBAR_COLLAPSED_WIDTH);
        cx.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.home().update(cx, |h, cx| h.close_overlays(cx))
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("home-plugins-popover").is_none());
        click_on(cx, "home-sidebar-settings");
        assert!(cx.debug_bounds("dialog-prefs-title").is_some());
    }

    /// UD15 `Home · blank`: first run shows `Welcome to [omnia]`, the starter examples and the
    /// empty band; once a design exists the welcome goes and Recent fills the space.
    #[gpui::test]
    fn ud15_first_run_welcome_starters_and_examples_filter(cx: &mut TestAppContext) {
        let (shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
        cx.update(|_, cx| home.update(cx, |h, cx| h.set_templates(bundled_examples(), cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("home-welcome").is_some());
        assert!(cx.debug_bounds("home-templates-section").is_some());
        assert!(cx.debug_bounds("home-template-2").is_some());
        assert!(cx.debug_bounds("home-empty-state").is_some());
        // Example previews are built from the bundled files (`UB1`: on first draw).
        cx.update(|_, cx| {
            let h = home.read(cx);
            for idx in 0..3 {
                assert!(h.template_preview(idx).is_some(), "example {idx} preview");
            }
        });

        click_on(cx, "home-filter-examples");
        cx.update(|_, cx| assert_eq!(home.read(cx).filter(), HomeFilter::Examples));
        assert!(cx.debug_bounds("home-template-0").is_some());
        assert!(cx.debug_bounds("home-empty-state").is_none());

        // Search filters the examples and counts examples, not designs.
        click_on(cx, "home-search");
        cx.simulate_input("wien");
        cx.run_until_parked();
        assert!(cx.debug_bounds("home-template-0").is_none());
        assert!(cx.debug_bounds("home-template-2").is_some());
        cx.update(|_, cx| assert_eq!(home.read(cx).matching_templates().count(), 1));
        cx.simulate_input("zz");
        cx.run_until_parked();
        assert!(cx.debug_bounds("home-template-2").is_none());
        assert!(cx.debug_bounds("home-empty-state").is_some());
        click_on(cx, "home-clear-filters");
        assert!(cx.debug_bounds("home-template-0").is_some());

        click_on(cx, "home-template-0");
        cx.update(|_, cx| {
            let ws = shell
                .read(cx)
                .workspace()
                .expect("workspace after opening an example");
            assert!(!ws.read(cx).documents().is_empty());
        });
    }

    #[gpui::test]
    fn ud15_returning_home_has_no_welcome_and_recent_quick_jump_opens(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("quickjump");
        let recent = recent_with(&dir, &["diode-clipper", "preamp"]);
        let (shell, _home, cx) = open_on_home(cx, recent, None);
        assert!(cx.debug_bounds("home-welcome").is_none());
        assert!(cx.debug_bounds("home-sidebar-recent-1").is_some());
        click_on(cx, "home-sidebar-recent-0");
        cx.update(|_, cx| assert!(shell.read(cx).workspace().is_some()));
    }

    #[test]
    fn ud15_bundled_examples_load_and_preview() {
        let library = SymbolLibrary::builtin();
        let examples = bundled_examples();
        assert_eq!(examples.len(), 3);
        for tpl in examples {
            let doc = files::load_doc_from_bytes(tpl.bytes, &library)
                .unwrap_or_else(|e| panic!("{}: {e:?}", tpl.id));
            assert!(
                preview::PreviewSummary::from_doc(&doc).is_some(),
                "{}",
                tpl.id
            );
            assert!(tpl.badge.is_some());
        }
    }

    #[test]
    fn project_folders_and_relative_time_are_deterministic() {
        let now = UNIX_EPOCH + Duration::from_secs(10_000);
        assert_eq!(format_relative_time(now, now), "just now");
        assert_eq!(
            format_relative_time(now, now - Duration::from_secs(180)),
            "3 m ago"
        );
        assert_eq!(
            format_relative_time(now, now - Duration::from_secs(7_200)),
            "2 h ago"
        );
        assert_eq!(
            format_relative_time(now, now - Duration::from_secs(86_400)),
            "yesterday"
        );

        let entries = vec![
            RecentEntry {
                path: PathBuf::from("/work/psu/buck.omnia"),
                opened: now,
                center: (0, 0),
                zoom: 1.0,
                parts: 4,
                preview: None,
            },
            RecentEntry {
                path: PathBuf::from("/work/osc/wien.omnia"),
                opened: now,
                center: (0, 0),
                zoom: 1.0,
                parts: 8,
                preview: None,
            },
            RecentEntry {
                path: PathBuf::from("/work/psu/ldo.omnia"),
                opened: now,
                center: (0, 0),
                zoom: 1.0,
                parts: 3,
                preview: None,
            },
        ];
        let folders = build_project_folders(&entries);
        assert_eq!(
            folders,
            vec![
                ProjectFolder {
                    path: PathBuf::from("/work/psu"),
                    name: "psu".into(),
                    count: 2,
                },
                ProjectFolder {
                    path: PathBuf::from("/work/osc"),
                    name: "osc".into(),
                    count: 1,
                },
            ]
        );
    }

    #[gpui::test]
    fn u3_4_opening_from_home_card_switches_to_workspace_and_loads_doc(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("open_card");
        let wien = dir.path.join("oscillator").join("wien.omnia");
        write_sample_omnia(&wien, 3);

        let mut recent = RecentFiles::new();
        recent.record(RecentEntry {
            path: wien.clone(),
            opened: SystemTime::now(),
            center: (0, 0),
            zoom: 1.0,
            parts: 3,
            preview: None,
        });

        let (shell, _home, cx) = open_on_home(cx, recent, None);
        assert!(cx.debug_bounds("home-screen").is_some());
        assert!(cx.debug_bounds("home-recent-card-0").is_some());

        click_on(cx, "home-recent-card-0");
        cx.run_until_parked();

        cx.update(|_, cx| {
            let s = shell.read(cx);
            let ws = s.workspace().expect("switched to Workspace").read(cx);
            assert_eq!(ws.documents().len(), 1);
            let doc = ws.active_document().unwrap().read(cx);
            assert_eq!(doc.name().as_ref(), "wien");
            assert_eq!(doc.part_count(cx), 3);
        });
    }

    #[gpui::test]
    fn u3_4_grid_and_list_toggle_and_20_entry_cap(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("grid_list");
        let mut recent = RecentFiles::new();
        for i in 0..10 {
            let p = dir.path.join("proj").join(format!("design_{i:02}.omnia"));
            write_sample_omnia(&p, 1);
            recent.record(RecentEntry {
                path: p,
                opened: SystemTime::now(),
                center: (0, 0),
                zoom: 1.0,
                parts: 1,
                preview: None,
            });
        }

        let (_shell, home, cx) = open_on_home(cx, recent, None);
        // Unfiltered Home Grid caps at 6 cards (`UK13`).
        assert!(cx.debug_bounds("home-recent-card-5").is_some());
        assert!(cx.debug_bounds("home-recent-card-6").is_none());

        click_on(cx, "home-view-list");
        cx.update(|_, cx| {
            assert_eq!(home.read(cx).view_mode(), HomeViewMode::List);
        });
        assert!(cx.debug_bounds("home-list-view").is_some());
        assert!(cx.debug_bounds("home-recent-row-9").is_some());

        click_on(cx, "home-view-grid");
        cx.update(|_, cx| {
            assert_eq!(home.read(cx).view_mode(), HomeViewMode::Grid);
        });
        assert!(cx.debug_bounds("home-recent-card-5").is_some());
        assert!(cx.debug_bounds("home-recent-card-6").is_none());
    }

    #[gpui::test]
    fn u3_4_search_filtering_updates_visible_cards_live(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("search");
        let buck = dir.path.join("psu").join("buck-converter.omnia");
        let wien = dir.path.join("osc").join("wien-bridge.omnia");
        write_sample_omnia(&buck, 2);
        write_sample_omnia(&wien, 1);

        let mut recent = RecentFiles::new();
        recent.record(RecentEntry {
            path: buck,
            opened: SystemTime::now(),
            center: (0, 0),
            zoom: 1.0,
            parts: 2,
            preview: None,
        });
        recent.record(RecentEntry {
            path: wien,
            opened: SystemTime::now(),
            center: (0, 0),
            zoom: 1.0,
            parts: 1,
            preview: None,
        });

        let (_shell, home, cx) = open_on_home(cx, recent, None);
        assert!(cx.debug_bounds("home-recent-card-1").is_some());

        click_on(cx, "home-search");
        cx.simulate_input("buck");
        cx.run_until_parked();

        cx.update(|_, cx| {
            let (_, visible_recent) = home.read(cx).filtered_cards();
            assert_eq!(visible_recent.len(), 1);
            assert_eq!(visible_recent[0].name.as_ref(), "buck-converter");
        });
        assert!(cx.debug_bounds("home-recent-card-0").is_some());
        assert!(cx.debug_bounds("home-recent-card-1").is_none());

        // Project folder filter works as well (`UQ3`, `UD15`): Projects lists folder cards and
        // one filters Home's designs to that folder.
        click_on(cx, "home-clear-filters");
        click_on(cx, "home-nav-projects");
        click_on(cx, "home-project-0");
        cx.update(|_, cx| {
            let (_, visible_recent) = home.read(cx).filtered_cards();
            assert_eq!(visible_recent.len(), 1);
            assert_eq!(visible_recent[0].name.as_ref(), "wien-bridge");
        });
    }

    #[gpui::test]
    fn u3_4_missing_file_entry_is_shown_and_removable(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("missing");
        let existing = dir.path.join("good.omnia");
        let missing = dir.path.join("gone.omnia");
        write_sample_omnia(&existing, 1);
        let recent_path = dir.path.join("recent.ron");

        let mut recent = RecentFiles::new();
        recent.record(RecentEntry {
            path: existing,
            opened: SystemTime::now(),
            center: (0, 0),
            zoom: 1.0,
            parts: 1,
            preview: None,
        });
        recent.record(RecentEntry {
            path: missing.clone(),
            opened: SystemTime::now(),
            center: (0, 0),
            zoom: 1.0,
            parts: 5,
            preview: None,
        });

        cx.update(|cx| {
            cx.set_global(RecentFilesPath(recent_path.clone()));
        });
        let (_shell, home, cx) = open_on_home(cx, recent, None);
        cx.update(|_, cx| {
            let entries = home.read(cx).recent_entries();
            assert_eq!(entries.len(), 2);
            assert!(entries[0].missing);
            assert!(!entries[1].missing);
        });
        assert!(cx.debug_bounds("home-recent-remove-0").is_some());

        click_on(cx, "home-recent-remove-0");
        cx.run_until_parked();

        cx.update(|_, cx| {
            let global_recent = cx.global::<RecentFiles>();
            assert_eq!(global_recent.len(), 1);
            assert!(global_recent.get(&missing).is_none());
            let entries = home.read(cx).recent_entries();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].name.as_ref(), "good");
        });
    }

    #[gpui::test]
    fn u3_4_recovery_cards_restore_and_discard(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("recovery_cards");
        let rec_dir = dir.path.join("recovery");
        fs::create_dir_all(&rec_dir).unwrap();

        let mut doc = Doc::new();
        doc.apply(place_resistor_cmd("R1", 0)).unwrap();
        let (bytes, _) = files::serialize_doc(&doc).unwrap();
        let cancel = AtomicBool::new(false);

        let origin_path = dir.path.join("amp.omnia");
        write_recovery_copy(
            &rec_dir,
            "rec-discard",
            &bytes,
            &RecoveryMeta {
                origin: RecoveryOrigin::Untitled,
                display_name: "Untitled 2".to_owned(),
                saved_at: UNIX_EPOCH + Duration::from_secs(1_000),
            },
            &cancel,
        )
        .unwrap();
        write_recovery_copy(
            &rec_dir,
            "rec-restore",
            &bytes,
            &RecoveryMeta {
                origin: RecoveryOrigin::Path(origin_path.clone()),
                display_name: "amp".to_owned(),
                saved_at: UNIX_EPOCH + Duration::from_secs(2_000),
            },
            &cancel,
        )
        .unwrap();

        let (shell, home, cx) = open_on_home(cx, RecentFiles::new(), Some(rec_dir.clone()));
        assert!(cx.debug_bounds("modal-scrim").is_none());
        cx.update(|_, cx| {
            assert_eq!(home.read(cx).recovery_entries().len(), 2);
            assert_eq!(home.read(cx).recovery_entries()[0].entry.id, "rec-restore");
            assert_eq!(home.read(cx).recovery_entries()[1].entry.id, "rec-discard");
        });

        // Discard second recovery card -> deletes files on disk and removes card.
        click_on(cx, "home-recovery-discard-1");
        cx.run_until_parked();
        assert_eq!(recovery::scan_recovery_dir(&rec_dir).len(), 1);
        cx.update(|_, cx| {
            assert_eq!(home.read(cx).recovery_entries().len(), 1);
        });

        // Restore remaining recovery card -> switches to Workspace with modified restored doc.
        click_on(cx, "home-recovery-restore-0");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let s = shell.read(cx);
            let ws = s.workspace().expect("restoring opens Workspace").read(cx);
            assert_eq!(ws.documents().len(), 1);
            let active = ws.active_document().unwrap().read(cx);
            assert!(active.is_modified(cx));
            assert_eq!(active.part_count(cx), 1);
            assert_eq!(active.path(), Some(origin_path.as_path()));
        });
    }

    #[gpui::test]
    fn u3_4_responsive_columns_follow_ud12_as_window_narrows(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("responsive");
        let mut recent = RecentFiles::new();
        for i in 0..3 {
            let p = dir.path.join("p").join(format!("c{i}.omnia"));
            write_sample_omnia(&p, 1);
            recent.record(RecentEntry {
                path: p,
                opened: SystemTime::now(),
                center: (0, 0),
                zoom: 1.0,
                parts: 1,
                preview: None,
            });
        }

        let (_shell, _home, cx) = open_on_home(cx, recent, None);

        // 1440x900 -> UK8 Option B: full-height sidebar (0, 0, 288, 900); the main sheet sits
        // below the 36 px menu row, inset 8 on the right and bottom (288, 36, 1144, 856).
        assert_eq!(rect(bounds(cx, "home-sidebar")), (0.0, 0.0, 288.0, 900.0));
        assert_eq!(
            rect(bounds(cx, "home-main-panel")),
            (288.0, 36.0, 1144.0, 856.0)
        );
        let c0 = rect(bounds(cx, "home-recent-card-0"));
        let c1 = rect(bounds(cx, "home-recent-card-1"));
        let c2 = rect(bounds(cx, "home-recent-card-2"));
        assert!((c0.3 - cards::HOME_CARD_HEIGHT).abs() < 1.0);
        assert!((c0.1 - c1.1).abs() < 1.0 && (c1.1 - c2.1).abs() < 1.0);

        // 1120x700 -> 2 columns: c0 & c1 on row 0, c2 wraps to row 1.
        cx.simulate_resize(size(px(1120.0), px(700.0)));
        cx.run_until_parked();
        let c0 = rect(bounds(cx, "home-recent-card-0"));
        let c1 = rect(bounds(cx, "home-recent-card-1"));
        let c2 = rect(bounds(cx, "home-recent-card-2"));
        assert!((c0.1 - c1.1).abs() < 1.0);
        assert!(c2.1 > c0.1 + 100.0);

        // 960x600 -> 1 column: each card sits on its own row.
        cx.simulate_resize(size(px(960.0), px(600.0)));
        cx.run_until_parked();
        let c0 = rect(bounds(cx, "home-recent-card-0"));
        let c1 = rect(bounds(cx, "home-recent-card-1"));
        let c2 = rect(bounds(cx, "home-recent-card-2"));
        assert!(c1.1 > c0.1 + 100.0);
        assert!(c2.1 > c1.1 + 100.0);
        // Sidebar remains fixed at 288 px (`UD12`).
        let sidebar = rect(bounds(cx, "home-sidebar"));
        assert!((sidebar.2 - SIDEBAR_WIDTH).abs() < 1.0);
    }

    #[gpui::test]
    fn u3_4_ctrl_shift_h_and_last_tab_close_transition_to_home(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        // Workspace starts with 1 untitled tab. Ctrl+Shift+H shows Home while keeping tab open.
        keys(cx, "ctrl-shift-h");
        assert!(cx.debug_bounds("home-screen").is_some());
        cx.update(|_, cx| {
            assert!(h.shell.read(cx).workspace().is_none());
            assert_eq!(h.workspace.read(cx).documents().len(), 1);
        });

        // Clicking "New design" on Home opens a new tab and returns to Workspace with both tabs.
        click_on(cx, "home-new-design");
        assert!(cx.debug_bounds("home-screen").is_none());
        cx.update(|_, cx| {
            assert!(h.shell.read(cx).workspace().is_some());
            assert_eq!(h.workspace.read(cx).documents().len(), 2);
        });

        // Close first tab -> stays on Workspace; close last tab -> returns to Home.
        keys(cx, "ctrl-w");
        assert!(cx.debug_bounds("home-screen").is_none());
        keys(cx, "ctrl-w");
        assert!(cx.debug_bounds("home-screen").is_some());
        cx.update(|_, cx| {
            assert!(h.shell.read(cx).workspace().is_none());
            assert!(h.workspace.read(cx).documents().is_empty());
        });
    }

    #[gpui::test]
    fn u3_4_template_row_hides_when_empty_and_shows_when_present(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("templates");
        let sample_path = dir.path.join("sample.omnia");
        write_sample_omnia(&sample_path, 2);
        let sample_bytes: &'static [u8] =
            Box::leak(fs::read(&sample_path).unwrap().into_boxed_slice());

        let (shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
        assert!(cx.debug_bounds("home-templates-section").is_none());

        cx.update(|_, cx| {
            home.update(cx, |h, cx| {
                h.set_templates(
                    vec![TemplateItem {
                        id: "wien".into(),
                        title: "Wien oscillator".into(),
                        subtitle: "template".into(),
                        icon: "wave-sine",
                        bytes: sample_bytes,
                        badge: None,
                    }],
                    cx,
                );
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("home-templates-section").is_some());
        assert!(cx.debug_bounds("home-template-0").is_some());

        click_on(cx, "home-template-0");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = shell
                .read(cx)
                .workspace()
                .expect("opened template")
                .read(cx);
            assert_eq!(ws.documents().len(), 1);
            assert_eq!(ws.active_document().unwrap().read(cx).part_count(cx), 2);
        });
    }

    #[gpui::test]
    fn u3_4_clicking_missing_card_opens_error_dialog_with_remove(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("missing_dialog");
        let missing = dir.path.join("vanished.omnia");
        let recent_path = dir.path.join("recent.ron");

        let mut recent = RecentFiles::new();
        recent.record(RecentEntry {
            path: missing.clone(),
            opened: SystemTime::now(),
            center: (0, 0),
            zoom: 1.0,
            parts: 2,
            preview: None,
        });
        cx.update(|cx| {
            cx.set_global(RecentFilesPath(recent_path));
        });

        let (_shell, home, cx) = open_on_home(cx, recent, None);
        click_on(cx, "home-recent-card-0");
        cx.run_until_parked();

        assert!(cx.debug_bounds("dialog-error").is_some());
        assert!(cx.debug_bounds("dialog-error-remove-recent").is_some());
        click_on(cx, "dialog-error-remove-recent");
        cx.run_until_parked();

        assert!(cx.debug_bounds("dialog-error").is_none());
        assert!(cx.debug_bounds("home-screen").is_some());
        cx.update(|_, cx| {
            assert!(cx.global::<RecentFiles>().is_empty());
            assert!(home.read(cx).recent_entries().is_empty());
        });
    }

    #[gpui::test]
    fn u3_4_home_reuses_shell_router_for_menu_bar_over_focused_search(cx: &mut TestAppContext) {
        let (shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
        let menu = cx.update(|_, cx| home.read(cx).menu_bar().clone());

        // Focus search TextField on Home, then open File menu with Alt+F and navigate via Nav*.
        click_on(cx, "home-search");
        cx.simulate_input("wien");
        cx.run_until_parked();

        keys(cx, "alt-f");
        cx.update(|window, cx| {
            let router = KeyTargetRouter::for_window(window, cx).expect("Shell router exists");
            assert_eq!(&router, shell.read(cx).router());
            assert_eq!(router.read(cx).target(), KeyTarget::Menu);
            assert_eq!(
                menu.read(cx).mode(),
                MenuBarMode::Open(crate::actions::TopMenu::File)
            );
            assert!(
                home.read(cx)
                    .search_field()
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
        });

        // Esc closes the menu through the Shell-hosted router, returning target to Sheet/idle.
        keys(cx, "escape");
        cx.update(|window, cx| {
            let router = KeyTargetRouter::for_window(window, cx).unwrap();
            assert_eq!(router.read(cx).target(), KeyTarget::Sheet);
            assert_eq!(menu.read(cx).mode(), MenuBarMode::Closed);
            assert_eq!(home.read(cx).search_field().read(cx).text(), "wien");
        });
    }

    #[gpui::test]
    fn u3_4_open_app_starts_on_home_when_empty_or_flag_and_workspace_when_paths(
        cx: &mut TestAppContext,
    ) {
        let dir = HomeTempDir::new("open_app");
        let sample = dir.path.join("launch.omnia");
        write_sample_omnia(&sample, 2);

        let prefs_path = dir.path.join("prefs.ron");
        crate::persist::Prefs::default().save(&prefs_path).unwrap();
        cx.update(|cx| {
            cx.set_global(crate::PrefsPath(prefs_path));
            cx.set_global(RecentFilesPath(dir.path.join("recent.ron")));
        });
        let h_empty = cx
            .update(|cx| crate::open_app(cx, None, false, Vec::new()))
            .unwrap();
        let mut vcx = VisualTestContext::from_window(h_empty.into(), cx);
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("home-screen").is_some());
        drop(vcx);
        cx.update(|cx| {
            assert!(h_empty.read(cx).unwrap().workspace().is_none());
        });

        let h_flag = cx
            .update(|cx| crate::open_app(cx, None, true, vec![sample.clone()]))
            .unwrap();
        let mut vcx_flag = VisualTestContext::from_window(h_flag.into(), cx);
        vcx_flag.run_until_parked();
        assert!(vcx_flag.debug_bounds("home-screen").is_some());
        drop(vcx_flag);
        cx.update(|cx| {
            let shell = h_flag.read(cx).unwrap();
            assert!(shell.workspace().is_none());
            // `--home` with paths opens the files in the background workspace rather than dropping them.
            assert_eq!(shell.workspace_entity().read(cx).documents().len(), 1);
            assert_eq!(
                shell
                    .workspace_entity()
                    .read(cx)
                    .active_document()
                    .unwrap()
                    .read(cx)
                    .part_count(cx),
                2
            );
        });

        let h_paths = cx
            .update(|cx| crate::open_app(cx, None, false, vec![sample]))
            .unwrap();
        let mut vcx_paths = VisualTestContext::from_window(h_paths.into(), cx);
        vcx_paths.run_until_parked();
        assert!(vcx_paths.debug_bounds("home-screen").is_none());
        drop(vcx_paths);
        cx.update(|cx| {
            let ws = h_paths
                .read(cx)
                .unwrap()
                .workspace()
                .expect("paths launch directly into Workspace")
                .read(cx);
            assert_eq!(ws.documents().len(), 1);
            assert_eq!(ws.active_document().unwrap().read(cx).part_count(cx), 2);
        });
    }

    #[gpui::test]
    fn u3_4_missing_card_with_open_tab_and_failed_recovery_stay_on_home(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("stay_on_home");
        let existing = dir.path.join("existing.omnia");
        let missing = dir.path.join("missing.omnia");
        write_sample_omnia(&existing, 1);

        let rec_dir = dir.path.join("recovery");
        fs::create_dir_all(&rec_dir).unwrap();
        let cancel = AtomicBool::new(false);
        write_recovery_copy(
            &rec_dir,
            "rec-corrupt",
            b"not a valid omnia file",
            &RecoveryMeta {
                origin: RecoveryOrigin::Untitled,
                display_name: "Broken 1".to_owned(),
                saved_at: UNIX_EPOCH + Duration::from_secs(1_000),
            },
            &cancel,
        )
        .unwrap();

        let mut recent = RecentFiles::new();
        recent.record(RecentEntry {
            path: missing.clone(),
            opened: SystemTime::now(),
            center: (0, 0),
            zoom: 1.0,
            parts: 1,
            preview: None,
        });
        cx.update(|cx| {
            cx.set_global(RecentFilesPath(dir.path.join("recent.ron")));
        });

        let (shell, _home, cx) = open_on_home(cx, recent, Some(rec_dir));
        // Open an existing design, then return to Home so another tab is open in the background.
        cx.update(|window, cx| {
            let ws = shell.read(cx).workspace_entity().clone();
            ws.update(cx, |ws, cx| {
                ws.open_paths(vec![existing], window, cx);
            });
        });
        cx.run_until_parked();
        keys(cx, "ctrl-shift-h");
        assert!(cx.debug_bounds("home-screen").is_some());

        // Clicking the missing recent card keeps Home visible with ErrorDialog (no switch to Workspace).
        let missing_idx = cx.update(|_, cx| {
            shell
                .read(cx)
                .home()
                .read(cx)
                .recent_entries()
                .iter()
                .position(|entry| entry.missing)
                .expect("missing card present on Home")
        });
        let missing_selector = format!("home-recent-card-{missing_idx}");
        click_on(cx, &missing_selector);
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-error").is_some());
        assert!(cx.debug_bounds("home-screen").is_some());
        cx.update(|_, cx| assert!(shell.read(cx).workspace().is_none()));
        keys(cx, "escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-error").is_none());
        assert!(cx.debug_bounds("home-screen").is_some());

        // Restoring a corrupt recovery card keeps Home visible, shows ErrorDialog, and never opens
        // the workspace-only modal RecoveryDialog on Home (`UD9`).
        click_on(cx, "home-recovery-restore-0");
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-error").is_some());
        assert!(cx.debug_bounds("home-screen").is_some());
        keys(cx, "escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-error").is_none());
        assert!(cx.debug_bounds("dialog-recovery").is_none());
        assert!(cx.debug_bounds("home-screen").is_some());
        cx.update(|_, cx| assert!(shell.read(cx).workspace().is_none()));
    }

    #[gpui::test]
    fn u3_4_home_grid_caps_combined_cards_at_six_and_workspace_defers_home_io(
        cx: &mut TestAppContext,
    ) {
        let dir = HomeTempDir::new("cap_and_defer");
        let rec_dir = dir.path.join("recovery");
        fs::create_dir_all(&rec_dir).unwrap();
        let mut doc = Doc::new();
        doc.apply(place_resistor_cmd("R1", 0)).unwrap();
        let (bytes, _) = files::serialize_doc(&doc).unwrap();
        let cancel = AtomicBool::new(false);
        for i in 0..2 {
            write_recovery_copy(
                &rec_dir,
                &format!("rec-{i}"),
                &bytes,
                &RecoveryMeta {
                    origin: RecoveryOrigin::Untitled,
                    display_name: format!("Recovered {i}"),
                    saved_at: UNIX_EPOCH + Duration::from_secs(1_000 + i),
                },
                &cancel,
            )
            .unwrap();
        }
        let mut recent = RecentFiles::new();
        for i in 0..6 {
            let path = dir.path.join(format!("design-{i}.omnia"));
            write_sample_omnia(&path, 1);
            recent.record(RecentEntry {
                path,
                opened: SystemTime::now(),
                center: (0, 0),
                zoom: 1.0,
                parts: 1,
                preview: None,
            });
        }
        cx.update(|cx| {
            cx.set_global(recent.clone());
            cx.set_global(RecoveryDir(rec_dir.clone()));
        });

        // Workspace launch defers Home disk scans (`UB1`): Home stays empty until entered.
        let (h, vcx) = open(cx);
        vcx.update(|_, cx| {
            let home = h.shell.read(cx).home().read(cx);
            assert!(home.recent_entries().is_empty());
            assert!(home.recovery_entries().is_empty());
        });

        // Dismiss the workspace launch RecoveryDialog ("Later") before switching to Home.
        if vcx.debug_bounds("modal-scrim").is_some() {
            keys(vcx, "escape");
        }

        // Entering Home populates entries and caps Home Grid at 6 total cards (2 recovery + 4 recent).
        keys(vcx, "ctrl-shift-h");
        vcx.update(|_, cx| {
            let home = h.shell.read(cx).home().read(cx);
            let (vis_rec, vis_recent) = home.filtered_cards();
            assert_eq!(vis_rec.len(), 2);
            assert_eq!(vis_recent.len(), 4);
            assert_eq!(vis_rec.len() + vis_recent.len(), MAX_HOME_GRID_RECENT);
        });
    }

    #[gpui::test]
    fn u4_6_save_captures_preview_summary_in_recent_ron_and_renders_home_card_preview(
        cx: &mut TestAppContext,
    ) {
        let dir = HomeTempDir::new("save_preview");
        let recent_path = dir.path.join("recent.ron");
        let target = dir.path.join("rc-filter.omnia");
        write_sample_omnia(&target, 2);

        cx.update(|cx| {
            cx.set_global(RecentFilesPath(recent_path.clone()));
            cx.set_global(RecentFiles::default());
        });

        let (h, cx) = open(cx);
        cx.update(|window, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.open_paths(vec![target.clone()], window, cx));
        });
        cx.run_until_parked();

        // Modify the opened document with a wire and save so `record_recent_for_doc` captures the
        // updated preview summary on save (`UD15`, `U4.6`).
        cx.update(|_, cx| {
            let doc_handle = h.workspace.read(cx).active_document().unwrap().clone();
            let raw_doc = doc_handle.read(cx).doc().clone();
            raw_doc.update(cx, |doc, cx| {
                doc.apply(omnia_doc::Command::AddWires(vec![omnia_doc::Wire {
                    a: omnia_doc::Pt { x: 0, y: 0 },
                    b: omnia_doc::Pt {
                        x: 4 * omnia_doc::GRID_NM,
                        y: 0,
                    },
                }]))
                .unwrap();
                cx.notify();
            });
            doc_handle.update(cx, |doc, cx| doc.sync(cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| ws.save_active(window, cx));
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let recent = cx.global::<RecentFiles>();
            let entry = recent.get(&target).expect("saved entry recorded");
            let preview = entry.preview.as_ref().expect("preview captured on save");
            assert_eq!(preview.boxes.len(), 2);
            assert_eq!(preview.wires.len(), 1);
        });

        // Persisted `recent.ron` carries the preview summary and reloads identically.
        let reloaded = RecentFiles::load(&recent_path).expect("load persisted recent.ron");
        let persisted_preview = reloaded
            .get(&target)
            .and_then(|e| e.preview.as_ref())
            .expect("persisted preview present");
        assert_eq!(persisted_preview.boxes.len(), 2);
        assert_eq!(persisted_preview.wires.len(), 1);

        // Switching to Home mounts the quad preview element inside card 0's thumbnail.
        keys(cx, "ctrl-shift-h");
        cx.run_until_parked();
        assert!(cx.debug_bounds("home-recent-card-0").is_some());
        assert!(cx.debug_bounds("home-recent-preview-0").is_some());
    }

    #[gpui::test]
    fn u3_8_home_20_recent_entries_dedup_chirp_cache_and_new_design_transition(
        cx: &mut TestAppContext,
    ) {
        let dir = HomeTempDir::new("u3_8_home_20");
        let recent_path = dir.path.join("recent.ron");
        let big_preview = preview::PreviewSummary {
            symbols: std::sync::Arc::from([]),
            bounds: preview::PreviewBox {
                min_x: 0,
                min_y: 0,
                max_x: 20_000_000,
                max_y: 20_000_000,
            },
            boxes: Arc::from(
                (0..1000)
                    .map(|i| preview::PreviewBox {
                        min_x: (i % 40) * 400_000,
                        min_y: (i / 40) * 400_000,
                        max_x: (i % 40) * 400_000 + 200_000,
                        max_y: (i / 40) * 400_000 + 200_000,
                    })
                    .collect::<Vec<_>>(),
            ),
            wires: Arc::from(
                (0..1000)
                    .map(|i| preview::PreviewWire {
                        vertical: i % 2 == 0,
                        line: (i % 40) * 400_000,
                        start: 0,
                        end: 10_000_000,
                    })
                    .collect::<Vec<_>>(),
            ),
        };
        let mut recent = RecentFiles::new();
        for idx in 0..RECENT_FILES_MAX {
            let folder = dir.path.join(format!("proj-{}", idx % 4));
            let path = folder.join(format!("design-{idx:02}.omnia"));
            write_sample_omnia(&path, 2);
            recent.record(RecentEntry {
                path,
                opened: SystemTime::now(),
                center: (0, 0),
                zoom: 1.0,
                parts: 2,
                preview: Some(big_preview.clone()),
            });
        }
        let parsed =
            RecentFiles::from_ron_str(&recent.to_ron_string().expect("serialize 20 entries"))
                .expect("reload 20 entries");
        assert_eq!(parsed.len(), RECENT_FILES_MAX);
        std::fs::write(&recent_path, parsed.to_ron_string().unwrap()).expect("write recent.ron");
        let reloaded = RecentFiles::load_or_default(&recent_path).into_value();
        assert_eq!(reloaded.len(), RECENT_FILES_MAX);

        let folders = build_project_folders(reloaded.entries());
        assert_eq!(folders.len(), 4);
        assert!(folders.iter().all(|f| f.count == 5));

        let (shell, home, vcx) = open_on_home(cx, reloaded, None);
        vcx.update(|_, cx| {
            let h = home.read(cx);
            assert_eq!(h.recent_entries().len(), RECENT_FILES_MAX);
            assert_eq!(h.projects().len(), 4);
            let (_, vis_recent) = h.filtered_cards();
            assert_eq!(vis_recent.len(), MAX_HOME_GRID_RECENT);
            assert!(h.chirp_cache.borrow().is_some());
        });

        // Re-rendering Home reuses cached chirp geometry and transitions cleanly to Workspace.
        let prev_renders = vcx.update(|_, cx| home.read(cx).render_count());
        vcx.update(|_, cx| home.update(cx, |_, cx| cx.notify()));
        vcx.run_until_parked();
        vcx.update(|_, cx| assert!(home.read(cx).render_count() > prev_renders));

        keys(vcx, "ctrl-n");
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            let s = shell.read(cx);
            assert!(matches!(s.screen(), crate::shell::Screen::Workspace(_)));
            assert_eq!(s.workspace_entity().read(cx).documents().len(), 1);
        });
    }

    #[gpui::test]
    fn home_menu_bar_shows_only_file_and_help_and_ignores_hidden_access_keys(
        cx: &mut TestAppContext,
    ) {
        let (_shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
        let menu = cx.update(|_, cx| home.read(cx).menu_bar().clone());

        assert!(cx.debug_bounds("menu-file").is_some(), "File shown on Home");
        assert!(cx.debug_bounds("menu-help").is_some(), "Help shown on Home");
        for hidden in [
            "menu-edit",
            "menu-view",
            "menu-place",
            "menu-simulate",
            "menu-tools",
            "menu-reports",
            "menu-window",
        ] {
            assert!(
                cx.debug_bounds(hidden).is_none(),
                "{hidden} must be hidden on Home"
            );
        }

        // Alt+letter shortcuts for omitted menus are ignored on Home.
        for key in [
            "alt-e", "alt-v", "alt-p", "alt-s", "alt-t", "alt-r", "alt-w",
        ] {
            keys(cx, key);
            cx.update(|_, cx| {
                assert_eq!(
                    menu.read(cx).mode(),
                    MenuBarMode::Closed,
                    "{key} must not open a menu on Home"
                );
            });
        }

        // F10 + Right/Left cycles strictly between File and Help (armed and open); Alt+H opens Help.
        keys(cx, "f10");
        cx.update(|_, cx| {
            assert_eq!(
                menu.read(cx).mode(),
                MenuBarMode::Armed(crate::actions::TopMenu::File)
            );
        });
        keys(cx, "right");
        cx.update(|_, cx| {
            assert_eq!(
                menu.read(cx).mode(),
                MenuBarMode::Armed(crate::actions::TopMenu::Help)
            );
        });
        keys(cx, "right");
        cx.update(|_, cx| {
            assert_eq!(
                menu.read(cx).mode(),
                MenuBarMode::Armed(crate::actions::TopMenu::File)
            );
        });
        keys(cx, "left");
        cx.update(|_, cx| {
            assert_eq!(
                menu.read(cx).mode(),
                MenuBarMode::Armed(crate::actions::TopMenu::Help)
            );
        });
        keys(cx, "left");
        cx.update(|_, cx| {
            assert_eq!(
                menu.read(cx).mode(),
                MenuBarMode::Armed(crate::actions::TopMenu::File)
            );
        });
        keys(cx, "down");
        cx.update(|_, cx| {
            assert_eq!(
                menu.read(cx).mode(),
                MenuBarMode::Open(crate::actions::TopMenu::File)
            );
        });
        keys(cx, "right");
        cx.update(|_, cx| {
            assert_eq!(
                menu.read(cx).mode(),
                MenuBarMode::Open(crate::actions::TopMenu::Help)
            );
        });
        keys(cx, "right");
        cx.update(|_, cx| {
            assert_eq!(
                menu.read(cx).mode(),
                MenuBarMode::Open(crate::actions::TopMenu::File)
            );
        });
        keys(cx, "left");
        cx.update(|_, cx| {
            assert_eq!(
                menu.read(cx).mode(),
                MenuBarMode::Open(crate::actions::TopMenu::Help)
            );
        });
        keys(cx, "escape");
        keys(cx, "alt-h");
        cx.update(|_, cx| {
            assert_eq!(
                menu.read(cx).mode(),
                MenuBarMode::Open(crate::actions::TopMenu::Help)
            );
        });
        keys(cx, "escape");
    }

    #[gpui::test]
    fn clicking_editor_title_logo_returns_to_home(cx: &mut TestAppContext) {
        let (shell, _home, cx) = open_on_home(cx, RecentFiles::new(), None);

        // Open a new design so we are in the Workspace editor.
        keys(cx, "ctrl-n");
        cx.update(|_, cx| {
            assert!(matches!(
                shell.read(cx).screen(),
                crate::shell::Screen::Workspace(_)
            ));
        });
        assert!(
            cx.debug_bounds("title-logo").is_some(),
            "editor title bar renders title-logo"
        );

        // 1. Ordinary click from sheet focus returns to Home.
        click_on(cx, "title-logo");
        cx.update(|_, cx| {
            assert!(matches!(
                shell.read(cx).screen(),
                crate::shell::Screen::Home(_)
            ));
        });

        // 2. Clicking title-logo while a top-level menu is open closes it and returns to Home.
        cx.update(|window, cx| shell.update(cx, |s, cx| s.show_workspace(window, cx)));
        cx.run_until_parked();
        keys(cx, "alt-f");
        cx.update(|_, cx| {
            let ws = shell.read(cx).workspace_entity();
            assert_eq!(
                ws.read(cx).menu_bar().unwrap().read(cx).mode(),
                MenuBarMode::Open(crate::actions::TopMenu::File)
            );
        });
        click_on(cx, "title-logo");
        cx.update(|_, cx| {
            assert!(matches!(
                shell.read(cx).screen(),
                crate::shell::Screen::Home(_)
            ));
            let ws = shell.read(cx).workspace_entity();
            assert_eq!(
                ws.read(cx).menu_bar().unwrap().read(cx).mode(),
                MenuBarMode::Closed
            );
        });

        // 3. Clicking title-logo with non-sheet (toolbar/chrome) focus still returns to Home.
        cx.update(|window, cx| shell.update(cx, |s, cx| s.show_workspace(window, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let ws = shell.read(cx).workspace_entity();
            let menu_focus = ws
                .read(cx)
                .menu_bar()
                .unwrap()
                .read(cx)
                .focus_handle()
                .clone();
            window.focus(&menu_focus, cx);
        });
        cx.run_until_parked();
        click_on(cx, "title-logo");
        cx.update(|_, cx| {
            assert!(matches!(
                shell.read(cx).screen(),
                crate::shell::Screen::Home(_)
            ));
        });

        // 4. An open modal dialog occludes title-logo so clicking its position stays on Workspace.
        cx.update(|window, cx| shell.update(cx, |s, cx| s.show_workspace(window, cx)));
        cx.run_until_parked();
        let logo_center = cx
            .debug_bounds("title-logo")
            .expect("title-logo bounds")
            .center();
        keys(cx, "ctrl-,");
        cx.update(|_, cx| assert!(shell.read(cx).has_open_modal(cx)));
        cx.simulate_click(logo_center, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(shell.read(cx).has_open_modal(cx));
            assert!(matches!(
                shell.read(cx).screen(),
                crate::shell::Screen::Workspace(_)
            ));
        });
        keys(cx, "escape");
    }

    #[gpui::test]
    fn home_bare_title_bar_omits_drawn_window_title(cx: &mut TestAppContext) {
        let (_shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);

        // UK2 / UD1: on Home the sidebar already displays the Omnia wordmark, so the bare title
        // bar omits the drawn centred title slot while keeping the OS window title as "Omnia".
        assert!(
            cx.debug_bounds("window-title").is_none(),
            "bare Home title bar must not draw window-title text"
        );
        cx.update(|_, cx| {
            let title_bar = home.read(cx).title_bar().read(cx);
            assert!(title_bar.is_bare());
            assert_eq!(title_bar.title().as_ref(), "Omnia");
        });

        // Opening a design switches to the editor, which draws the centred title slot.
        keys(cx, "ctrl-n");
        assert!(
            cx.debug_bounds("window-title").is_some(),
            "editor title bar must draw window-title"
        );
    }
}
