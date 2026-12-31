//! Saved project folders on Home (`UD26`): the bounded folder scan, its queue, and the designs and
//! previews of the opened project.
//!
//! Scans and file reads run on the background executor (`UB1`), started by a Home refresh; there
//! is no watcher or timer (`UB4`). Nothing here writes to a project folder (`UINV21`).

use super::{
    HomeScreen, HomeSection, RecentCardData, build_project_folders, display_stem, folder_label,
    format_relative_time, preview::PreviewSummary,
};
use crate::{
    files,
    persist::{ProjectList, RecentFiles},
};
use gpui::{Context, SharedString, Window};
use omnia_symbols::SymbolLibrary;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

/// Bounds of one project scan (`UK19`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanLimits {
    /// Folder levels read below the project folder.
    pub depth: usize,
    pub designs: usize,
    /// Directory entries examined, over the whole scan.
    pub entries: usize,
}

/// The limits Home scans with (`UK19`).
pub const PROJECT_SCAN_LIMITS: ScanLimits = ScanLimits {
    depth: 8,
    designs: 2_000,
    entries: 20_000,
};
/// Projects scanned at the same time (chosen): folders on a dead network drive can each hold a
/// background thread for as long as the system waits, and must not take all of them.
const MAX_RUNNING_SCANS: usize = 2;
/// Designs an opened project shows at first, and how many `Show more` adds (chosen).
pub const PROJECT_PAGE: usize = 60;

/// One `.omnia` file found by a scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScannedDesign {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
}

/// What is known about a saved project's folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectContents {
    /// Not scanned yet in this session.
    Scanning,
    Found {
        /// Sorted by path relative to the project.
        designs: Arc<[ScannedDesign]>,
        /// Whether everything was seen: no limit was reached and every subfolder was readable.
        complete: bool,
    },
    Missing,
    Unreadable,
}

impl ProjectContents {
    /// The count or state shown on a project (`UD26`): never an exact count for a partial scan.
    pub fn label(&self) -> SharedString {
        match self {
            Self::Scanning => "Scanning\u{2026}".into(),
            Self::Missing => "Folder not found".into(),
            Self::Unreadable => "Folder can't be read".into(),
            Self::Found { designs, complete } => match (designs.len(), complete) {
                (1, true) => "1 sheet".into(),
                (count, true) => format!("{count} sheets").into(),
                (count, false) => format!("{count}+ sheets").into(),
            },
        }
    }
}

/// A folder saved in [`ProjectList`] as Home shows it (`UD26`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedProject {
    pub path: PathBuf,
    pub name: SharedString,
    pub contents: ProjectContents,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryKind {
    Folder,
    Design(Option<SystemTime>),
    Other,
}

#[derive(Clone, Debug)]
struct Entry {
    name: OsString,
    hidden: bool,
    kind: EntryKind,
}

/// One folder's entries, and whether all of them could be read.
type Listing = (Vec<Entry>, bool);

/// Scans `root` and its subfolders for designs within `limits`. Reads names and metadata only.
pub fn scan_project(root: &Path, limits: &ScanLimits) -> ProjectContents {
    scan_with(root, limits, list_folder)
}

fn scan_with(
    root: &Path,
    limits: &ScanLimits,
    mut list: impl FnMut(&Path) -> io::Result<Listing>,
) -> ProjectContents {
    let mut designs = Vec::new();
    let mut complete = true;
    let mut examined = 0;
    // Breadth first, so a limit drops the deepest designs rather than whichever came last.
    let mut folders = VecDeque::from([(root.to_path_buf(), 0)]);
    'scan: while let Some((folder, depth)) = folders.pop_front() {
        let (mut entries, all_read) = match list(&folder) {
            Ok(listing) => listing,
            Err(err) if depth == 0 => {
                return if err.kind() == io::ErrorKind::PermissionDenied {
                    ProjectContents::Unreadable
                } else {
                    ProjectContents::Missing
                };
            }
            Err(_) => {
                complete = false;
                continue;
            }
        };
        complete &= all_read;
        // Sorted before any limit applies, so the same files always give the same result (UINV21).
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for entry in entries {
            if examined == limits.entries {
                complete = false;
                break 'scan;
            }
            examined += 1;
            if entry.hidden {
                continue;
            }
            let path = folder.join(&entry.name);
            match entry.kind {
                EntryKind::Folder if depth < limits.depth => folders.push_back((path, depth + 1)),
                EntryKind::Folder => complete = false,
                EntryKind::Design(_) if designs.len() == limits.designs => {
                    complete = false;
                    break 'scan;
                }
                EntryKind::Design(modified) => designs.push(ScannedDesign { path, modified }),
                EntryKind::Other => {}
            }
        }
    }
    // Every path starts with `root`, so this is the order of the relative paths.
    designs.sort_by(|a, b| a.path.cmp(&b.path));
    ProjectContents::Found {
        designs: designs.into(),
        complete,
    }
}

