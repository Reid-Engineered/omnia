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
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

/// Folders read at the same time (chosen, as UK20 has it for Home): a folder on a dead network
/// drive can hold a background thread for as long as the system waits.
const MAX_RUNNING: usize = 2;
/// Links followed from one file to the next inside a folder (chosen).
const MAX_LINKS: usize = 8;

/// A design file that is not open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosedDesign {
    pub path: Arc<Path>,
    /// What its tab would be called.
    pub name: SharedString,
}

/// The closed designs of each folder, in natural name order.
pub type ClosedDesigns = BTreeMap<PathBuf, Vec<ClosedDesign>>;

/// A design file of a folder, open or not, and where it really is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundDesign {
    design: ClosedDesign,
    real: PathBuf,
}

/// What reading a folder gave.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderContents {
    /// Its designs, in natural name order.
    designs: Vec<FoundDesign>,
    /// Where the open designs reached through this folder really are.
    open: Vec<(PathBuf, PathBuf)>,
}

/// Reads the `.omnia` files directly inside `folder`, and finds out where those of the `open`
/// designs that lie in it really are. Hidden files are left out, and so is a link that leads out
/// of the folder. A folder that cannot be listed gives no designs.
///
/// Looks at nothing outside the folder: a link is read, not followed, so a dead drive holds up
/// only the folders on it.
pub fn read_folder(folder: &Path, open: &[PathBuf]) -> FolderContents {
    read_with(folder, open, |path| fs::canonicalize(path))
}

fn read_with(
    folder: &Path,
    open: &[PathBuf],
    mut canonicalize: impl FnMut(&Path) -> io::Result<PathBuf>,
) -> FolderContents {
    let Ok(real_folder) = canonicalize(folder) else {
        return FolderContents::default();
    };
    // Where the file called `name` in the folder is. For a link out of the folder that is what
    // the link says, which nobody looked up.
    let mut resolve = |name: &OsStr| {
        let mut path = real_folder.join(name);
        for _ in 0..MAX_LINKS {
            if !fs::symlink_metadata(&path).ok()?.is_symlink() {
                // Gives a name typed in another case as the drive has it.
                return canonicalize(&path).ok();
            }
            let target = without_dots(&real_folder.join(fs::read_link(&path).ok()?));
            if target.parent() != Some(&*real_folder) {
                return Some(target);
            }
            path = target;
        }
        None
    };
    let open = open
        .iter()
        .filter(|path| path.parent() == Some(folder))
        .filter_map(|path| Some((path.clone(), resolve(path.file_name()?)?)))
        .collect();
    let mut designs = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let path = folder.join(&name);
        if !files::has_omnia_extension(&path) || is_hidden(&entry, &name) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let real = if kind.is_symlink() {
            match resolve(&name) {
                Some(real) if real.parent() == Some(&*real_folder) && real.is_file() => real,
                _ => continue,
            }
        } else if kind.is_file() {
            real_folder.join(&name)
        } else {
            continue;
        };
        let design = ClosedDesign {
            name: Document::name_for_path(&path),
            path: path.into(),
        };
        designs.push(FoundDesign { design, real });
    }
    designs.sort_by(|a, b| {
        let (a, b) = (&a.design, &b.design);
        natural_cmp(&a.name, &b.name).then_with(|| a.path.cmp(&b.path))
    });
    FolderContents { designs, open }
}

/// `path` with its `.` and `..` taken out, without looking at the disk.
fn without_dots(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}

/// What is known about the open designs' folders, and which of them are being read or wait for
/// it. At most one read runs per folder, so an older listing never lands after a newer one.
#[derive(Default)]
pub struct ProjectFiles {
    shown: bool,
    stale: bool,
    /// The open designs' files, sorted.
    open: Vec<PathBuf>,
    found: BTreeMap<PathBuf, FolderContents>,
    waiting: VecDeque<PathBuf>,
    running: HashSet<PathBuf>,
    /// Folder reads started so far.
    reads: u64,
    /// The designs of `found` that are not open under any name.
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

