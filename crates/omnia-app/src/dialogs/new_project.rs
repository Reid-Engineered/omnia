//! Modal New project dialog (`UD26`, `UD5`, `UD16`, `UINV12`, `UINV13`): asks for a name and a
//! location, and creates the folder.

use super::{attach_dialog_nav, dialog_card, prefs::inline_error_banner};
use crate::{
    theme::{self, ThemeObserver},
    widgets::{
        ButtonVariant, TextButton,
        text_field::{TextField, TextFieldEvent, single_line},
    },
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable as _, FontWeight, IntoElement,
    ParentElement as _, PathPromptOptions, Render, Role, SharedString, Window, div, prelude::*, px,
};
use omnia_theme::Theme;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewProjectDialogEvent {
    /// The folder now exists.
    Created(PathBuf),
    Cancel,
}

/// The field an error is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Input {
    Name,
    Location,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CreateError {
    input: Input,
    message: SharedString,
}

impl CreateError {
    fn new(input: Input, message: impl Into<SharedString>) -> Self {
        Self {
            input,
            message: message.into(),
        }
    }
}

/// Why `name` cannot name a project folder. The same names are refused on every system, so a
/// project can be copied from one to another.
fn name_error(name: &str) -> Option<&'static str> {
    const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
    if name.is_empty() {
        return Some("Enter a name for the project.");
    }
    if name.starts_with('.') {
        return Some("The name can't start with a dot.");
    }
    if name.ends_with('.') {
        return Some("The name can't end with a dot.");
    }
    if name
        .chars()
        .any(|c| c.is_control() || r#"/\:*?"<>|"#.contains(c))
    {
        return Some(r#"The name can't contain / \ : * ? " < > or |."#);
    }
    // Windows keeps device names for itself, also with an extension.
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let upper = stem.to_uppercase();
    let port = ["COM", "LPT"]
        .iter()
        .filter_map(|prefix| upper.strip_prefix(prefix))
        .any(|digit| {
            matches!(
                digit,
                "1" | "2"
                    | "3"
                    | "4"
                    | "5"
                    | "6"
                    | "7"
                    | "8"
                    | "9"
                    | "\u{b9}"
                    | "\u{b2}"
                    | "\u{b3}"
            )
        });
    if port || RESERVED.contains(&upper.as_str()) {
        return Some("Windows keeps this name for itself. Choose another.");
    }
    None
}

/// The folder that `name` in `location` stands for, or what is wrong with them. Reads no disk.
fn project_folder(name: &str, location: &str) -> Result<PathBuf, CreateError> {
    let name = name.trim();
    if let Some(message) = name_error(name) {
        return Err(CreateError::new(Input::Name, message));
    }
    if location.trim().is_empty() {
        return Err(CreateError::new(Input::Location, "Choose a location."));
    }
    let location = Path::new(location);
    if !location.is_absolute() {
        return Err(CreateError::new(
            Input::Location,
            "Enter the full path of the location.",
        ));
    }
    Ok(location.join(name))
}

/// Whether the one-line field holds `text` unchanged.
fn fits_field(text: &str) -> bool {
    single_line(text) == text
}

/// Never `create_dir_all`: a mistyped location is an error, not more new folders.
fn create_folder(folder: &Path) -> io::Result<()> {
    use io::ErrorKind;
    fs::create_dir(folder).map_err(|err| match err.kind() {
        // The system refuses a part of the location the same way as the name.
        ErrorKind::InvalidFilename | ErrorKind::InvalidInput
            if !folder.parent().is_some_and(Path::is_dir) =>
        {
            ErrorKind::NotFound.into()
        }
        _ => err,
    })
}

fn describe(err: &io::Error) -> CreateError {
    use io::ErrorKind;
    match err.kind() {
        ErrorKind::AlreadyExists => CreateError::new(
            Input::Name,
            "Something with this name is already there. Choose another name, or use Add folder\u{2026} \
             on Projects for a folder you already have.",
        ),
        ErrorKind::InvalidFilename | ErrorKind::InvalidInput => {
            CreateError::new(Input::Name, "The system does not accept this name.")
        }
        ErrorKind::NotFound | ErrorKind::NotADirectory => {
            CreateError::new(Input::Location, "There is no folder at this location.")
        }
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => CreateError::new(
            Input::Location,
            "Omnia can't create folders in this location. Choose another.",
        ),
        _ => CreateError::new(
            Input::Location,
            format!("Could not create the folder: {err}"),
        ),
    }
}

/// Where the dialog offers to create a project when no other one suggests a place: the
/// person's Documents folder, or their home folder without one.
pub(crate) fn default_location() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)?;
    let documents = home.join("Documents");
    Some(if documents.is_dir() { documents } else { home })
}