fn list_folder(folder: &Path) -> io::Result<Listing> {
    let mut entries = Vec::new();
    let mut complete = true;
    for entry in fs::read_dir(folder)? {
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            complete = false;
            continue;
        };
        let name = entry.file_name();
        let kind = if file_type.is_dir() {
            EntryKind::Folder
        } else if files::has_omnia_extension(Path::new(&name)) {
            // Follows a link to a file; a link to a folder is never entered.
            match fs::metadata(entry.path()) {
                Ok(meta) if meta.is_file() => EntryKind::Design(meta.modified().ok()),
                _ => EntryKind::Other,
            }
        } else {
            EntryKind::Other
        };
        entries.push(Entry {
            hidden: is_hidden(&entry, &name),
            name,
            kind,
        });
    }
    Ok((entries, complete))
}

#[cfg(windows)]
pub(crate) fn is_hidden(entry: &fs::DirEntry, name: &OsString) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    name.as_encoded_bytes().starts_with(b".")
        || entry
            .metadata()
            .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
}

#[cfg(not(windows))]
pub(crate) fn is_hidden(_: &fs::DirEntry, name: &OsString) -> bool {
    name.as_encoded_bytes().starts_with(b".")
}

/// Which saved projects are being scanned or wait for it. At most one scan runs per folder, so an
/// older result can never land after a newer one (`UINV21`).
#[derive(Default)]
pub(super) struct ScanQueue {
    waiting: VecDeque<PathBuf>,
    running: HashSet<PathBuf>,
}

impl ScanQueue {
    /// Takes the next folder to scan, leaving one whose scan still runs to be scanned again after.
    fn start_next(&mut self) -> Option<PathBuf> {
        if self.running.len() >= MAX_RUNNING_SCANS {
            return None;
        }
        let next = self
            .waiting
            .iter()
            .position(|path| !self.running.contains(path))?;
        let path = self.waiting.remove(next)?;
        self.running.insert(path.clone());
        Some(path)
    }
}

/// Where saved projects and recent folders really are, so that one reached by two names is seen as
/// one folder (`UD26`). Found out in the background (`UB1`); until then the names are compared.
#[derive(Default)]
pub(super) struct RealPaths {
    known: HashMap<PathBuf, PathBuf>,
    waiting: VecDeque<PathBuf>,
    resolving: bool,
}

impl RealPaths {
    /// Records what `path` resolved to, or that it no longer resolves.
    fn set(&mut self, path: PathBuf, real: Option<PathBuf>) {
        match real {
            Some(real) => self.known.insert(path, real),
            None => self.known.remove(&path),
        };
    }

    fn is_inside(&self, folder: &Path, project: &Path) -> bool {
        let real = |path| self.known.get(path).map_or(path, PathBuf::as_path);
        folder.starts_with(project) || real(folder).starts_with(real(project))
    }
}

/// What reading a design for its card gave; an unreadable design has neither.
struct LoadedDesign {
    modified: Option<SystemTime>,
    parts: Option<u32>,
    preview: Option<PreviewSummary>,
}

/// The opened saved project's cards and what was read for them; empty when none is open.
#[derive(Default)]
pub(super) struct OpenProject {
    cards: Vec<RecentCardData>,
    loaded: HashMap<PathBuf, LoadedDesign>,
    shown: usize,
    loading: bool,
    /// Counts opened projects, so a read stuck on one project's drive cannot hold up the next.
    visit: u64,
}

impl HomeScreen {
    /// Saved projects in the order they were added (`UD26`).
    pub fn saved_projects(&self) -> &[SavedProject] {
        &self.saved_projects
    }

    /// The opened project, if it is a saved one rather than a recent folder.
    pub(super) fn open_saved_project(&self) -> Option<&SavedProject> {
        let path = self.selected_project.as_ref()?;
        self.saved_projects.iter().find(|p| p.path == *path)
    }

    /// The folder a design started now belongs in: the opened saved project (`UD26`). Its last scan
    /// is not asked, since a missing folder may be back; the native picker copes with one that is
    /// not.
    pub(crate) fn new_design_folder(&self) -> Option<PathBuf> {
        self.open_saved_project()
            .map(|project| project.path.clone())
    }

    pub(super) fn project_cards(&self) -> &[RecentCardData] {
        &self.open_project.cards
    }

    /// How many of the opened project's matching designs are drawn.
    pub(super) fn shown_designs(&self) -> usize {
        self.open_project.shown
    }