    /// `folder` was read.
    pub fn finish(&mut self, folder: PathBuf, contents: FolderContents) {
        self.running.remove(&folder);
        let wanted = |path: &PathBuf| path.parent() == Some(&*folder);
        if !self.open.iter().any(wanted) {
            return;
        }
        self.found.insert(folder, contents);
        self.refresh();
    }

    fn refresh(&mut self) {
        let open: HashSet<&Path> = self.open.iter().map(PathBuf::as_path).collect();
        // A design just opened from the list is known by its listing until its folder is read.
        let opened = self.found.values().flat_map(|contents| {
            let looked_up = contents.open.iter().map(|(path, real)| (&**path, &**real));
            let listed = contents.designs.iter();
            looked_up.chain(listed.map(|found| (&*found.design.path, &*found.real)))
        });
        let real: HashSet<&Path> = opened
            .filter(|(path, _)| open.contains(path))
            .map(|(_, real)| real)
            .collect();
        let is_open = |found: &&FoundDesign| {
            let path = &*found.design.path;
            open.contains(path) || real.contains(&*found.real) || real.contains(path)
        };
        let closed: ClosedDesigns = self
            .found
            .iter()
            .map(|(folder, contents)| {
                let closed = contents.designs.iter().filter(|found| !is_open(found));
                let closed = closed.map(|found| found.design.clone());
                (folder.clone(), closed.collect())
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

    /// The closed designs listed for `folder`, which holds one of the `open` ones, once every
    /// folder is read.
    fn names(folder: &Path, open: &[PathBuf]) -> Vec<String> {
        let mut state = ProjectFiles::default();
        state.show(open.to_vec());
        while let Some(folder) = state.start_next() {
            let contents = read_folder(&folder, state.open());
            state.finish(folder, contents);
        }
        let closed = &state.closed()[folder];
        closed.iter().map(|d| d.name.to_string()).collect()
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
        assert_eq!(names(&a, &[a.join("y.omnia")]), ["inside", "x"]);
        // One file, whichever of its names it was opened by.
        assert_eq!(names(&a, &[a.join("x.omnia")]), ["y"]);
        assert_eq!(names(&a, &[a.join("inside.omnia")]), ["y"]);
        // Two names of one folder: neither lists what is open through the other.
        let both = [a.join("y.omnia"), alias.join("x.omnia")];
        assert!(names(&a, &both).is_empty());
        assert!(names(&alias, &both).is_empty());
    }

    /// A design opened in another case of its name is not listed as closed, where the file system
    /// ignores case.
    #[test]
    fn uq30_an_open_design_in_another_case_is_not_closed() {
        let dir = TestDir::new("case");
        dir.design("\u{c5}ngstr\u{f6}m.omnia");
        dir.design("other.omnia");
        let lower = dir.0.join("\u{e5}ngstr\u{f6}m.omnia");
        if lower.is_file() {
            assert_eq!(names(&dir.0, &[lower]), ["other"]);
        }
    }

    /// UB10: a read looks up nothing outside its folder, neither another open design nor what a
    /// link points to: those may be on a dead drive.
    #[cfg(unix)]
    #[test]
    fn ub10_a_read_stays_in_its_folder() {
        use std::os::unix::fs::symlink;
        let dir = TestDir::new("own");
        let own = dir.design("a/main.omnia");
        let other = dir.design("b/main.omnia");
        let (a, link) = (dir.0.join("a"), dir.0.join("a/link.omnia"));
        symlink(&other, &link).unwrap();
        symlink("link.omnia", a.join("chain.omnia")).unwrap();
        let mut looked_up = Vec::new();
        let contents = read_with(&a, &[own.clone(), other.clone(), link.clone()], |path| {
            looked_up.push(path.to_path_buf());
            fs::canonicalize(path)
        });
        let real = fs::canonicalize(&a).unwrap();
        assert!(
            looked_up
                .iter()
                .all(|path| *path == a || path.starts_with(&real))
        );
        assert_eq!(
            contents.open,
            [(own, real.join("main.omnia")), (link, other)]
        );
        assert_eq!(contents.designs.len(), 1, "only main.omnia");
    }

    /// An open link counts as the file it leads to, also when its own folder cannot be listed.
    #[cfg(unix)]
    #[test]
    fn uq30_an_open_link_hides_what_it_leads_to() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let dir = TestDir::new("led");
        dir.design("a/z.omnia");
        dir.design("b/x.omnia");
        let y = dir.design("b/y.omnia");
        let (a, link) = (dir.0.join("a"), dir.0.join("a/link.omnia"));
        symlink("../b/x.omnia", &link).unwrap();
        for mode in [0o700, 0o300] {
            fs::set_permissions(&a, fs::Permissions::from_mode(mode)).unwrap();
            let listed = names(&dir.0.join("b"), &[link.clone(), y.clone()]);
            fs::set_permissions(&a, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(listed.is_empty(), "{mode:o}: {listed:?}");
        }
    }

    /// Opening a listed design takes its other names off the list at once, before any read.
    #[cfg(unix)]
    #[test]
    fn uq30_opening_a_design_hides_its_other_names_at_once() {
        let dir = TestDir::new("names");
        let (x, y) = (dir.design("x.omnia"), dir.design("y.omnia"));
        std::os::unix::fs::symlink("x.omnia", dir.0.join("link.omnia")).unwrap();
        let mut state = ProjectFiles::default();
        state.show(vec![y.clone()]);
        let folder = state.start_next().unwrap();
        let contents = read_folder(&folder, state.open());
        state.finish(folder, contents);
        assert_eq!(state.closed()[&*dir.0].len(), 2);
        state.show(vec![x, y]);
        assert!(state.closed()[&*dir.0].is_empty());
    }

    /// Nothing is read twice at once, nothing at all while hidden, and a listing for a folder
    /// that no longer has an open design is dropped.
    #[test]
    fn ud24_reads_follow_what_is_shown() {
        let design = |path: &str| ClosedDesign {
            path: Path::new(path).into(),
            name: "x".into(),
        };
        let contents = |paths: &[&str]| {
            let found = |path: &&str| FoundDesign {
                design: design(path),
                real: PathBuf::from(path),
            };
            FolderContents {
                designs: paths.iter().map(found).collect(),
                open: Vec::new(),
            }
        };
        let mut state = ProjectFiles::default();
        let (a, b, c) = ("/a/1.omnia", "/b/1.omnia", "/c/1.omnia");
        state.show([a, b, c].map(PathBuf::from).to_vec());
        assert_eq!(state.start_next(), Some("/a".into()));
        assert_eq!(state.start_next(), Some("/b".into()));
        assert_eq!(state.start_next(), None, "two at a time");
        // An edit changes no path: nothing is read again.
        state.show([c, b, a].map(PathBuf::from).to_vec());
        state.finish("/a".into(), contents(&["/a/2.omnia", "/a/3.omnia"]));
        assert_eq!(state.start_next(), Some("/c".into()));
        assert_eq!(state.closed()[Path::new("/a")].len(), 2);

        // Opening one takes it off the list before its folder is read again.
        state.show([a, "/a/2.omnia", b].map(PathBuf::from).to_vec());
        assert_eq!(state.closed()[Path::new("/a")], [design("/a/3.omnia")]);
        assert_eq!(state.start_next(), None, "b and c are still being read");
        state.finish("/c".into(), contents(&["/c/2.omnia"]));
        assert!(
            !state.closed().contains_key(Path::new("/c")),
            "c has no open design"
        );
        assert_eq!(state.start_next(), Some("/a".into()));
        state.finish("/b".into(), contents(&[]));

        state.hide();
        assert_eq!(state.start_next(), None, "hidden");
        // A folder that can no longer be read lists nothing.
        state.finish("/a".into(), FolderContents::default());
        assert!(state.closed()[Path::new("/a")].is_empty());
    }
}
