//! The closed designs the Toolbox's Project tree lists beside the open ones (UD24, UQ30): the
//! `.omnia` files directly inside the folders of the open designs.
//!
//! Folders are read on the background executor (UB10), names only, when the Project tab is shown
//! and while it is shown when a design is opened, saved under another name or closed. There is no
//! watcher or timer (UB4), so a file added by another program appears at the next of these.

use super::hierarchy::natural_cmp;
use crate::{document::Document, files, home::projects::is_hidden};
use gpui::SharedString;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Folders read at the same time (chosen, as UK20 has it for Home): a folder on a dead network
/// drive can hold a background thread for as long as the system waits.
const MAX_RUNNING: usize = 2;

/// A design file that is not open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosedDesign {
    pub path: Arc<Path>,
    /// What its tab would be called.
    pub name: SharedString,
}

/// The closed designs of each folder, in natural name order.
pub type ClosedDesigns = BTreeMap<PathBuf, Vec<ClosedDesign>>;

/// The `.omnia` files directly inside `folder` that are none of the `open` ones, sorted by name.
/// Hidden files are left out, and so is a link that leads out of the folder.
pub fn closed_designs(folder: &Path, open: &[PathBuf]) -> io::Result<Vec<ClosedDesign>> {
    let real_folder = fs::canonicalize(folder)?;
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)?.flatten() {
        let name = entry.file_name();
        let path = folder.join(&name);
        if !files::has_omnia_extension(&path) || is_hidden(&entry, &name) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            let inside = fs::canonicalize(&path)
                .is_ok_and(|real| real.is_file() && real.parent() == Some(&*real_folder));
            if !inside {
                continue;
            }
        } else if !kind.is_file() {
            continue;
        }
        // An open design may be reached by another name of its folder, or in another case. Only
        // one of the same name is looked up, so an unrelated dead drive holds nothing up here.
        let same_name = |open: &&PathBuf| {
            open.file_name()
                .is_some_and(|open| open.eq_ignore_ascii_case(&name))
        };
        let is_open = open.iter().filter(same_name).any(|open| {
            *open == path
                || fs::canonicalize(open).is_ok_and(|real| real == real_folder.join(&name))
        });
        if !is_open {
            found.push(ClosedDesign {
                name: Document::name_for_path(&path),
                path: path.into(),
            });
        }
    }
    found.sort_by(|a, b| natural_cmp(&a.name, &b.name).then_with(|| a.path.cmp(&b.path)));
    Ok(found)
}

/// What is known about the open designs' folders, and which of them are being read or wait for
/// it. At most one read runs per folder, so an older listing never lands after a newer one.
#[derive(Default)]
pub struct ProjectFiles {
    shown: bool,
    stale: bool,
    /// The open designs' files, sorted.
    open: Vec<PathBuf>,
    found: ClosedDesigns,
    waiting: VecDeque<PathBuf>,
    running: HashSet<PathBuf>,
    /// Folder reads started so far.
    reads: u64,
    /// `found` without the open designs.
    closed: Arc<ClosedDesigns>,
}

impl ProjectFiles {
    /// The closed designs to list.
    pub fn closed(&self) -> &Arc<ClosedDesigns> {
        &self.closed
    }

    /// How many folder reads have started.
    pub fn reads(&self) -> u64 {
        self.reads
    }

    /// The files open when a read starts.
    pub fn open(&self) -> &[PathBuf] {
        &self.open
    }

    /// A design was saved: the shown tree reads its folders again.
    pub fn saved(&mut self) {
        self.stale = true;
    }

    /// The Project tree went off screen: nothing more is read until it returns.
    pub fn hide(&mut self) {
        self.shown = false;
        self.waiting.clear();
    }

    /// The Project tree is on screen with these files open. Their folders are read again when it
    /// was not, and when a design was opened, saved or closed since.
    pub fn show(&mut self, mut open: Vec<PathBuf>) {
        open.sort_unstable();
        let changed = open != self.open;
        if self.shown && !self.stale && !changed {
            return;
        }
        self.shown = true;
        self.stale = false;
        self.open = open;
        let folders: BTreeSet<PathBuf> = self
            .open
            .iter()
            .filter_map(|path| path.parent().map(PathBuf::from))
            .collect();
        self.found.retain(|folder, _| folders.contains(folder));
        self.waiting = folders.into_iter().collect();
        if changed {
            self.refresh();
        }
    }

    /// Takes the next folder to read, leaving one still being read to be read again after.
    pub fn start_next(&mut self) -> Option<PathBuf> {
        if self.running.len() >= MAX_RUNNING {
            return None;
        }
        let next = self
            .waiting
            .iter()
            .position(|folder| !self.running.contains(folder))?;
        let folder = self.waiting.remove(next)?;
        self.running.insert(folder.clone());
        self.reads += 1;
        Some(folder)
    }

    /// `folder` was read. One that could not be read lists nothing.
    pub fn finish(&mut self, folder: PathBuf, designs: io::Result<Vec<ClosedDesign>>) {
        self.running.remove(&folder);
        let wanted = |path: &PathBuf| path.parent() == Some(&*folder);
        if !self.open.iter().any(wanted) {
            return;
        }
        self.found.insert(folder, designs.unwrap_or_default());
        self.refresh();
    }