    /// Opens a saved project's view.
    pub fn show_saved_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.section = HomeSection::Projects;
        self.selected_project = Some(path);
        self.reset_open_project();
        self.rebuild_project_cards(cx);
        cx.notify();
    }

    pub(super) fn show_more_designs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_project.shown += PROJECT_PAGE;
        let last_page = self.filtered_cards().1.len() <= self.open_project.shown;
        if last_page && self.show_more_focus.is_focused(window) {
            // `Show more` goes away with the last page, and focus must not go with it (`UINV12`).
            self.focus_handle.focus(window, cx);
        }
        self.load_project_previews(cx);
        cx.notify();
    }

    /// Whether Home waits for nothing it reads in the background: scans, where folders lead, and
    /// previews. The golden harness captures only then (U9.5).
    pub fn is_settled(&self) -> bool {
        let scanned = self.scans.waiting.is_empty() && self.scans.running.is_empty();
        let read = self.recent_preview_task.as_ref();
        scanned
            && !self.real_paths.resolving
            && !self.open_project.loading
            && read.is_none_or(gpui::Task::is_ready)
    }

    /// Forgets the opened project's cards and previews; a reader still running for it stops at its
    /// next step.
    pub(super) fn reset_open_project(&mut self) {
        self.open_project.cards.clear();
        self.open_project.loaded.clear();
        self.open_project.shown = PROJECT_PAGE;
        self.open_project.loading = false;
        self.open_project.visit += 1;
    }

    /// A new search starts from the first page again.
    pub(super) fn project_search_changed(&mut self, cx: &mut Context<Self>) {
        self.open_project.shown = PROJECT_PAGE;
        self.load_project_previews(cx);
    }

    /// Takes the saved folders from [`ProjectList`], keeps what is known about each, and scans
    /// them all again.
    pub(super) fn refresh_saved_projects(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = cx
            .try_global::<ProjectList>()
            .map(|list| list.entries().iter().map(|e| e.path.clone()).collect())
            .unwrap_or_default();
        let mut known: HashMap<PathBuf, ProjectContents> = self
            .saved_projects
            .drain(..)
            .map(|project| (project.path, project.contents))
            .collect();
        self.saved_projects = paths
            .iter()
            .map(|path| SavedProject {
                name: folder_label(path),
                contents: known.remove(path).unwrap_or(ProjectContents::Scanning),
                path: path.clone(),
            })
            .collect();
        self.scans.waiting = paths.into();
        self.start_scans(cx);
    }

    fn start_scans(&mut self, cx: &mut Context<Self>) {
        while let Some(path) = self.scans.start_next() {
            let folder = path.clone();
            let scan = cx.background_executor().spawn(async move {
                let real = fs::canonicalize(&folder).ok();
                (real, scan_project(&folder, &PROJECT_SCAN_LIMITS))
            });
            cx.spawn(async move |this, cx| {
                let (real, contents) = scan.await;
                let _ = this.update(cx, |this, cx| {
                    this.real_paths.set(path.clone(), real);
                    this.rebuild_recent_folders(cx);
                    this.finish_scan(&path, contents, cx);
                });
            })
            .detach();
        }
    }

    /// Takes the folders of recent files that are neither saved nor inside a saved project.
    pub(super) fn rebuild_recent_folders(&mut self, cx: &mut Context<Self>) {
        let recent = cx.try_global::<RecentFiles>();
        let mut folders = build_project_folders(recent.map_or(&[], RecentFiles::entries));
        folders.retain(|folder| {
            let mut saved = self.saved_projects.iter();
            !saved.any(|project| self.real_paths.is_inside(&folder.path, &project.path))
        });
        if self.projects != folders {
            self.projects = folders;
            cx.notify();
        }
    }

    /// Finds out where the recent folders really are, one at a time; needless without a project.
    pub(super) fn resolve_recent_folders(&mut self, cx: &mut Context<Self>) {
        let recent = cx.try_global::<RecentFiles>();
        let mut folders = build_project_folders(recent.map_or(&[], RecentFiles::entries));
        if self.saved_projects.is_empty() {
            folders.clear();
        }
        let saved = &self.saved_projects;
        self.real_paths.known.retain(|path, _| {
            folders.iter().any(|f| f.path == *path) || saved.iter().any(|p| p.path == *path)
        });
        // The hidden ones too: a link may lead elsewhere by now.
        self.real_paths.waiting = folders.into_iter().map(|f| f.path).collect();
        if self.real_paths.resolving || self.real_paths.waiting.is_empty() {
            return;
        }
        self.real_paths.resolving = true;
        cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |this, _| {
                    let next = this.real_paths.waiting.pop_front();
                    this.real_paths.resolving = next.is_some();
                    next
                });
                let Ok(Some(path)) = next else {
                    return;
                };
                let folder = path.clone();
                let real = cx
                    .background_executor()
                    .spawn(async move { fs::canonicalize(folder).ok() })
                    .await;
                let landed = this.update(cx, |this, cx| {
                    this.real_paths.set(path, real);
                    this.rebuild_recent_folders(cx);
                });
                if landed.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn finish_scan(&mut self, path: &Path, contents: ProjectContents, cx: &mut Context<Self>) {
        self.scans.running.remove(path);
        self.start_scans(cx);
        // The project may have been removed while its folder was read.
        let Some(project) = self.saved_projects.iter_mut().find(|p| p.path == path) else {
            return;
        };
        if project.contents == contents {
            return;
        }
        project.contents = contents;
        if self.selected_project.as_deref() == Some(path) {
            self.rebuild_project_cards(cx);
        }
        cx.notify();
    }

    /// Rebuilds the opened project's cards from its scan, the recent files and the designs read so
    /// far. A recent file keeps its stored preview (`UD26`).
    pub(super) fn rebuild_project_cards(&mut self, cx: &mut Context<Self>) {
        let now = SystemTime::now();
        let cards = match self.open_saved_project() {
            Some(SavedProject {
                path: root,
                contents: ProjectContents::Found { designs, .. },
                ..
            }) => designs
                .iter()
                .map(|design| self.project_card(root, design, now))
                .collect(),
            _ => Vec::new(),
        };
        self.open_project.cards = cards;
        self.load_project_previews(cx);
    }

    fn project_card(&self, root: &Path, design: &ScannedDesign, now: SystemTime) -> RecentCardData {
        let folder = design.path.parent();
        let recent = self.recent_entries.iter().find(|c| c.path == design.path);
        let loaded = self
            .open_project
            .loaded
            .get(&design.path)
            .filter(|loaded| loaded.modified == design.modified);
        RecentCardData {
            path: design.path.clone(),
            name: display_stem(&design.path),
            folder_name: folder
                .and_then(|folder| folder.strip_prefix(root).ok())
                .map(|subfolder| subfolder.display().to_string())
                .unwrap_or_default()
                .into(),
            folder_path: folder.map(Path::to_path_buf),
            relative_time: design
                .modified
                .map(|modified| format_relative_time(now, modified))
                .unwrap_or_default()
                .into(),
            parts: match recent {
                Some(card) => card.parts,
                None => loaded.and_then(|loaded| loaded.parts),
            },
            missing: false,
            preview: match recent {
                Some(card) => card.preview.clone(),
                None => loaded.and_then(|loaded| loaded.preview.clone()),
            },
            in_recent: recent.is_some(),
            modified: design.modified,
        }
    }

    /// Reads the drawn designs that no recent file covers, one at a time in the background.
    pub(super) fn load_project_previews(&mut self, cx: &mut Context<Self>) {
        if self.open_project.loading || self.next_unread_design().is_none() {
            return;
        }
        self.open_project.loading = true;
        let visit = self.open_project.visit;
        cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |this, _| {
                    if this.open_project.visit != visit {
                        return None;
                    }
                    let next = this.next_unread_design();
                    this.open_project.loading = next.is_some();
                    next
                });
                let Ok(Some((path, modified))) = next else {
                    return;
                };
                let file = path.clone();
                let read = cx
                    .background_executor()
                    .spawn(async move { read_design(&file, modified) })
                    .await;
                let landed = this.update(cx, |this, cx| {
                    if this.open_project.visit == visit {
                        this.finish_reading(path, read, cx);
                    }
                });
                if landed.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn next_unread_design(&self) -> Option<(PathBuf, Option<SystemTime>)> {
        self.open_saved_project()?;
        let (_, cards) = self.filtered_cards();
        cards
            .into_iter()
            .take(self.open_project.shown)
            .find(|card| {
                !card.in_recent
                    && self
                        .open_project
                        .loaded
                        .get(&card.path)
                        .is_none_or(|loaded| loaded.modified != card.modified)
            })
            .map(|card| (card.path.clone(), card.modified))
    }

    fn finish_reading(&mut self, path: PathBuf, read: LoadedDesign, cx: &mut Context<Self>) {
        let cards = &mut self.open_project.cards;
        // A scan may have dropped the file while it was read.
        let Some(card) = cards.iter_mut().find(|card| card.path == path) else {
            return;
        };
        if !card.in_recent && card.modified == read.modified {
            card.parts = read.parts;
            card.preview = read.preview.clone();
            cx.notify();
        }
        self.open_project.loaded.insert(path, read);
    }
}

