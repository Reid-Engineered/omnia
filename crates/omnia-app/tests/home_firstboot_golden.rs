//! U3.7: Home, First boot and dialog goldens (UD21, UD15, UK8, UK9, UH3). Renders the real
//! `Shell` at 1440x900 with `render_to_image` (G12) in both themes at scale factors 1.0, 1.25
//! and 1.5, and compares each image with `tests/golden/shell/<scene>-<theme>-<scale>.png`
//! under the golden rule in `omnia_golden` (at most 0.1% of pixels differ by more than 2/255
//! per channel). `OMNIA_GOLDEN_UPDATE=1` rewrites the PNGs.
//!
//! Scenes: `home` (six recent designs), `home-empty` (nothing recent), `home-recovery` (a
//! recovery card and a missing file among the recent ones), `first-boot`, and each modal
//! dialog over `home`: `dialog-preferences`, `dialog-shortcuts`, `dialog-about`,
//! `dialog-error-missing-file`, `dialog-unsaved-single`, `dialog-unsaved-multi` and
//! `dialog-recovery-offer`.
//!
//! U9.5 (UD26, UH8) adds Projects: `home-projects-empty`, `home-projects` (saved projects, one of
//! them gone, and recent folders), `home-project` and `home-project-missing` (the view of a saved
//! project) and `dialog-new-project`. Folder scans and previews are read in the background, so
//! each shot waits for `HomeScreen::is_settled`.
//!
//! Everything the screens read is a fixture under `CARGO_TARGET_TMPDIR`: `Prefs`,
//! `RecentFiles` and `RecoveryDir` are installed as globals before a screen is built, so no
//! run reads the user's real preferences, recent files or recovery copies, and nothing is
//! written outside `target/`. Relative times ("2 h ago") come from `opened = now - offset`
//! with each offset in the middle of its bucket, so the text is the same on every run.
//!
//! The goldens are committed only after UH3 approves the side-by-side in
//! `docs/measurements/U3.7.md`; until then a non-headless run reports the missing PNGs, as
//! `golden_shell` does for UH2. Skips under OMNIA_HEADLESS_CI and on Linux/FreeBSD (no
//! `render_to_image`, T0.8), like the other window tests.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, SystemTime},
};

use gpui::{
    App, AppContext, Context, Entity, IntoElement, Modifiers, MouseMoveEvent, OperatingSystem,
    ParentElement, PlatformInput, Render, Styled, Window, div, point, px, size,
};
use omnia_app::{
    FileError, FileErrorReport, ScreenSizeOverride, Shell, Workspace,
    dialogs::{
        AboutDialog, ErrorDialog, NewProjectDialog, PreferencesDialog, ShortcutsDialog,
        UnsavedDialog, UnsavedItem,
    },
    files,
    home::HomeSection,
    persist::{Prefs, ProjectList, RecentEntry, RecentFiles},
    recovery::{
        RecoveryDialog, RecoveryDir, RecoveryMeta, RecoveryOrigin, scan_recovery_dir,
        write_recovery_copy,
    },
    sim::{SelfTestOverride, SelfTestStatus},
    theme::{self, ActiveTheme, ThemeChoice},
};
use omnia_doc::{Command, Doc, GRID_NM, Orient, Pt, Wire};
use omnia_golden::{Hooks, SCALE_FACTORS, Shot, Shots, Suite, scale_tag};
use omnia_symbols::SymbolLibrary;