    fn refresh(&mut self) {
        let is_open = |path: &Path| {
            self.open
                .binary_search_by(|open| open.as_path().cmp(path))
                .is_ok()
        };
        let closed: ClosedDesigns = self
            .found
            .iter()
            .map(|(folder, designs)| {
                let closed = designs.iter().filter(|design| !is_open(&design.path));
                (folder.clone(), closed.cloned().collect())
            })
            .collect();
        if *self.closed != closed {
            self.closed = Arc::new(closed);
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    /// A folder of its own, removed at the end.
    pub struct TestDir(pub PathBuf);

    impl TestDir {
        pub fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let (pid, n) = (std::process::id(), SEQ.fetch_add(1, Relaxed));
            let path = std::env::temp_dir().join(format!("omnia-u8-4-{tag}-{pid}-{n}"));
            fs::create_dir_all(&path).expect("a test folder");
            Self(path)
        }

        /// Writes an empty design at `rel`.
        pub fn design(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
            let (bytes, _) = files::serialize_doc(&omnia_doc::Doc::new()).expect("serializes");
            fs::write(&path, bytes).expect("a file");
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(folder: &Path, open: &[PathBuf]) -> Vec<String> {
        let found = closed_designs(folder, open).expect("the folder is readable");
        found.iter().map(|d| d.name.to_string()).collect()
    }

    /// UQ30: `.omnia` files directly inside the folder, in natural order, without the open ones,
    /// hidden ones, subfolders or anything else.
    #[test]
    fn uq30_lists_the_folders_own_closed_designs_in_order() {
        let dir = TestDir::new("order");
        for name in ["amp10", "amp2", "Bias", "open", ".hidden", "sub/deep"] {
            dir.design(&format!("{name}.omnia"));
        }
        dir.design("upper.OMNIA");
        dir.design("notes.txt");
        dir.design("folder.omnia/inner.omnia");
        let open = [
            dir.0.join("open.omnia"),
            PathBuf::from("/elsewhere/amp2.omnia"),
        ];
        assert_eq!(names(&dir.0, &open), ["amp2", "amp10", "Bias", "upper"]);
    }

    /// UQ30: a link is listed only when it stays in the folder, and an open design reached by
    /// another name of the folder is not listed as closed.
    #[cfg(unix)]
    #[test]
    fn uq30_links_do_not_lead_out_of_the_folder() {
        use std::os::unix::fs::symlink;
        let dir = TestDir::new("links");
        dir.design("a/x.omnia");
        dir.design("a/y.omnia");
        let outside = dir.design("b/outside.omnia");
        let a = dir.0.join("a");
        symlink(&outside, a.join("out.omnia")).unwrap();
        symlink("x.omnia", a.join("inside.omnia")).unwrap();
        symlink("gone.omnia", a.join("broken.omnia")).unwrap();
        let alias = dir.0.join("alias");
        symlink(&a, &alias).unwrap();
        assert_eq!(names(&a, &[]), ["inside", "x", "y"]);
        assert_eq!(names(&a, &[alias.join("y.omnia")]), ["inside", "x"]);
        assert_eq!(names(&alias, &[a.join("y.omnia")]), ["inside", "x"]);
    }

    /// Nothing is read twice at once, nothing at all while hidden, and a listing for a folder
    /// that no longer has an open design is dropped.
    #[test]
    fn ud24_reads_follow_what_is_shown() {
        let design = |path: &str| ClosedDesign {
            path: Path::new(path).into(),
            name: "x".into(),
        };
        let mut state = ProjectFiles::default();
        let (a, b, c) = ("/a/1.omnia", "/b/1.omnia", "/c/1.omnia");
        state.show([a, b, c].map(PathBuf::from).to_vec());
        assert_eq!(state.start_next(), Some("/a".into()));
        assert_eq!(state.start_next(), Some("/b".into()));
        assert_eq!(state.start_next(), None, "two at a time");
        // An edit changes no path: nothing is read again.
        state.show([c, b, a].map(PathBuf::from).to_vec());
        state.finish(
            "/a".into(),
            Ok(vec![design("/a/2.omnia"), design("/a/3.omnia")]),
        );
        assert_eq!(state.start_next(), Some("/c".into()));
        assert_eq!(state.closed()[Path::new("/a")].len(), 2);

        // Opening one takes it off the list before its folder is read again.
        state.show([a, "/a/2.omnia", b].map(PathBuf::from).to_vec());
        assert_eq!(state.closed()[Path::new("/a")], [design("/a/3.omnia")]);
        assert_eq!(state.start_next(), None, "b and c are still being read");
        state.finish("/c".into(), Ok(vec![design("/c/2.omnia")]));
        assert!(
            !state.closed().contains_key(Path::new("/c")),
            "c has no open design"
        );
        assert_eq!(state.start_next(), Some("/a".into()));
        state.finish("/b".into(), Ok(Vec::new()));

        state.hide();
        assert_eq!(state.start_next(), None, "hidden");
        // A folder that can no longer be read lists nothing.
        state.finish("/a".into(), Err(io::ErrorKind::PermissionDenied.into()));
        assert!(state.closed()[Path::new("/a")].is_empty());
    }
}