fn read_design(path: &Path, modified: Option<SystemTime>) -> LoadedDesign {
    let doc = files::load_doc(path, &SymbolLibrary::builtin()).ok();
    LoadedDesign {
        modified,
        parts: doc
            .as_ref()
            .map(|doc| u32::try_from(doc.part_count()).unwrap_or(u32::MAX)),
        preview: doc.as_ref().and_then(PreviewSummary::from_doc),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        home::tests::{HomeTempDir, open_on_home, write_sample_omnia},
        persist::{RecentEntry, RecentFiles},
        shell::test_support::*,
    };
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    const WIDE: ScanLimits = PROJECT_SCAN_LIMITS;

    fn found(contents: &ProjectContents) -> (Vec<String>, bool) {
        let ProjectContents::Found { designs, complete } = contents else {
            panic!("expected a readable folder, got {contents:?}");
        };
        let names = designs
            .iter()
            .map(|d| d.path.to_string_lossy().replace('\\', "/"))
            .collect();
        (names, *complete)
    }

    fn found_below(root: &Path, contents: &ProjectContents) -> (Vec<String>, bool) {
        let root = format!("{}/", root.to_string_lossy().replace('\\', "/"));
        let (names, complete) = found(contents);
        let names = names
            .iter()
            .map(|n| n.strip_prefix(&root).expect("below root").to_owned())
            .collect();
        (names, complete)
    }

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
        fs::write(path, b"x").expect("write file");
    }

    #[test]
    fn ud26_scan_finds_subfolders_and_skips_hidden_and_other_files() {
        let dir = HomeTempDir::new("scan-basic");
        for file in [
            "b.omnia",
            "a.OMNIA",
            "notes.txt",
            "power/ldo.omnia",
            "power/old/buck.omnia",
            ".git/x.omnia",
            "._b.omnia",
        ] {
            touch(&dir.path.join(file));
        }
        fs::create_dir_all(dir.path.join("folder.omnia")).expect("folder named like a design");
        assert_eq!(
            found_below(&dir.path, &scan_project(&dir.path, &WIDE)),
            (
                [
                    "a.OMNIA",
                    "b.omnia",
                    "power/ldo.omnia",
                    "power/old/buck.omnia"
                ]
                .map(str::to_owned)
                .to_vec(),
                true
            )
        );
    }

    #[test]
    fn uk19_each_limit_stops_the_scan_and_marks_the_count_partial() {
        let dir = HomeTempDir::new("scan-limits");
        for file in ["a.omnia", "b.omnia", "s/c.omnia", "s/t/d.omnia"] {
            touch(&dir.path.join(file));
        }
        let scan = |limits: ScanLimits| found_below(&dir.path, &scan_project(&dir.path, &limits));

        assert_eq!(scan(ScanLimits { depth: 2, ..WIDE }).0.len(), 4);
        assert!(scan(ScanLimits { depth: 2, ..WIDE }).1);
        assert_eq!(
            scan(ScanLimits { depth: 1, ..WIDE }),
            (
                vec!["a.omnia".into(), "b.omnia".into(), "s/c.omnia".into()],
                false
            )
        );
        // Exactly at a limit is still complete.
        assert!(scan(ScanLimits { designs: 4, ..WIDE }).1);
        assert_eq!(
            scan(ScanLimits { designs: 2, ..WIDE }),
            (vec!["a.omnia".into(), "b.omnia".into()], false)
        );
        // Six entries: a, b, s, then c, t, then d.
        assert!(scan(ScanLimits { entries: 6, ..WIDE }).1);
        assert_eq!(
            scan(ScanLimits { entries: 1, ..WIDE }),
            (vec!["a.omnia".into()], false)
        );
    }

    #[test]
    fn ud26_labels_never_show_a_partial_count_as_exact() {
        let label = |n: usize, complete| {
            let design = |i| ScannedDesign {
                path: format!("{i}").into(),
                modified: None,
            };
            ProjectContents::Found {
                designs: (0..n).map(design).collect(),
                complete,
            }
            .label()
        };
        assert_eq!(label(1, true), "1 sheet");
        assert_eq!(label(25, true), "25 sheets");
        assert_eq!(label(1, false), "1+ sheets");
        assert_eq!(ProjectContents::Missing.label(), "Folder not found");
    }

    #[test]
    fn ud26_scan_reports_a_missing_folder_and_a_file_in_its_place() {
        let dir = HomeTempDir::new("scan-missing");
        assert_eq!(
            scan_project(&dir.path.join("gone"), &WIDE),
            ProjectContents::Missing
        );
        touch(&dir.path.join("file"));
        assert_eq!(
            scan_project(&dir.path.join("file"), &WIDE),
            ProjectContents::Missing
        );
    }

    #[test]
    fn ud26_unreadable_folders_are_told_apart() {
        let denied = || Err(io::Error::from(io::ErrorKind::PermissionDenied));
        let root = Path::new("/p");
        assert_eq!(
            scan_with(root, &WIDE, |_| denied()),
            ProjectContents::Unreadable
        );
        let partial = scan_with(root, &WIDE, |folder| {
            if folder != root {
                return denied();
            }
            let entry = |name: &str, kind| Entry {
                name: name.into(),
                hidden: false,
                kind,
            };
            Ok((
                vec![
                    entry("locked", EntryKind::Folder),
                    entry("a.omnia", EntryKind::Design(None)),
                ],
                true,
            ))
        });
        assert_eq!(partial.label(), "1+ sheets");
    }

    #[cfg(unix)]
    #[test]
    fn ud26_symlinked_folders_are_not_followed() {
        use std::os::unix::fs::symlink;
        let dir = HomeTempDir::new("scan-links");
        let root = dir.path.join("root");
        touch(&root.join("a.omnia"));
        touch(&dir.path.join("outside/b.omnia"));
        symlink(&root, root.join("loop")).expect("link loop");
        symlink(dir.path.join("outside"), root.join("out")).expect("link folder");
        symlink(dir.path.join("outside"), root.join("dir.omnia")).expect("link named as design");
        symlink(dir.path.join("gone"), root.join("dead.omnia")).expect("dead link");
        symlink(dir.path.join("outside/b.omnia"), root.join("b.omnia")).expect("link file");
        assert_eq!(
            found_below(&root, &scan_project(&root, &WIDE)),
            (vec!["a.omnia".into(), "b.omnia".into()], true)
        );
    }

    #[cfg(windows)]
    #[test]
    fn ud26_windows_hidden_folders_and_junctions_are_not_entered() {
        use std::process::Command;
        let dir = HomeTempDir::new("scan-windows");
        let root = dir.path.join("root");
        touch(&root.join("a.omnia"));
        touch(&root.join("hidden").join("h.omnia"));
        touch(&dir.path.join("outside").join("b.omnia"));
        let run = |command: &mut Command| {
            let output = command.output().expect("run command");
            assert!(output.status.success(), "{output:?}");
        };
        run(Command::new("attrib").arg("+h").arg(root.join("hidden")));
        run(Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("junction"))
            .arg(dir.path.join("outside")));
        assert_eq!(
            found_below(&root, &scan_project(&root, &WIDE)),
            (vec!["a.omnia".into()], true)
        );
    }

    proptest! {
        /// UINV21: the order the system lists entries in never changes the result, limits included.
        #[test]
        fn uinv21_scan_ignores_listing_order(
            files in prop::collection::btree_set("[a-c]{1,2}(/[a-c]{1,2}){0,3}", 0..40),
            seeds in prop::collection::vec(any::<u64>(), 2),
            depth in 0usize..4,
            designs in 0usize..20,
            entries in 0usize..40,
        ) {
            let root = Path::new("/p");
            let mut tree: BTreeMap<PathBuf, BTreeMap<OsString, EntryKind>> = BTreeMap::new();
            tree.entry(root.to_path_buf()).or_default();
            for file in &files {
                let path = root.join(format!("{file}.omnia"));
                let mut child = (path.as_path(), EntryKind::Design(None));
                while child.0 != root {
                    let parent = child.0.parent().expect("below root");
                    let name = child.0.file_name().expect("name").to_owned();
                    tree.entry(parent.to_path_buf()).or_default().insert(name, child.1);
                    child = (parent, EntryKind::Folder);
                }
            }
            let limits = ScanLimits { depth, designs, entries };
            let scan = |seed: u64| scan_with(root, &limits, |folder| {
                let mut listed: Vec<Entry> = tree[folder]
                    .iter()
                    .map(|(name, kind)| Entry { name: name.clone(), hidden: false, kind: *kind })
                    .collect();
                listed.sort_by_key(|entry| {
                    entry.name.as_encoded_bytes().iter().fold(seed, |hash, byte| {
                        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3).rotate_left(17)
                    })
                });
                Ok((listed, true))
            });
            prop_assert_eq!(scan(seeds[0]), scan(seeds[1]));
        }
    }

    #[test]
    fn uinv21_one_scan_per_folder_and_a_repeat_waits_for_it() {
        let paths = ["/a", "/b", "/c"].map(PathBuf::from);
        let mut queue = ScanQueue {
            waiting: paths.clone().into(),
            ..ScanQueue::default()
        };
        assert_eq!(queue.start_next(), Some(paths[0].clone()));
        assert_eq!(queue.start_next(), Some(paths[1].clone()));
        assert_eq!(queue.start_next(), None, "MAX_RUNNING_SCANS");
        // A refresh while /a and /b are still being read.
        queue.waiting = paths.clone().into();
        queue.running.remove(&paths[1]);
        assert_eq!(queue.start_next(), Some(paths[1].clone()), "/a waits");
        queue.running.remove(&paths[0]);
        assert_eq!(queue.start_next(), Some(paths[0].clone()));
    }

    fn save_projects(cx: &mut TestAppContext, folders: &[&Path]) {
        let mut list = ProjectList::new();
        for folder in folders {
            list.add(folder.to_path_buf()).expect("add project");
        }
        cx.update(|cx| cx.set_global(list));
    }

    fn recent(paths: impl IntoIterator<Item = PathBuf>) -> RecentFiles {
        let mut recent = RecentFiles::new();
        for path in paths {
            recent.record(RecentEntry {
                path,
                opened: SystemTime::now(),
                center: (0, 0),
                zoom: 1.0,
                parts: 1,
                preview: None,
            });
        }
        recent
    }

    fn labels(home: &Entity<HomeScreen>, cx: &mut VisualTestContext) -> Vec<SharedString> {
        cx.update(|_, cx| {
            let projects = home.read(cx).saved_projects();
            projects.iter().map(|p| p.contents.label()).collect()
        })
    }

    fn refresh(home: &Entity<HomeScreen>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| home.update(cx, |home, cx| home.refresh(cx)));
        cx.run_until_parked();
    }

    /// The scan half of UTC-projects: 25 designs, 5 in a subfolder, none of them recent.
    #[gpui::test]
    fn utc_projects_counts_come_from_the_folder_not_recents(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-utc");
        let amp = dir.path.join("amp");
        for i in 0..20 {
            write_sample_omnia(&amp.join(format!("d{i:02}.omnia")), 1);
        }
        for i in 0..5 {
            write_sample_omnia(&amp.join("power").join(format!("p{i}.omnia")), 2);
        }
        let elsewhere = (0..20).map(|i| dir.path.join("other").join(format!("o{i}.omnia")));
        save_projects(cx, &[&amp]);
        let (_shell, home, cx) = open_on_home(cx, recent(elsewhere), None);
        assert_eq!(labels(&home, cx), ["25 sheets"]);

        click_on(cx, "home-nav-projects");
        assert!(cx.debug_bounds("home-projects-recent").is_some());
        click_on(cx, "home-saved-project-0");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let home = home.read(cx);
            assert_eq!(home.section(), HomeSection::Projects);
            let (_, cards) = home.filtered_cards();
            assert_eq!(cards.len(), 25);
            assert_eq!(cards[0].name, "d00");
            assert_eq!(cards[0].folder_name, "");
            let sub = cards.iter().find(|c| c.name == "p0").expect("subfolder");
            assert_eq!(sub.folder_name, "power");
            assert_eq!(sub.parts, Some(2));
            assert!(cards.iter().all(|card| card.preview.is_some()));
        });

        // The folder goes away: the project stays and says so.
        let moved = dir.path.join("renamed");
        fs::rename(&amp, &moved).expect("rename project folder");
        refresh(&home, cx);
        assert_eq!(labels(&home, cx), ["Folder not found"]);
        assert!(cx.debug_bounds("home-project-state").is_some());
        assert_eq!(fs::read_dir(&moved).expect("folder kept").count(), 21);

        fs::rename(&moved, &amp).expect("rename back");
        refresh(&home, cx);
        assert_eq!(labels(&home, cx), ["25 sheets"]);
    }

    #[gpui::test]
    fn ub1_refresh_returns_before_any_scan_and_the_latest_state_wins(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-async");
        let amp = dir.path.join("amp");
        write_sample_omnia(&amp.join("a.omnia"), 1);
        let (_shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
        cx.update(|_, cx| {
            let mut list = ProjectList::new();
            list.add(amp.clone()).expect("add");
            cx.set_global(list);
            home.update(cx, |home, cx| {
                home.refresh(cx);
                assert_eq!(home.saved_projects()[0].contents, ProjectContents::Scanning);
                fs::write(amp.join("b.omnia"), b"x").expect("add a design");
                home.refresh(cx);
                // The second scan waits for the first, so a first result that missed b.omnia is
                // shown only until the second one lands (UINV21).
                assert_eq!(home.scans.running.len(), 1);
                assert!(home.scans.waiting.iter().eq([&amp]));
                let stale = ProjectContents::Found {
                    designs: Arc::from([]),
                    complete: true,
                };
                home.finish_scan(&amp, stale, cx);
                assert_eq!(home.saved_projects()[0].contents.label(), "0 sheets");
                assert_eq!(home.scans.running.len(), 1);
                assert!(home.scans.waiting.is_empty());
            });
        });
        cx.run_until_parked();
        assert_eq!(labels(&home, cx), ["2 sheets"]);
        cx.update(|_, cx| {
            let home = home.read(cx);
            assert!(home.scans.running.is_empty() && home.scans.waiting.is_empty());
        });

        // Removed from the list while its scan is queued: nothing comes back.
        cx.update(|_, cx| {
            home.update(cx, |home, cx| home.refresh(cx));
            cx.set_global(ProjectList::new());
            home.update(cx, |home, cx| home.refresh(cx));
        });
        cx.run_until_parked();
        assert!(labels(&home, cx).is_empty());
    }

    #[gpui::test]
    fn ud26_a_project_opened_while_scanning_fills_in_when_the_scan_lands(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-early");
        let amp = dir.path.join("amp");
        write_sample_omnia(&amp.join("a.omnia"), 3);
        let (_shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
        cx.update(|_, cx| {
            let mut list = ProjectList::new();
            list.add(amp.clone()).expect("add");
            cx.set_global(list);
            home.update(cx, |home, cx| {
                home.refresh(cx);
                home.show_saved_project(amp.clone(), cx);
                assert_eq!(home.saved_projects()[0].contents, ProjectContents::Scanning);
                assert!(home.project_cards().is_empty());
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("home-project-state").is_none());
        assert!(cx.debug_bounds("home-recent-preview-0").is_some());
        cx.update(|_, cx| assert_eq!(home.read(cx).project_cards()[0].parts, Some(3)));
    }

    /// A design deleted since the scan is reported on Home, and leaves the list afterwards.
    #[gpui::test]
    fn ud26_opening_a_deleted_design_stays_on_home(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-deleted");
        let amp = dir.path.join("amp");
        for name in ["a.omnia", "b.omnia"] {
            write_sample_omnia(&amp.join(name), 1);
        }
        save_projects(cx, &[&amp]);
        let (shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
        click_on(cx, "home-nav-projects");
        click_on(cx, "home-saved-project-0");
        cx.run_until_parked();
        fs::remove_file(amp.join("a.omnia")).expect("delete design");
        click_on(cx, "home-recent-card-0");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(shell.workspace().is_none(), "Home is still shown");
            assert!(shell.modal_layer().read(cx).is_open());
        });
        keys(cx, "escape");
        cx.run_until_parked();
        assert_eq!(labels(&home, cx), ["1 sheet"]);

        // The remaining design opens normally.
        click_on(cx, "home-recent-card-0");
        cx.run_until_parked();
        cx.update(|_, cx| assert!(shell.read(cx).workspace().is_some()));
    }

    /// A read that never returns for one project does not stop the next project's previews.
    #[gpui::test]
    fn ud26_a_stuck_read_does_not_hold_up_the_next_project(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-stuck");
        let (one, two) = (dir.path.join("one"), dir.path.join("two"));
        write_sample_omnia(&one.join("a.omnia"), 1);
        write_sample_omnia(&two.join("b.omnia"), 1);
        save_projects(cx, &[&one, &two]);
        let (_shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
        cx.update(|_, cx| {
            home.update(cx, |home, cx| {
                // As a read stuck on project one leaves it: a reader that never reports back.
                home.show_saved_project(one.clone(), cx);
                home.open_project.loading = true;
                home.show_saved_project(two.clone(), cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let home = home.read(cx);
            assert!(home.project_cards()[0].preview.is_some());
            assert_eq!(home.open_project.loaded.len(), 1);
            assert!(!home.open_project.loading);
        });
    }

    #[gpui::test]
    fn ud26_recent_folders_leave_out_saved_projects_and_their_subfolders(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-groups");
        let amp = dir.path.join("amp");
        let nested = amp.join("power");
        let files = [
            amp.join("a.omnia"),
            nested.join("b.omnia"),
            dir.path.join("amplifier").join("c.omnia"),
        ];
        for file in &files {
            write_sample_omnia(file, 1);
        }
        // A saved project inside another is its own project, and its designs count in both.
        save_projects(cx, &[&nested, &amp]);
        let (_shell, home, cx) = open_on_home(cx, recent(files), None);
        assert_eq!(labels(&home, cx), ["1 sheet", "2 sheets"]);
        cx.update(|_, cx| {
            let home = home.read(cx);
            let names: Vec<_> = home.projects().iter().map(|p| p.name.clone()).collect();
            assert_eq!(names, ["amplifier"]);
        });

        // A recent folder still filters Home to its recent designs.
        click_on(cx, "home-nav-projects");
        click_on(cx, "home-project-0");
        cx.update(|_, cx| {
            let home = home.read(cx);
            assert_eq!(home.section(), HomeSection::Home);
            assert_eq!(home.filtered_cards().1.len(), 1);
        });
    }

    #[gpui::test]
    fn ud26_opened_project_pages_searches_and_reads_only_what_it_draws(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-page");
        let amp = dir.path.join("amp");
        for i in 0..PROJECT_PAGE + 5 {
            write_sample_omnia(&amp.join(format!("d{i:03}.omnia")), 1);
        }
        let broken = amp.join("a-broken.omnia");
        fs::write(&broken, b"not a design").expect("write broken design");
        save_projects(cx, &[&amp]);
        let (_shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
        cx.update(|_, cx| assert!(home.read(cx).open_project.loaded.is_empty()));

        click_on(cx, "home-nav-projects");
        click_on(cx, "home-saved-project-0");
        cx.run_until_parked();
        let read = |home: &Entity<HomeScreen>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| home.read(cx).open_project.loaded.len())
        };
        assert_eq!(read(&home, cx), PROJECT_PAGE);
        cx.update(|_, cx| {
            let card = &home.read(cx).project_cards()[0];
            assert_eq!(card.name, "a-broken");
            assert!(card.preview.is_none() && card.parts.is_none());
        });

        // Searching reaches designs past the first page.
        click_on(cx, "home-search");
        cx.simulate_input("d064");
        cx.run_until_parked();
        assert_eq!(read(&home, cx), PROJECT_PAGE + 1);
        assert!(cx.debug_bounds("home-show-more").is_none());
        assert!(cx.debug_bounds("home-recent-card-0").is_some());
        assert!(cx.debug_bounds("home-recent-card-1").is_none());

        // A click on Show more leaves the keyboard in the search field.
        cx.simulate_resize(gpui::size(gpui::px(1440.0), gpui::px(20_000.0)));
        cx.simulate_keystrokes("backspace backspace");
        cx.run_until_parked();
        let search_is_focused = |home: &Entity<HomeScreen>, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let field = home.read(cx).search_field.read(cx);
                gpui::Focusable::focus_handle(field, cx).is_focused(window)
            })
        };
        assert!(search_is_focused(&home, cx));
        click_on(cx, "home-show-more");
        cx.run_until_parked();
        assert!(cx.debug_bounds("home-show-more").is_none());
        assert!(search_is_focused(&home, cx));

        // With the button itself focused, the keyboard stays on Home when it goes (UINV12).
        cx.simulate_keystrokes("backspace backspace");
        cx.update(|window, cx| {
            home.update(cx, |home, cx| {
                home.open_project.shown = PROJECT_PAGE;
                home.show_more_focus.focus(window, cx);
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("home-show-more").is_some());
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(read(&home, cx), PROJECT_PAGE + 6);
        assert!(cx.update(|_, cx| home.read(cx).is_settled()));
        assert!(cx.debug_bounds("home-show-more").is_none());
        cx.update(|window, cx| assert!(home.read(cx).focus_handle.is_focused(window)));

        let refreshed = cx.update(|_, cx| {
            home.update(cx, |home, cx| {
                home.refresh(cx);
                home.is_settled()
            })
        });
        assert!(!refreshed, "the folder is being scanned again");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| home.read(cx).is_settled()));

        // Leaving the project drops what was read for it.
        click_on(cx, "home-nav-projects");
        assert_eq!(read(&home, cx), 0);
        cx.update(|_, cx| assert!(home.read(cx).selected_project().is_none()));
        assert_eq!(fs::read(&broken).expect("unchanged"), b"not a design");
    }
}