const THEMES: [(&str, ThemeChoice); 2] = [
    ("graphite", ThemeChoice::Graphite),
    ("gray", ThemeChoice::Gray),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scene {
    Home,
    HomeEmpty,
    HomeRecovery,
    FirstBoot,
    Preferences,
    Shortcuts,
    About,
    ErrorMissingFile,
    UnsavedSingle,
    UnsavedMulti,
    RecoveryOffer,
    ProjectsEmpty,
    Projects,
    Project,
    ProjectMissing,
    NewProject,
}

impl Scene {
    const ALL: [Scene; 16] = [
        Scene::Home,
        Scene::HomeEmpty,
        Scene::HomeRecovery,
        Scene::FirstBoot,
        Scene::Preferences,
        Scene::Shortcuts,
        Scene::About,
        Scene::ErrorMissingFile,
        Scene::UnsavedSingle,
        Scene::UnsavedMulti,
        Scene::RecoveryOffer,
        Scene::ProjectsEmpty,
        Scene::Projects,
        Scene::Project,
        Scene::ProjectMissing,
        Scene::NewProject,
    ];

    fn name(self) -> &'static str {
        match self {
            Scene::Home => "home",
            Scene::HomeEmpty => "home-empty",
            Scene::HomeRecovery => "home-recovery",
            Scene::FirstBoot => "first-boot",
            Scene::Preferences => "dialog-preferences",
            Scene::Shortcuts => "dialog-shortcuts",
            Scene::About => "dialog-about",
            Scene::ErrorMissingFile => "dialog-error-missing-file",
            Scene::UnsavedSingle => "dialog-unsaved-single",
            Scene::UnsavedMulti => "dialog-unsaved-multi",
            Scene::RecoveryOffer => "dialog-recovery-offer",
            Scene::ProjectsEmpty => "home-projects-empty",
            Scene::Projects => "home-projects",
            Scene::Project => "home-project",
            Scene::ProjectMissing => "home-project-missing",
            Scene::NewProject => "dialog-new-project",
        }
    }

    /// Whether the scene is on Projects; every other one keeps an empty project list.
    fn on_projects(self) -> bool {
        matches!(
            self,
            Scene::ProjectsEmpty
                | Scene::Projects
                | Scene::Project
                | Scene::ProjectMissing
                | Scene::NewProject
        )
    }
}

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// One recent design: its name, parent folder, age, and circuit.
struct Design {
    name: &'static str,
    folder: &'static str,
    age: Duration,
    circuit: usize,
}

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

/// Newest first. The names and folders are the Home mockup's; each age sits in the middle of
/// its `format_relative_time` bucket ("5 m ago", "2 h ago", "yesterday", "3 days ago",
/// "last week", "2 weeks ago").
const DESIGNS: [Design; 6] = [
    Design {
        name: "Wien oscillator",
        folder: "Oscillator studies",
        age: Duration::from_secs(5 * MINUTE),
        circuit: 0,
    },
    Design {
        name: "Relay driver",
        folder: "PS-87 power seat",
        age: Duration::from_secs(2 * HOUR + 20 * MINUTE),
        circuit: 1,
    },
    Design {
        name: "Seat harness · sheet 1",
        folder: "PS-87 power seat",
        age: Duration::from_secs(30 * HOUR),
        circuit: 2,
    },
    Design {
        name: "Buck 12 → 5 V",
        folder: "Bench PSU",
        age: Duration::from_secs(3 * DAY + 5 * HOUR),
        circuit: 3,
    },
    Design {
        name: "VCO core",
        folder: "Synth VCO",
        age: Duration::from_secs(9 * DAY),
        circuit: 4,
    },
    Design {
        name: "Linear regulator",
        folder: "Bench PSU",
        age: Duration::from_secs(16 * DAY),
        circuit: 5,
    },
];

/// The saved project `home-project` opens. No design of it is a recent file, so its cards come from
/// the scan alone: subfolder, name, age and circuit.
const PROJECT: &str = "Audio amplifier";
const PROJECT_DESIGNS: [(&str, &str, Duration, usize); 5] = [
    ("", "Input stage", Duration::from_secs(20 * MINUTE), 0),
    ("", "Output stage", Duration::from_secs(5 * HOUR), 3),
    ("", "Power supply", Duration::from_secs(30 * HOUR), 5),
    ("Rev B", "Input stage", Duration::from_secs(9 * DAY), 4),
    ("Rev B", "Output stage", Duration::from_secs(16 * DAY), 1),
];
/// A saved project whose folder is not there.
const MISSING_PROJECT: &str = "Old test rig";

/// A path shown inside a dialog. It is a fixed string with forward slashes, not a path under
/// the fixture root: a dialog prints it, and the image must not carry this machine's user name,
/// temporary directory or path separator.
fn shown_path(folder: &str, name: &str) -> PathBuf {
    PathBuf::from(format!("Projects/{folder}/{name}.omnia"))
}

fn pt(x: i32, y: i32) -> Pt {
    Pt {
        x: x * GRID_NM,
        y: y * GRID_NM,
    }
}

fn wire(a: (i32, i32), b: (i32, i32)) -> Wire {
    Wire {
        a: pt(a.0, a.1),
        b: pt(b.0, b.1),
    }
}