pub struct NewProjectDialog {
    name: Entity<TextField>,
    location: Entity<TextField>,
    browse: FocusHandle,
    cancel: FocusHandle,
    create: FocusHandle,
    error: Option<CreateError>,
    /// The folder is being created.
    busy: bool,
    /// The folder picker is open.
    browsing: bool,
    /// Tells a creation that has not started yet not to.
    cancelled: Arc<AtomicBool>,
    /// It was cancelled, or its folder was created.
    closed: bool,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl EventEmitter<NewProjectDialogEvent> for NewProjectDialog {}

impl NewProjectDialog {
    pub fn new(location: Option<&Path>, window: &Window, cx: &mut Context<Self>) -> Self {
        // A location that is not Unicode, or not one line, cannot be shown as it is.
        let location = location
            .and_then(Path::to_str)
            .filter(|text| fits_field(text))
            .unwrap_or_default();
        Self {
            name: field("Name", "", window, cx),
            location: field("Location", location, window, cx),
            browse: cx.focus_handle(),
            cancel: cx.focus_handle(),
            create: cx.focus_handle(),
            error: None,
            busy: false,
            browsing: false,
            cancelled: Arc::default(),
            closed: false,
            renders: 0,
            theme_observer: ThemeObserver::default(),
        }
    }

    /// The name field.
    pub fn default_focus(&self, cx: &App) -> FocusHandle {
        self.name.focus_handle(cx)
    }

    /// The message shown for the last attempt.
    pub fn error(&self) -> Option<&str> {
        self.error.as_ref().map(|error| error.message.as_ref())
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// Closes the dialog, and drops a creation that has not started. A folder made just before that
    /// stays: by then its path may lead to something else, so nothing is ever deleted.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if !self.closed {
            self.closed = true;
            self.cancelled.store(true, Ordering::Relaxed);
            cx.emit(NewProjectDialogEvent::Cancel);
        }
    }

    fn set_error(&mut self, error: Option<CreateError>, cx: &mut Context<Self>) {
        let input = error.as_ref().map(|error| error.input);
        self.name.update(cx, |field, cx| {
            field.set_invalid(input == Some(Input::Name), cx)
        });
        self.location.update(cx, |field, cx| {
            field.set_invalid(input == Some(Input::Location), cx)
        });
        self.error = error;
        cx.notify();
    }

    /// Creates the folder in the background, since its location may be a slow drive.
    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.closed {
            return;
        }
        let folder = project_folder(self.name.read(cx).text(), self.location.read(cx).text());
        let folder = match folder {
            Ok(folder) => folder,
            Err(error) => return self.set_error(Some(error), cx),
        };
        self.busy = true;
        self.set_error(None, cx);
        let cancelled = Arc::clone(&self.cancelled);
        cx.spawn(async move |this, cx| {
            let made = folder.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    if cancelled.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    create_folder(&made)
                })
                .await;
            let _ = this.update(cx, |dialog, cx| dialog.finish(folder, result, cx));
        })
        .detach();
    }

    fn finish(&mut self, folder: PathBuf, result: io::Result<()>, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.busy = false;
        match result {
            Ok(()) => {
                self.closed = true;
                cx.emit(NewProjectDialogEvent::Created(folder));
            }
            Err(err) => self.set_error(Some(describe(&err)), cx),
        }
    }

    /// Asks for the location with the native picker (`UG4`).
    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.browsing {
            return;
        }
        self.browsing = true;
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = picked.await;
            let _ = this.update_in(cx, |dialog, window, cx| {
                dialog.browsing = false;
                if let Ok(picked) = picked {
                    dialog.on_location_picked(picked, window, cx);
                }
            });
        })
        .detach();
    }

    fn on_location_picked(
        &mut self,
        picked: gpui::Result<Option<Vec<PathBuf>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.closed {
            return;
        }
        let error = match picked {
            Ok(folders) => {
                let Some(folder) = folders.into_iter().flatten().next() else {
                    return;
                };
                match folder.to_str() {
                    // The field holds one line. Changing a path to fit would name another folder.
                    Some(text) if fits_field(text) => {
                        self.location
                            .update(cx, |field, cx| field.set_text(text, window, cx));
                        return self.set_error(None, cx);
                    }
                    _ => "Omnia can't store the path of this folder. Choose another.",
                }
            }
            Err(_) => "No folder picker is available. Type the location instead.",
        };
        self.set_error(Some(CreateError::new(Input::Location, error)), cx);
    }
}