/// A small deterministic circuit per variant: a source, a few two-pin parts in a row, and a
/// return wire under them. Not the mockup's schematics; the difference is listed in
/// `docs/measurements/U3.7.md`.
fn circuit(variant: usize) -> Doc {
    let lib = SymbolLibrary::builtin();
    let place = |doc: &mut Doc, symbol: &str, at: (i32, i32), designator: &str, value: &str| {
        let id = lib.by_name(symbol).expect("built-in symbol");
        doc.apply(lib.place_command(
            id,
            pt(at.0, at.1),
            Orient::default(),
            designator.into(),
            value.into(),
        ))
        .expect("place part");
    };
    let rows: [&[(&str, &str)]; 6] = [
        &[
            ("Source-COM-AC", "V1"),
            ("Resistor-IEEE-Standard", "R1"),
            ("Capacitor-IEEE-NonPolarized", "C1"),
            ("IC-COM-OpAmp", "U1"),
        ],
        &[
            ("Source-COM-AC", "V1"),
            ("Resistor-IEEE-Standard", "R1"),
            ("Diode-COM-Standard", "D1"),
        ],
        &[
            ("Source-COM-AC", "V1"),
            ("Resistor-IEEE-Standard", "R1"),
            ("Resistor-IEEE-Standard", "R2"),
            ("Resistor-IEEE-Standard", "R3"),
        ],
        &[
            ("Source-COM-AC", "V1"),
            ("Inductor-COM-Air", "L1"),
            ("Capacitor-IEEE-NonPolarized", "C1"),
        ],
        &[
            ("Capacitor-IEEE-NonPolarized", "C1"),
            ("Resistor-IEEE-Standard", "R1"),
            ("IC-COM-OpAmp", "U1"),
            ("Capacitor-IEEE-NonPolarized", "C2"),
        ],
        &[
            ("Source-COM-AC", "V1"),
            ("Diode-COM-Standard", "D1"),
            ("Capacitor-IEEE-NonPolarized", "C1"),
            ("Resistor-IEEE-Standard", "R1"),
        ],
    ];
    let row = rows[variant % rows.len()];
    let mut doc = Doc::new();
    for (index, (symbol, designator)) in row.iter().enumerate() {
        place(&mut doc, symbol, (index as i32 * 8, 0), designator, "1k");
    }
    let last = (row.len() as i32 - 1) * 8;
    doc.apply(Command::AddWires(vec![
        wire((2, 0), (6, 0)),
        wire((-2, 0), (-2, 6)),
        wire((-2, 6), (last + 4, 6)),
        wire((last + 4, 6), (last + 4, 0)),
    ]))
    .expect("add wires");
    doc
}

struct Fixtures {
    /// `RecentFiles` for `home` and the dialogs over it.
    recent: RecentFiles,
    /// `RecentFiles` for `home-recovery`: one file is missing on disk.
    recent_with_missing: RecentFiles,
    /// A recovery directory with nothing in it.
    recovery_empty: PathBuf,
    /// A recovery directory with one copy (the Home recovery card).
    recovery_one: PathBuf,
    /// A recovery directory with two copies (the recovery-offer dialog).
    recovery_two: PathBuf,
    /// The folder that holds every project.
    designs: PathBuf,
}

fn recent_entry(path: PathBuf, age: Duration, doc: &Doc, now: SystemTime) -> RecentEntry {
    RecentEntry {
        path,
        opened: now - age,
        center: (0, 0),
        zoom: 1.0,
        parts: doc.part_count() as u32,
        preview: omnia_app::home::preview::PreviewSummary::from_doc(doc),
    }
}

fn write_recovery(dir: &Path, id: &str, name: &str, origin: RecoveryOrigin, age: Duration) {
    let doc = circuit(2);
    let (bytes, _) = files::serialize_doc(&doc).expect("serialize recovery doc");
    let meta = RecoveryMeta {
        origin,
        display_name: name.to_owned(),
        saved_at: SystemTime::now() - age,
    };
    let written = write_recovery_copy(dir, id, &bytes, &meta, &AtomicBool::new(false))
        .expect("write recovery copy");
    assert!(written, "recovery copy {id} was cancelled");
}

/// Builds every fixture under `root`, replacing what an earlier run left there.
fn build_fixtures(root: &Path) -> Fixtures {
    let _ = fs::remove_dir_all(root);
    fs::create_dir_all(root).expect("create fixture root");
    let now = SystemTime::now();

    let mut recent = RecentFiles::new();
    // `record` inserts at the front, so record oldest first to leave the newest on top.
    for design in DESIGNS.iter().rev() {
        let folder = root.join("designs").join(design.folder);
        fs::create_dir_all(&folder).expect("create project folder");
        let path = folder.join(format!("{}.omnia", design.name));
        let doc = circuit(design.circuit);
        let (bytes, _) = files::serialize_doc(&doc).expect("serialize design");
        files::save_bytes(&path, &bytes).expect("write design");
        recent.record(recent_entry(path.clone(), design.age, &doc, now));
    }

    // The missing-file variant: the same list, but one file never existed.
    let missing_path = root
        .join("designs")
        .join("Bench PSU")
        .join("Old notes.omnia");
    let mut recent_with_missing = RecentFiles::new();
    for design in DESIGNS.iter().rev() {
        if design.name == "Relay driver" {
            let doc = circuit(1);
            recent_with_missing.record(recent_entry(
                missing_path.clone(),
                Duration::from_secs(4 * DAY),
                &doc,
                now,
            ));
            continue;
        }
        let path = root
            .join("designs")
            .join(design.folder)
            .join(format!("{}.omnia", design.name));
        let doc = circuit(design.circuit);
        recent_with_missing.record(recent_entry(path, design.age, &doc, now));
    }

    for (subfolder, name, age, variant) in PROJECT_DESIGNS {
        let folder = root.join("designs").join(PROJECT).join(subfolder);
        fs::create_dir_all(&folder).expect("create project folder");
        let path = folder.join(format!("{name}.omnia"));
        let (bytes, _) = files::serialize_doc(&circuit(variant)).expect("serialize design");
        files::save_bytes(&path, &bytes).expect("write design");
        let file = fs::File::options().write(true).open(&path);
        file.and_then(|file| file.set_modified(now - age))
            .expect("set the age of a design");
    }

    let recovery_empty = root.join("recovery-empty");
    fs::create_dir_all(&recovery_empty).expect("create empty recovery dir");
    let recovery_one = root.join("recovery-one");
    write_recovery(
        &recovery_one,
        "u37-recovery-a",
        "Seat harness · sheet 2",
        RecoveryOrigin::Path(shown_path("PS-87 power seat", "Seat harness · sheet 2")),
        Duration::from_secs(40 * MINUTE),
    );
    let recovery_two = root.join("recovery-two");
    write_recovery(
        &recovery_two,
        "u37-recovery-a",
        "Seat harness · sheet 2",
        RecoveryOrigin::Path(shown_path("PS-87 power seat", "Seat harness · sheet 2")),
        Duration::from_secs(40 * MINUTE),
    );
    write_recovery(
        &recovery_two,
        "u37-recovery-b",
        "Untitled 1",
        RecoveryOrigin::Untitled,
        Duration::from_secs(3 * HOUR),
    );
    assert_eq!(
        scan_recovery_dir(&recovery_one).len(),
        1,
        "recovery fixture"
    );
    assert_eq!(
        scan_recovery_dir(&recovery_two).len(),
        2,
        "recovery fixture"
    );

    Fixtures {
        recent,
        recent_with_missing,
        recovery_empty,
        recovery_one,
        recovery_two,
        designs: root.join("designs"),
    }
}

// ---------------------------------------------------------------------------------------------
// The probe
// ---------------------------------------------------------------------------------------------

/// Builds a fresh `Shell` for each (scene, theme) when the shot changes, and shows it. The
/// globals the shell reads (`Prefs`, `RecentFiles`, `RecoveryDir`) are set just before it is
/// built; the scale-factor shots of one scene reuse the same shell.
struct Probe {
    fixture_root: PathBuf,
    fixtures: Fixtures,
    current: (Scene, usize),
    shown: Option<((Scene, usize), Entity<Shell>)>,
}

impl Probe {
    fn install_globals(&self, scene: Scene, theme_index: usize, cx: &mut App) {
        // The stored choice is the shown theme, as it is once a person has picked it: First
        // boot marks it selected, Preferences shows it.
        cx.set_global(Prefs {
            theme: THEMES[theme_index].1,
            ..Prefs::default()
        });
        cx.set_global(SelfTestOverride {
            ngspice: SelfTestStatus::Passed {
                elapsed: Duration::from_millis(12),
            },
            risc: SelfTestStatus::Passed {
                elapsed: Duration::from_millis(4),
            },
        });
        let (recent, recovery) = match scene {
            Scene::HomeEmpty | Scene::ProjectsEmpty => {
                (RecentFiles::new(), &self.fixtures.recovery_empty)
            }
            Scene::HomeRecovery => (
                self.fixtures.recent_with_missing.clone(),
                &self.fixtures.recovery_one,
            ),
            _ => (self.fixtures.recent.clone(), &self.fixtures.recovery_empty),
        };
        cx.set_global(recent);
        cx.set_global(RecoveryDir(recovery.clone()));
        let mut projects = ProjectList::new();
        if scene.on_projects() && scene != Scene::ProjectsEmpty {
            for name in [PROJECT, "Bench PSU", MISSING_PROJECT] {
                let folder = self.fixtures.designs.join(name);
                projects.add(folder).expect("save a project");
            }
        }
        cx.set_global(projects);
    }