fn field(
    label: &'static str,
    text: &str,
    window: &Window,
    cx: &mut Context<NewProjectDialog>,
) -> Entity<TextField> {
    let field = cx.new(|cx| {
        let mut field = TextField::new(label, "", cx);
        field.set_text(text, window, cx);
        field
    });
    cx.subscribe(
        &field,
        |dialog, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Changed if dialog.error.is_some() => dialog.set_error(None, cx),
            TextFieldEvent::Changed => {}
            TextFieldEvent::Submit => dialog.submit(cx),
            TextFieldEvent::Cancel => dialog.cancel(cx),
        },
    )
    .detach();
    field
}

/// A field under its label, with an optional button beside it.
fn labelled(
    id: &'static str,
    label: &'static str,
    field: &Entity<TextField>,
    button: Option<TextButton>,
    active: &Theme,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .font_family("Inter")
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(12.5))
                .text_color(theme::color(active.text_primary))
                .child(label),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id(id)
                        .debug_selector(move || id.to_owned())
                        .flex_1()
                        .min_w_0()
                        .font_family("Inter")
                        .text_size(px(13.0))
                        .child(field.clone()),
                )
                .children(button),
        )
}

impl Render for NewProjectDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let title = "New project";
        let browse = TextButton::new("dialog-new-project-browse", "Browse\u{2026}")
            .variant(ButtonVariant::Plain)
            .focus_handle(&self.browse)
            .on_click(cx.listener(|dialog, _, window, cx| dialog.browse(window, cx)));
        let card = dialog_card("dialog-new-project", title, active)
            .child(
                div()
                    .id("dialog-new-project-title")
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label(title)
                    .font_family("Inter")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.0))
                    .text_color(theme::color(active.text_primary))
                    .child(title),
            )
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(13.0))
                    .text_color(theme::color(active.text_secondary))
                    .child("Creates a folder for your designs and adds it to Projects."),
            )
            .child(labelled(
                "dialog-new-project-name",
                "Name",
                &self.name,
                None,
                active,
            ))
            .child(labelled(
                "dialog-new-project-location",
                "Location",
                &self.location,
                Some(browse),
                active,
            ))
            .when_some(self.error.clone(), |card, error| {
                card.child(inline_error_banner(
                    "dialog-new-project-error",
                    error.message,
                    active,
                ))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .pt(px(4.0))
                    .child(
                        TextButton::new("dialog-new-project-cancel", "Cancel")
                            .variant(ButtonVariant::Plain)
                            .focus_handle(&self.cancel)
                            .on_click(cx.listener(|dialog, _, _, cx| dialog.cancel(cx))),
                    )
                    .child(
                        TextButton::new(
                            "dialog-new-project-create",
                            if self.busy {
                                "Creating\u{2026}"
                            } else {
                                "Create"
                            },
                        )
                        .variant(ButtonVariant::Primary)
                        .focus_handle(&self.create)
                        .on_click(cx.listener(|dialog, _, _, cx| dialog.submit(cx))),
                    ),
            );

        let handles = vec![
            self.name.focus_handle(cx),
            self.location.focus_handle(cx),
            self.browse.clone(),
            self.cancel.clone(),
            self.create.clone(),
        ];
        let window_handle = window.window_handle();
        let activate = cx.weak_entity();
        let cancel = cx.weak_entity();
        attach_dialog_nav(
            card,
            handles,
            0,
            move |idx, cx| {
                let activate = activate.clone();
                // Needs the window for the picker, which `attach_dialog_nav` does not pass on.
                cx.defer(move |cx| {
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = activate.update(cx, |dialog, cx| match idx {
                            2 => dialog.browse(window, cx),
                            3 => dialog.cancel(cx),
                            _ => dialog.submit(cx),
                        });
                    });
                });
            },
            move |cx| {
                let _ = cancel.update(cx, |dialog, cx| dialog.cancel(cx));
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        home::{
            HomeEvent, HomeScreen, HomeSection,
            tests::{HomeTempDir, open_on_home, write_sample_omnia},
        },
        persist::{ProjectList, ProjectsPath, RecentEntry, RecentFiles},
        shell::{Screen, Shell, test_support::*},
    };
    use gpui::{TestAppContext, VisualTestContext};

    /// Home with `dir` as the place the dialog offers, from the saved project `dir/seed`.
    fn open_beside_seed<'a>(
        cx: &'a mut TestAppContext,
        dir: &HomeTempDir,
    ) -> (Entity<Shell>, Entity<HomeScreen>, &'a mut VisualTestContext) {
        let seed = dir.path.join("seed");
        fs::create_dir_all(&seed).expect("seed project");
        cx.update(|cx| {
            let mut list = ProjectList::new();
            list.add(seed).expect("add seed");
            cx.set_global(list);
            cx.set_global(ProjectsPath(dir.path.join("projects.ron")));
        });
        open_on_home(cx, RecentFiles::new(), None)
    }

    fn dialog(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
    ) -> Option<Entity<NewProjectDialog>> {
        cx.update(|_, cx| {
            let modal = shell.read(cx).modal_layer().read(cx);
            modal.active_dialog()?.clone().downcast().ok()
        })
    }

    fn error(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
        let dialog = dialog(shell, cx).expect("the dialog stays open");
        cx.update(|_, cx| dialog.read(cx).error().expect("an error").to_owned())
    }

    fn set_location(shell: &Entity<Shell>, cx: &mut VisualTestContext, text: &str) {
        let dialog = dialog(shell, cx).expect("open");
        cx.update(|window, cx| {
            let field = dialog.read(cx).location.clone();
            field.update(cx, |field, cx| field.set_text(text, window, cx));
        });
    }

    fn saved(cx: &mut VisualTestContext) -> Vec<PathBuf> {
        cx.update(|_, cx| {
            let entries = cx.global::<ProjectList>().entries();
            entries.iter().map(|entry| entry.path.clone()).collect()
        })
    }

    #[test]
    fn ud26_names_a_system_refuses_are_refused_everywhere() {
        for name in [
            "",
            ".",
            "..",
            ".git",
            "amp.",
            "a/b",
            "a\\b",
            "a:b",
            "a*",
            "a?",
            "a\"b",
            "<a>",
            "a|b",
            "a\u{0}b",
            "a\nb",
            "CON",
            "nul",
            "Aux.old",
            "com1",
            "LPT9.txt",
            "con .x",
            "COM\u{b9}",
        ] {
            assert!(name_error(name).is_some(), "{name:?}");
        }
        for name in [
            "amp",
            "Power supply",
            "psu v1.2",
            "\u{fc}bertrager",
            "\u{96fb}\u{6e90}",
            "COM",
            "COM0",
            "COM10",
            "console",
            "-x",
        ] {
            assert_eq!(name_error(name), None, "{name:?}");
        }
    }

    #[test]
    fn ud26_the_folder_is_the_trimmed_name_in_a_full_path() {
        let root = std::env::temp_dir();
        let text = root.to_str().expect("Unicode temp dir");
        assert_eq!(project_folder("  amp ", text), Ok(root.join("amp")));
        for location in ["", "  ", "designs", "./designs", "~/designs"] {
            let error = project_folder("amp", location).expect_err(location);
            assert_eq!(error.input, Input::Location);
        }
    }

    /// What each refusal by the system is called, for systems this test does not run on.
    #[test]
    fn ud26_system_refusals_name_the_field_to_change() {
        use io::ErrorKind::*;
        for (kind, input) in [
            (AlreadyExists, Input::Name),
            (InvalidFilename, Input::Name),
            (NotFound, Input::Location),
            (NotADirectory, Input::Location),
            (PermissionDenied, Input::Location),
            (ReadOnlyFilesystem, Input::Location),
            (StorageFull, Input::Location),
        ] {
            assert_eq!(describe(&kind.into()).input, input, "{kind:?}");
        }
    }

    #[gpui::test]
    fn ud26_new_project_is_created_saved_and_opened(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project");
        let (shell, home, cx) = open_beside_seed(cx, &dir);
        click_on(cx, "home-nav-projects");
        click_on(cx, "home-new-project");
        cx.run_until_parked();
        let open = dialog(&shell, cx).expect("open");
        cx.update(|window, cx| {
            let dialog = open.read(cx);
            assert!(dialog.default_focus(cx).is_focused(window));
            assert_eq!(
                Path::new(dialog.location.read(cx).text()),
                dir.path,
                "beside the project added last"
            );
        });
        cx.simulate_input("amp");
        keys(cx, "enter");
        cx.run_until_parked();

        let amp = dir.path.join("amp");
        assert!(amp.is_dir());
        assert_eq!(saved(cx), [dir.path.join("seed"), amp.clone()]);
        let on_disk = ProjectList::load(&dir.path.join("projects.ron")).expect("saved list");
        assert!(on_disk.contains(&amp));
        cx.update(|window, cx| {
            assert!(!shell.read(cx).has_open_modal(cx));
            let home = home.read(cx);
            assert_eq!(home.section(), HomeSection::Projects);
            assert_eq!(home.selected_project(), Some(amp.as_path()));
            assert!(home.focus_handle(cx).is_focused(window));
        });

        // A design started here is offered this folder by Save As, and then keeps its own.
        keys(cx, "ctrl-n");
        cx.run_until_parked();
        for (chosen, expected) in [(None, &amp), (Some("x.omnia"), &amp), (None, &dir.path)] {
            keys(cx, "ctrl-shift-s");
            cx.run_until_parked();
            assert!(cx.did_prompt_for_new_path());
            let (expected, chosen) = (expected.clone(), chosen.map(|name| dir.path.join(name)));
            let saved = chosen.is_some();
            cx.simulate_new_path_selection(move |offered| {
                assert_eq!(offered, expected);
                chosen
            });
            cx.run_until_parked();
            if saved {
                cx.update(|_, cx| {
                    let ws = shell.read(cx).workspace_entity().read(cx);
                    let doc = ws.active_document().expect("a design").read(cx);
                    assert_eq!(doc.save_folder(), None);
                });
            }
        }
    }

    /// UD15's dashed card opens the dialog too, also when only recent folders are listed.
    #[gpui::test]
    fn ud15_the_dashed_card_opens_the_dialog(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project-card");
        let (shell, home, cx) = open_beside_seed(cx, &dir);
        click_on(cx, "home-nav-projects");
        click_on(cx, "home-new-project-card");
        cx.run_until_parked();
        assert!(dialog(&shell, cx).is_some());
        keys(cx, "escape");
        cx.run_until_parked();
        assert!(dialog(&shell, cx).is_none());

        // Nothing saved and nothing recent: the empty band and the header button remain.
        cx.update(|_, cx| {
            cx.set_global(ProjectList::new());
            home.update(cx, |home, cx| home.refresh(cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("home-projects-empty").is_some());
        assert!(cx.debug_bounds("home-new-project-card").is_none());

        let design = dir.path.join("studies").join("a.omnia");
        write_sample_omnia(&design, 1);
        let mut recent = RecentFiles::new();
        recent.record(RecentEntry {
            path: design,
            opened: std::time::SystemTime::now(),
            center: (0, 0),
            zoom: 1.0,
            parts: 1,
            preview: Default::default(),
        });
        cx.update(|_, cx| {
            cx.set_global(recent);
            home.update(cx, |home, cx| home.refresh(cx));
        });
        cx.run_until_parked();
        click_on(cx, "home-new-project-card");
        cx.run_until_parked();
        assert!(dialog(&shell, cx).is_some());
    }

    /// Only a design started from an opened project is offered its folder.
    #[gpui::test]
    fn ud26_save_as_offers_no_project_folder_elsewhere(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project-elsewhere");
        let (shell, home, cx) = open_beside_seed(cx, &dir);
        let folder = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = shell.read(cx).workspace_entity().read(cx);
                let doc = ws.active_document().expect("a design").read(cx);
                doc.save_folder().map(Path::to_path_buf)
            })
        };
        let seed = dir.path.join("seed");
        cx.update(|_, cx| home.update(cx, |home, cx| home.show_saved_project(seed.clone(), cx)));
        keys(cx, "ctrl-n");
        cx.run_until_parked();
        assert_eq!(folder(cx), Some(seed.clone()));
        // Started from the workspace, whatever Home last showed.
        keys(cx, "ctrl-n");
        cx.run_until_parked();
        assert_eq!(folder(cx), None);

        // From Home without an opened project.
        keys(cx, "ctrl-shift-h");
        cx.update(|_, cx| home.update(cx, |home, cx| home.set_section(HomeSection::Home, cx)));
        keys(cx, "ctrl-n");
        cx.run_until_parked();
        assert_eq!(folder(cx), None);

        // The last scan does not decide: a folder it missed may be back.
        fs::remove_dir(&seed).expect("remove seed");
        keys(cx, "ctrl-shift-h");
        cx.run_until_parked();
        cx.update(|_, cx| home.update(cx, |home, cx| home.show_saved_project(seed.clone(), cx)));
        keys(cx, "ctrl-n");
        cx.run_until_parked();
        assert_eq!(folder(cx), Some(seed));
    }

    #[gpui::test]
    fn ud26_an_existing_name_is_an_error_and_is_left_alone(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project-existing");
        let design = dir.path.join("amp").join("a.omnia");
        write_sample_omnia(&design, 1);
        fs::write(dir.path.join("notes"), b"x").expect("a file");
        let (shell, _, cx) = open_beside_seed(cx, &dir);
        keys(cx, "ctrl-shift-n");
        cx.run_until_parked();
        cx.simulate_input("amp");
        keys(cx, "enter");
        cx.run_until_parked();
        assert!(error(&shell, cx).contains("already there"));
        assert!(design.is_file());
        // Typing clears the message; a file in the way is refused as well.
        keys(cx, "ctrl-a");
        cx.simulate_input("notes");
        let open = dialog(&shell, cx).expect("open");
        assert_eq!(
            cx.update(|_, cx| open.read(cx).error().map(str::to_owned)),
            None
        );
        keys(cx, "enter");
        cx.run_until_parked();
        assert!(error(&shell, cx).contains("already there"));
        assert_eq!(saved(cx), [dir.path.join("seed")]);
        // The dialog is still usable.
        keys(cx, "ctrl-a");
        cx.simulate_input("psu");
        keys(cx, "enter");
        cx.run_until_parked();
        assert!(dir.path.join("psu").is_dir());
        assert!(dialog(&shell, cx).is_none());
    }

    #[gpui::test]
    fn ud26_a_bad_name_or_location_creates_nothing(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project-bad");
        let (shell, _, cx) = open_beside_seed(cx, &dir);
        keys(cx, "ctrl-shift-n");
        cx.run_until_parked();
        click_on(cx, "dialog-new-project-create");
        cx.run_until_parked();
        assert!(error(&shell, cx).contains("Enter a name"));
        cx.simulate_input("a:b");
        keys(cx, "enter");
        cx.run_until_parked();
        assert!(error(&shell, cx).contains("can't contain"));

        // A location that does not exist is not created on the way.
        keys(cx, "ctrl-a");
        cx.simulate_input("amp");
        let missing = dir.path.join("missing");
        set_location(&shell, cx, missing.to_str().expect("Unicode"));
        keys(cx, "enter");
        cx.run_until_parked();
        assert!(error(&shell, cx).contains("no folder at this location"));
        assert!(!missing.exists());
        // Nor is a location the system refuses blamed on the name.
        let refused = dir.path.join("x".repeat(300));
        set_location(&shell, cx, refused.to_str().expect("Unicode"));
        keys(cx, "enter");
        cx.run_until_parked();
        assert!(error(&shell, cx).contains("no folder at this location"));
        assert_eq!(saved(cx), [dir.path.join("seed")]);
    }

    #[cfg(unix)]
    #[gpui::test]
    fn ud26_a_read_only_location_is_an_error(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = HomeTempDir::new("new-project-read-only");
        let locked = dir.path.join("locked");
        fs::create_dir(&locked).expect("folder");
        let mode = |mode| {
            fs::set_permissions(&locked, fs::Permissions::from_mode(mode)).expect("chmod");
        };
        let (shell, _, cx) = open_beside_seed(cx, &dir);
        mode(0o555);
        keys(cx, "ctrl-shift-n");
        cx.run_until_parked();
        cx.simulate_input("amp");
        set_location(&shell, cx, locked.to_str().expect("Unicode"));
        keys(cx, "enter");
        cx.run_until_parked();
        let shown = error(&shell, cx);
        mode(0o755);
        assert!(shown.contains("can't create folders"), "{shown}");
        assert_eq!(saved(cx), [dir.path.join("seed")]);
    }

    /// Esc and Cancel return focus to what opened the dialog (UINV12), and Tab stays inside it
    /// (UINV13).
    #[gpui::test]
    fn uinv12_uinv13_new_project_focus(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project-focus");
        let (shell, home, cx) = open_beside_seed(cx, &dir);
        let search = cx.update(|window, cx| {
            let focus = home.read(cx).search_field().focus_handle(cx);
            window.focus(&focus, cx);
            focus
        });
        keys(cx, "ctrl-shift-n");
        cx.run_until_parked();
        let open = dialog(&shell, cx).expect("open");
        let stops = cx.update(|_, cx| {
            let dialog = open.read(cx);
            [
                dialog.name.focus_handle(cx),
                dialog.location.focus_handle(cx),
                dialog.browse.clone(),
                dialog.cancel.clone(),
                dialog.create.clone(),
            ]
        });
        for stop in stops.iter().chain([&stops[0]]) {
            assert!(cx.update(|window, _| stop.is_focused(window)));
            keys(cx, "tab");
        }
        keys(cx, "escape");
        cx.run_until_parked();
        assert!(dialog(&shell, cx).is_none());
        assert!(cx.update(|window, _| search.is_focused(window)));

        // From the keyboard: Browse opens the picker once, and Cancel closes the dialog.
        keys(cx, "ctrl-shift-n");
        cx.run_until_parked();
        keys(cx, "tab tab enter");
        cx.run_until_parked();
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|_| None);
        cx.run_until_parked();
        assert!(!cx.did_prompt_for_paths());
        keys(cx, "tab enter");
        cx.run_until_parked();
        assert!(dialog(&shell, cx).is_none());
        assert!(cx.update(|window, _| search.is_focused(window)));
        assert_eq!(saved(cx), [dir.path.join("seed")]);
    }

    #[gpui::test]
    fn ug4_browse_fills_in_the_location(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project-browse");
        let picked = dir.path.join("designs");
        fs::create_dir(&picked).expect("folder");
        let (shell, _, cx) = open_beside_seed(cx, &dir);
        keys(cx, "ctrl-shift-n");
        cx.run_until_parked();
        let open = dialog(&shell, cx).expect("open");
        // Without a picker the location can still be typed.
        cx.update(|window, cx| {
            open.update(cx, |dialog, cx| {
                let missing = Err(io::Error::other("no portal").into());
                dialog.on_location_picked(missing, window, cx);
            });
        });
        assert!(error(&shell, cx).contains("No folder picker"));
        // A path the one-line field would change is refused, not turned into another folder.
        for line_break in ["\n", "\r", "\u{85}", "\u{2028}", "\u{2029}"] {
            let two_lines = dir.path.join(format!("designs{line_break}2"));
            cx.update(|window, cx| {
                open.update(cx, |dialog, cx| {
                    dialog.set_error(None, cx);
                    dialog.on_location_picked(Ok(Some(vec![two_lines])), window, cx);
                });
            });
            assert!(error(&shell, cx).contains("can't store"));
        }
        cx.update(|_, cx| {
            let location = open.read(cx).location.read(cx).text().to_owned();
            assert_eq!(Path::new(&location), dir.path);
        });

        cx.simulate_input("amp");
        click_on(cx, "dialog-new-project-browse");
        cx.run_until_parked();
        // A second click opens no second picker, whose answer could replace a later one.
        click_on(cx, "dialog-new-project-browse");
        cx.run_until_parked();
        let choice = picked.clone();
        cx.simulate_path_prompt_response(move |options| {
            assert!(options.directories && !options.files && !options.multiple);
            Some(vec![choice])
        });
        cx.run_until_parked();
        click_on(cx, "dialog-new-project-create");
        cx.run_until_parked();
        assert!(picked.join("amp").is_dir());
        assert!(!cx.did_prompt_for_paths());
    }

    /// A second Create while the first is under way does nothing.
    #[gpui::test]
    fn ud26_create_runs_once_at_a_time(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project-twice");
        let (shell, _, cx) = open_beside_seed(cx, &dir);
        keys(cx, "ctrl-shift-n");
        cx.run_until_parked();
        cx.simulate_input("amp");
        let open = dialog(&shell, cx).expect("open");
        cx.update(|window, cx| {
            open.update(cx, |dialog, cx| {
                dialog.submit(cx);
                dialog
                    .name
                    .update(cx, |field, cx| field.set_text("psu", window, cx));
                dialog.submit(cx);
            });
        });
        cx.run_until_parked();
        assert!(!dir.path.join("psu").exists());
        assert_eq!(saved(cx), [dir.path.join("seed"), dir.path.join("amp")]);
    }

    /// Quitting right after Create keeps the project: it is listed before the check for another
    /// name of the same folder, which a slow drive can hold up.
    #[gpui::test]
    fn ud26_a_created_project_is_listed_at_once(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project-at-once");
        let (shell, _, cx) = open_beside_seed(cx, &dir);
        keys(cx, "ctrl-shift-n");
        cx.run_until_parked();
        let amp = dir.path.join("amp");
        fs::create_dir(&amp).expect("the created folder");
        let open = dialog(&shell, cx).expect("open");
        cx.update(|_, cx| open.update(cx, |dialog, cx| dialog.finish(amp.clone(), Ok(()), cx)));
        // Nothing in the background has run yet.
        cx.update(|_, cx| crate::home::project_list::flush_projects(cx));
        let on_disk = ProjectList::load(&dir.path.join("projects.ron")).expect("saved list");
        assert!(on_disk.contains(&amp));
    }

    /// A project that had gone, created again through another name of its location, stays one
    /// project.
    #[cfg(unix)]
    #[gpui::test]
    fn ud26_a_project_created_under_another_name_is_not_listed_twice(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project-alias");
        let (shell, home, cx) = open_beside_seed(cx, &dir);
        let seed = dir.path.join("seed");
        fs::remove_dir(&seed).expect("remove seed");
        let link = dir.path.join("link");
        std::os::unix::fs::symlink(&dir.path, &link).expect("symlink");
        keys(cx, "ctrl-shift-n");
        cx.run_until_parked();
        cx.simulate_input("seed");
        set_location(&shell, cx, link.to_str().expect("Unicode"));
        keys(cx, "enter");
        cx.run_until_parked();
        assert_eq!(saved(cx), std::slice::from_ref(&seed));
        cx.update(|_, cx| assert_eq!(home.read(cx).selected_project(), Some(seed.as_path())));
    }

    /// Cancelled before its folder is created: neither the folder nor a project is left.
    #[gpui::test]
    fn ud26_cancelling_stops_a_creation(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project-cancel");
        let (shell, _, cx) = open_beside_seed(cx, &dir);
        keys(cx, "ctrl-shift-n");
        cx.run_until_parked();
        cx.simulate_input("amp");
        let open = dialog(&shell, cx).expect("open");
        cx.update(|_, cx| {
            open.update(cx, |dialog, cx| {
                dialog.submit(cx);
                assert!(dialog.busy);
                dialog.cancel(cx);
            });
        });
        cx.run_until_parked();
        assert!(dialog(&shell, cx).is_none());
        assert!(!dir.path.join("amp").exists());
        assert_eq!(saved(cx), [dir.path.join("seed")]);
    }

    /// A saved project whose folder had gone is the same project once it is created again.
    #[gpui::test]
    fn ud26_a_missing_project_can_be_created_again(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project-again");
        let (shell, home, cx) = open_beside_seed(cx, &dir);
        let seed = dir.path.join("seed");
        fs::remove_dir(&seed).expect("remove seed");
        cx.update(|_, cx| home.update(cx, |home, cx| home.refresh(cx)));
        keys(cx, "ctrl-shift-n");
        cx.run_until_parked();
        cx.simulate_input("seed");
        keys(cx, "enter");
        cx.run_until_parked();
        assert_eq!(saved(cx), std::slice::from_ref(&seed));
        cx.update(|_, cx| {
            let home = home.read(cx);
            assert_eq!(home.selected_project(), Some(seed.as_path()));
            assert_eq!(
                home.saved_projects()[0].contents.label().as_ref(),
                "0 sheets"
            );
            let ws = shell.read(cx).workspace_entity().read(cx);
            assert!(
                ws.toast_layer()
                    .expect("toasts")
                    .read(cx)
                    .toasts()
                    .is_empty()
            );
        });
    }

    /// From the workspace, the new project is shown on Home and the open design stays open.
    #[gpui::test]
    fn ud26_new_project_from_the_workspace_shows_home(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("new-project-workspace");
        let (shell, home, cx) = open_beside_seed(cx, &dir);
        cx.update(|_, cx| home.update(cx, |_, cx| cx.emit(HomeEvent::NewDesign)));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| matches!(shell.read(cx).screen(), Screen::Workspace(_))));
        keys(cx, "ctrl-shift-n");
        cx.run_until_parked();
        cx.simulate_input("amp");
        keys(cx, "enter");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let shell = shell.read(cx);
            assert!(matches!(shell.screen(), Screen::Home(_)));
            assert_eq!(shell.workspace_entity().read(cx).documents().len(), 1);
            let home = home.read(cx);
            assert_eq!(
                home.selected_project(),
                Some(dir.path.join("amp").as_path())
            );
            assert!(home.focus_handle(cx).is_focused(window));
        });
    }
}