    fn build_shell(
        &mut self,
        scene: Scene,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Shell> {
        // Labels such as "2 hours ago" count from now, so a slow run must not age the fixtures.
        self.fixtures = build_fixtures(&self.fixture_root);
        self.install_globals(scene, self.current.1, cx);
        let workspace = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
        let shell = if scene == Scene::FirstBoot {
            cx.new(|cx| Shell::new_on_first_boot(workspace, None, window, cx))
        } else {
            cx.new(|cx| Shell::new_on_home(workspace, None, window, cx))
        };
        if scene.on_projects() {
            let home = shell.read(cx).home().clone();
            let opened = match scene {
                Scene::Project => Some(PROJECT),
                Scene::ProjectMissing => Some(MISSING_PROJECT),
                _ => None,
            };
            home.update(cx, |home, cx| {
                home.set_section(HomeSection::Projects, cx);
                if let Some(name) = opened {
                    home.show_saved_project(self.fixtures.designs.join(name), cx);
                }
            });
        }
        self.open_dialog(scene, &shell, window, cx);
        shell
    }

    /// Opens the scene's dialog in the shell's modal layer, the layer every real dialog uses.
    fn open_dialog(
        &self,
        scene: Scene,
        shell: &Entity<Shell>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (view, focus) = match scene {
            Scene::Preferences => {
                let prefs = cx.global::<Prefs>().clone();
                let dialog = cx.new(|cx| PreferencesDialog::new(prefs, window, cx));
                let focus = dialog.read(cx).default_focus().clone();
                (dialog.into(), focus)
            }
            Scene::Shortcuts => {
                // Pinned to Windows: the goldens render there, and the key labels differ per OS.
                let dialog = cx.new(|cx| ShortcutsDialog::for_os(OperatingSystem::Windows, cx));
                let focus = dialog.read(cx).default_focus().clone();
                (dialog.into(), focus)
            }
            Scene::About => {
                let dialog = cx.new(AboutDialog::new);
                let focus = dialog.read(cx).default_focus().clone();
                (dialog.into(), focus)
            }
            Scene::ErrorMissingFile => {
                let report = FileErrorReport::for_open(
                    &shown_path("Bench PSU", "Old notes"),
                    FileError::Read {
                        kind: ErrorKind::NotFound,
                        // Fixed text: the operating system's own wording differs per platform.
                        message: "The system cannot find the file specified. (os error 2)"
                            .to_owned(),
                    },
                    true,
                );
                let dialog = cx.new(|cx| ErrorDialog::new(report, cx));
                let focus = dialog.read(cx).default_focus().clone();
                (dialog.into(), focus)
            }
            Scene::UnsavedSingle => {
                let item = UnsavedItem {
                    name: "Wien oscillator".into(),
                    path: Some(shown_path("Oscillator studies", "Wien oscillator")),
                };
                let dialog = cx.new(|cx| UnsavedDialog::single(item, cx));
                let focus = dialog.read(cx).default_focus().clone();
                (dialog.into(), focus)
            }
            Scene::UnsavedMulti => {
                let items = ["Wien oscillator", "Relay driver", "Untitled 1"]
                    .into_iter()
                    .map(|name| UnsavedItem {
                        name: name.into(),
                        path: (name != "Untitled 1")
                            .then(|| shown_path("Oscillator studies", name)),
                    })
                    .collect();
                let dialog = cx.new(|cx| UnsavedDialog::multiple(items, cx));
                let focus = dialog.read(cx).default_focus().clone();
                (dialog.into(), focus)
            }
            Scene::RecoveryOffer => {
                let entries = scan_recovery_dir(&self.fixtures.recovery_two);
                let dialog = cx.new(|cx| RecoveryDialog::new(entries, cx));
                let focus = dialog.read(cx).default_focus().clone();
                (dialog.into(), focus)
            }
            Scene::NewProject => {
                // Fixed text, as in `shown_path`.
                let location = Some(Path::new("/Projects"));
                let dialog = cx.new(|cx| NewProjectDialog::new(location, window, cx));
                let focus = dialog.read(cx).default_focus(cx);
                (dialog.into(), focus)
            }
            Scene::Home
            | Scene::HomeEmpty
            | Scene::HomeRecovery
            | Scene::FirstBoot
            | Scene::ProjectsEmpty
            | Scene::Projects
            | Scene::Project
            | Scene::ProjectMissing => return,
        };
        let modal = shell.read(cx).modal_layer().clone();
        modal.update(cx, |modal, cx| {
            modal.open_dialog(view, focus, |_, _| {}, window, cx);
        });
    }
}

/// Whether Home of the scene now shown has read everything it shows.
fn is_settled(probe: &Probe, cx: &App) -> bool {
    probe.shown.as_ref().is_some_and(|(key, shell)| {
        *key == probe.current && shell.read(cx).home().read(cx).is_settled()
    })
}

impl Render for Probe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (scene, theme_index) = self.current;
        // The window re-reads the operating system's pointer position whenever its bounds
        // change (`Window::bounds_changed`), so a card under the real cursor would draw
        // hovered and the image would depend on where the pointer happens to be. Park the
        // pointer far outside the window on every render.
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(-10_000.0), px(-10_000.0)),
                pressed_button: None,
                modifiers: Modifiers::default(),
            }),
            cx,
        );
        let choice = THEMES[theme_index].1;
        if !std::ptr::eq(theme::theme(cx), choice.resolve()) {
            cx.set_global(ActiveTheme::new(choice));
        }
        if self.shown.as_ref().map(|(key, _)| *key) != Some(self.current) {
            let shell = self.build_shell(scene, window, cx);
            self.shown = Some((self.current, shell));
        }
        let shell = self.shown.as_ref().map(|(_, shell)| shell.clone());
        div().size_full().children(shell)
    }
}

fn main() {
    let suite = Suite::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/shell"),
        Path::new(env!("CARGO_TARGET_TMPDIR")).join("golden-home-firstboot"),
    );
    let content = size(px(1440.0), px(900.0));

    let mut shots = Vec::new();
    for scene in Scene::ALL {
        for (theme_index, (theme_name, _)) in THEMES.iter().enumerate() {
            for scale_factor in SCALE_FACTORS {
                shots.push(Shot {
                    name: format!("{}-{theme_name}-{}", scene.name(), scale_tag(scale_factor)),
                    scale_factor,
                    content: None,
                    prepare: Box::new(move |probe: &mut Probe| {
                        probe.current = (scene, theme_index);
                    }),
                });
            }
        }
    }

    let fixture_root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("u3-7-fixtures");
    // Cards print the folder of a design, with the home directory as `~`. The images must not carry
    // where this checkout is, so the suite runs in a child process whose home holds the fixtures.
    if std::env::var_os("HOME").as_deref() != Some(fixture_root.as_os_str()) {
        let suite = std::env::current_exe().expect("path of this test");
        let status = std::process::Command::new(suite)
            .args(std::env::args_os().skip(1))
            .env("HOME", &fixture_root)
            .status()
            .expect("run the suite with its own home");
        std::process::exit(status.code().unwrap_or(1));
    }
    let build = move |_: &mut Window, cx: &mut App| -> Entity<Probe> {
        omnia_app::load_fonts(cx).expect("register bundled Omnia fonts");
        cx.set_global(ActiveTheme::new(THEMES[0].1));
        // Home and First boot lay themselves out from the window's size, but the harness opens the
        // window larger than the box, to hold it at 1.5 on any display.
        cx.set_global(ScreenSizeOverride(content));
        let fixtures = build_fixtures(&fixture_root);
        let fixture_root = fixture_root.clone();
        cx.new(|_| Probe {
            fixture_root,
            fixtures,
            current: (Scene::Home, 0),
            shown: None,
        })
    };
    omnia_golden::run_with(
        omnia_app::application(),
        "home_firstboot_goldens_match",
        &suite,
        content,
        Hooks {
            set_scale_factor: |window, sf| window.set_scale_factor(sf),
            render_to_image: |window| window.render_to_image().map_err(|e| e.to_string()),
        },
        build,
        Shots::when_ready(shots, is_settled),
    );
}
