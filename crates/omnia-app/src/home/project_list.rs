//! Adding, removing and saving project folders (`UD26`): the saved-folder check, and the ordered
//! background writes of `projects.ron`.

use crate::{
    files,
    persist::{self, PersistError, ProjectList, ProjectsPath},
    toast::ToastKind,
    workspace::Workspace,
};
use gpui::{App, Global, WeakEntity};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// What is true of `projects.ron`; locked for the whole of each write.
#[derive(Default)]
struct ProjectsFile {
    saved_rev: u64,
    /// The file could not be read at startup, so it is kept before it is replaced (`UD26`).
    unreadable: bool,
}

/// Orders the writes of `projects.ron`: each takes the lock, and one older than what is on disk
/// does nothing (`UD10`).
#[derive(Default)]
struct ProjectsSaver {
    file: Arc<Mutex<ProjectsFile>>,
    latest_rev: u64,
}

impl Global for ProjectsSaver {}

fn write_revision(
    file: &Mutex<ProjectsFile>,
    rev: u64,
    path: &Path,
    list: &ProjectList,
) -> Result<(), PersistError> {
    let mut file = file.lock().unwrap_or_else(|err| err.into_inner());
    if rev <= file.saved_rev {
        return Ok(());
    }
    if file.unreadable {
        persist::set_aside_projects(path)?;
        file.unreadable = false;
    }
    list.save(path)?;
    file.saved_rev = rev;
    Ok(())
}

/// Has the next save keep the current `projects.ron`, which could not be read (`UD26`).
pub(crate) fn keep_unreadable_projects(cx: &mut App) {
    let file = Arc::clone(&cx.default_global::<ProjectsSaver>().file);
    file.lock()
        .unwrap_or_else(|err| err.into_inner())
        .unreadable = true;
}

/// Saves the changed [`ProjectList`] in the background, reporting a failure as a toast (`UD11`).
/// The list in memory stays as it is, and the next change or quitting tries again.
pub(crate) fn save_projects(toasts: WeakEntity<Workspace>, cx: &mut App) {
    let saver = cx.default_global::<ProjectsSaver>();
    saver.latest_rev += 1;
    let (file, rev) = (Arc::clone(&saver.file), saver.latest_rev);
    let Some((path, list)) = projects_to_write(cx) else {
        return;
    };
    let write = cx
        .background_executor()
        .spawn(async move { write_revision(&file, rev, &path, &list) });
    cx.spawn(async move |cx| {
        if let Err(err) = write.await {
            // A later change writes the whole list, and reports its own failure.
            if cx.update(|cx| cx.global::<ProjectsSaver>().latest_rev) != rev {
                return;
            }
            let _ = toasts.update(cx, |ws, cx| {
                ws.push_toast(
                    ToastKind::Warning,
                    "Could not save the project list.",
                    Some(err.to_string().into()),
                    cx,
                );
            });
        }
    })
    .detach();
}

/// Writes any change that has not reached disk before the app quits, waiting for a write that is
/// under way (`UD10`).
pub(crate) fn flush_projects(cx: &mut App) {
    let Some(saver) = cx.try_global::<ProjectsSaver>() else {
        return;
    };
    let (file, rev) = (Arc::clone(&saver.file), saver.latest_rev);
    if let Some((path, list)) = projects_to_write(cx) {
        let _ = write_revision(&file, rev, &path, &list);
    }
}

fn projects_to_write(cx: &App) -> Option<(PathBuf, ProjectList)> {
    let path = cx.try_global::<ProjectsPath>()?.0.clone();
    Some((path, cx.try_global::<ProjectList>()?.clone()))
}

/// The saved folder that `folder` names, whatever it is called there: another case, a symlink or
/// a `\\?\` prefix. Touches the disk, so it is called off the UI thread (`UB1`).
pub(crate) fn find_saved(list: &ProjectList, folder: &Path) -> Option<PathBuf> {
    let mut saved = list.entries().iter().map(|entry| &entry.path);
    saved.find(|path| files::paths_match(path, folder)).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dialogs::ErrorDialog,
        home::{
            HomeEvent, HomeScreen,
            tests::{HomeTempDir, open_on_home, write_sample_omnia},
        },
        persist::{RecentEntry, RecentFiles},
        shell::{Shell, test_support::*},
    };
    use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};
    use std::{fs, time::SystemTime};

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

    fn list_of(folders: &[&Path]) -> ProjectList {
        let mut list = ProjectList::new();
        for folder in folders {
            list.add(folder.to_path_buf()).expect("add project");
        }
        list
    }

    /// Starts from the list on disk, as a launch does.
    fn launch(cx: &mut TestAppContext, file: &Path) {
        cx.update(|cx| {
            cx.set_global(ProjectList::load_or_default(file).into_value());
            cx.set_global(ProjectsPath(file.to_path_buf()));
        });
    }

    fn labels(home: &Entity<HomeScreen>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            let projects = home.read(cx).saved_projects();
            projects
                .iter()
                .map(|p| p.contents.label().to_string())
                .collect()
        })
    }

    fn recent_folders(home: &Entity<HomeScreen>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            let folders = home.read(cx).projects();
            folders.iter().map(|f| f.name.to_string()).collect()
        })
    }

    fn toasts(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            let ws = shell.read(cx).workspace_entity().read(cx);
            let layer = ws.toast_layer().expect("toast layer").read(cx);
            layer.toasts().iter().map(|t| t.title.to_string()).collect()
        })
    }

    fn emit(home: &Entity<HomeScreen>, cx: &mut VisualTestContext, event: HomeEvent) {
        cx.update(|_, cx| home.update(cx, |_, cx| cx.emit(event)));
    }

    /// UTC-projects, from the picker to removal, with a restart between.
    #[gpui::test]
    fn utc_projects_add_restart_rename_and_remove(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-add");
        let file = dir.path.join("state").join("projects.ron");
        let amp = dir.path.join("amp");
        for i in 0..20 {
            write_sample_omnia(&amp.join(format!("d{i:02}.omnia")), 1);
        }
        for i in 0..5 {
            write_sample_omnia(&amp.join("power").join(format!("p{i}.omnia")), 1);
        }
        launch(cx, &file);
        {
            let recents = recent([amp.join("d00.omnia")]);
            let (_shell, home, cx) = open_on_home(cx, recents, None);
            click_on(cx, "home-nav-projects");
            click_on(cx, "home-add-folder");
            assert!(cx.did_prompt_for_paths());
            let picked = amp.clone();
            cx.simulate_path_prompt_response(move |options| {
                assert!(options.directories && !options.files);
                Some(vec![picked])
            });
            cx.run_until_parked();
            assert_eq!(labels(&home, cx), ["25 sheets"]);
            assert!(recent_folders(&home, cx).is_empty());
        }

        // Restarted, with twenty designs from elsewhere in Recent.
        let elsewhere = (0..20).map(|i| dir.path.join("other").join(format!("o{i}.omnia")));
        launch(cx, &file);
        let (_shell, home, cx) = open_on_home(cx, recent(elsewhere), None);
        assert_eq!(labels(&home, cx), ["25 sheets"]);

        let moved = dir.path.join("renamed");
        fs::rename(&amp, &moved).expect("rename project folder");
        cx.update(|_, cx| home.update(cx, |home, cx| home.refresh(cx)));
        cx.run_until_parked();
        assert_eq!(labels(&home, cx), ["Folder not found"]);

        // A folder that is gone can still be removed, and nothing on disk changes.
        click_on(cx, "home-nav-projects");
        click_on(cx, "home-saved-project-0");
        click_on(cx, "home-remove-project");
        cx.run_until_parked();
        assert!(labels(&home, cx).is_empty());
        cx.update(|window, cx| {
            let home = home.read(cx);
            assert!(home.selected_project().is_none());
            assert_eq!(home.section(), crate::home::HomeSection::Projects);
            assert!(home.focus_handle(cx).is_focused(window));
        });
        assert!(ProjectList::load(&file).expect("saved list").is_empty());
        assert_eq!(fs::read_dir(&moved).expect("folder kept").count(), 21);
        assert_eq!(
            fs::read_dir(moved.join("power")).expect("kept").count(),
            5,
            "UINV21"
        );
    }

    #[gpui::test]
    fn ud26_a_recent_folder_is_added_from_its_card(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-card");
        let files = ["amp", "psu"].map(|name| dir.path.join(name).join("a.omnia"));
        for file in &files {
            write_sample_omnia(file, 1);
        }
        launch(cx, &dir.path.join("projects.ron"));
        let (_shell, home, cx) = open_on_home(cx, recent(files), None);
        click_on(cx, "home-nav-projects");
        let first = recent_folders(&home, cx)[0].clone();
        click_on(cx, "home-project-add-0");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let home = home.read(cx);
            assert_eq!(home.saved_projects()[0].name, first);
            assert_eq!(home.projects().len(), 1);
            // The click did not also open the card.
            assert_eq!(home.section(), crate::home::HomeSection::Projects);
            assert!(home.selected_project().is_none());
        });
        assert!(cx.debug_bounds("home-projects-recent").is_some());
    }

    #[gpui::test]
    fn ug4_a_cancelled_or_missing_picker_changes_nothing(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-picker");
        let file = dir.path.join("projects.ron");
        launch(cx, &file);
        let (shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
        click_on(cx, "home-nav-projects");
        click_on(cx, "home-add-folder");
        cx.simulate_path_prompt_response(|_| None);
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| shell.read(cx).has_open_modal(cx)));

        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                let missing = Err(std::io::Error::other("no portal").into());
                shell.on_project_folder_picked(missing, window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let modal = shell.read(cx).modal_layer().read(cx);
            let dialog = modal.active_dialog().expect("UD11 dialog").clone();
            let dialog = dialog.downcast::<ErrorDialog>().expect("error dialog");
            let report = dialog.read(cx).report();
            assert_eq!(report.title, "File Picker Unavailable");
            assert_eq!(report.detail.as_deref(), Some("no portal"));
        });
        keys(cx, "escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(!shell.read(cx).has_open_modal(cx));
            assert!(home.read(cx).focus_handle(cx).is_focused(window));
        });

        // Under another dialog the failure is still reported.
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_preferences_dialog(window, cx);
                let missing = Err(std::io::Error::other("no portal").into());
                shell.on_project_folder_picked(missing, window, cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(toasts(&shell, cx), ["File Picker Unavailable"]);
        assert!(labels(&home, cx).is_empty());
        assert!(!file.exists());
    }

    /// Other names for `folder`, which must exist.
    #[cfg(unix)]
    fn aliases(dir: &Path, folder: &Path) -> Vec<PathBuf> {
        let link = dir.join("link");
        std::os::unix::fs::symlink(folder, &link).expect("link folder");
        vec![link]
    }

    #[cfg(windows)]
    fn aliases(dir: &Path, folder: &Path) -> Vec<PathBuf> {
        let link = dir.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(folder)
            .output()
            .expect("run mklink");
        assert!(made.status.success(), "{made:?}");
        let parent = folder.parent().expect("parent");
        let name = folder.file_name().expect("name").to_string_lossy();
        vec![
            link,
            parent.join(name.to_uppercase()),
            fs::canonicalize(folder).expect("verbatim path"),
        ]
    }

    #[gpui::test]
    fn ud26_a_folder_under_another_name_is_the_same_project(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-alias");
        let amp = dir.path.join("amp");
        write_sample_omnia(&amp.join("a.omnia"), 1);
        write_sample_omnia(&amp.join("power").join("b.omnia"), 1);
        let other = dir.path.join("psu").join("c.omnia");
        write_sample_omnia(&other, 1);
        let aliases = aliases(&dir.path, &amp);
        let mut opened = vec![other];
        for alias in &aliases {
            opened.push(alias.join("a.omnia"));
            opened.push(alias.join("power").join("b.omnia"));
        }
        cx.update(|cx| cx.set_global(list_of(&[&amp])));
        let (shell, home, cx) = open_on_home(cx, recent(opened), None);
        assert_eq!(recent_folders(&home, cx), ["psu"]);

        for alias in aliases {
            emit(&home, cx, HomeEvent::AddProject(alias));
            cx.run_until_parked();
            let shown = toasts(&shell, cx);
            assert_eq!(shown.last().map(String::as_str), Some("Already a project."));
        }
        assert_eq!(labels(&home, cx), ["2 sheets"]);

        // Once it is removed its other names are recent folders again.
        emit(&home, cx, HomeEvent::RemoveProject(amp));
        cx.run_until_parked();
        assert!(recent_folders(&home, cx).len() > 1);
    }

    #[gpui::test]
    fn ud26_two_names_added_together_save_one_project(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-race");
        let amp = dir.path.join("amp");
        write_sample_omnia(&amp.join("a.omnia"), 1);
        let alias = aliases(&dir.path, &amp).remove(0);
        let (_shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
        cx.update(|_, cx| {
            home.update(cx, |_, cx| {
                cx.emit(HomeEvent::AddProject(amp));
                cx.emit(HomeEvent::AddProject(alias));
            })
        });
        cx.run_until_parked();
        assert_eq!(labels(&home, cx), ["1 sheet"]);
    }

    #[gpui::test]
    fn ud11_a_failed_save_is_reported_and_tried_again_on_quit(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-failed");
        let amp = dir.path.join("amp");
        write_sample_omnia(&amp.join("a.omnia"), 1);
        // A file where the state folder should be.
        let state = dir.path.join("state");
        fs::write(&state, b"x").expect("block state folder");
        let file = state.join("projects.ron");
        launch(cx, &file);
        let (shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
        emit(&home, cx, HomeEvent::AddProject(amp.clone()));
        cx.run_until_parked();
        assert_eq!(toasts(&shell, cx), ["Could not save the project list."]);
        // Two more failures at once are one more toast: the later write covers the earlier.
        for name in ["b", "c"] {
            let folder = dir.path.join(name);
            cx.update(|_, cx| {
                cx.global_mut::<ProjectList>().add(folder).expect("add");
                let ws = shell.read(cx).workspace_entity().downgrade();
                save_projects(ws, cx);
            });
        }
        cx.run_until_parked();
        assert_eq!(toasts(&shell, cx).len(), 2);
        assert_eq!(labels(&home, cx), ["1 sheet"], "still a project for now");

        fs::remove_file(&state).expect("unblock state folder");
        cx.update(|_, cx| flush_projects(cx));
        assert!(ProjectList::load(&file).expect("saved").contains(&amp));
        // Nothing new to write, so a second flush leaves the file alone.
        fs::remove_file(&file).expect("remove list");
        cx.update(|_, cx| flush_projects(cx));
        assert!(!file.exists());
    }

    #[test]
    fn ud26_a_failed_save_leaves_the_unreadable_list_in_place() {
        let dir = HomeTempDir::new("projects-bad-failed");
        let path = dir.path.join("projects.ron");
        fs::write(&path, b"not a list").expect("write bad list");
        persist::set_aside_projects(&path).expect("set aside");
        for kept in [&path, &dir.path.join("projects.ron.bad")] {
            assert_eq!(fs::read(kept).expect("kept"), b"not a list");
        }
        fs::remove_file(&path).expect("remove list");
        persist::set_aside_projects(&path).expect("nothing to keep");
    }

    #[test]
    fn ud10_an_older_write_never_replaces_a_newer_one() {
        let dir = HomeTempDir::new("projects-order");
        let path = dir.path.join("projects.ron");
        let (older, newer) = (list_of(&[]), list_of(&[&dir.path]));
        let file = Mutex::new(ProjectsFile::default());
        write_revision(&file, 2, &path, &newer).expect("newer write");
        write_revision(&file, 1, &path, &older).expect("older write");
        assert_eq!(ProjectList::load(&path).expect("load"), newer);
    }

    /// The whole path of an unreadable list: the launch toast, the first save, and quitting.
    #[gpui::test]
    fn ud26_an_unreadable_list_is_kept_as_bad_once(cx: &mut TestAppContext) {
        let dir = HomeTempDir::new("projects-unreadable");
        let file = dir.path.join("projects.ron");
        let bad = dir.path.join("projects.ron.bad");
        fs::write(&file, b"not a list").expect("write bad list");
        let warning = cx.update(|cx| {
            cx.set_global(ProjectsPath(file.clone()));
            crate::install_projects(cx)
        });
        assert!(warning.expect("toast").0.contains("unreadable"));
        // Nothing is touched until there is something to save.
        cx.update(flush_projects);
        assert_eq!(fs::read(&file).expect("untouched"), b"not a list");
        assert!(!bad.exists());

        let (one, two) = (dir.path.join("one"), dir.path.join("two"));
        {
            let (_shell, home, cx) = open_on_home(cx, RecentFiles::new(), None);
            emit(&home, cx, HomeEvent::AddProject(one.clone()));
            cx.run_until_parked();
        }
        assert_eq!(fs::read(&bad).expect("kept"), b"not a list");
        assert_eq!(
            ProjectList::load(&file).expect("new list"),
            list_of(&[&one])
        );

        // Changed just before quitting, with the background write still to run.
        cx.update(|cx| {
            cx.global_mut::<ProjectList>()
                .add(two.clone())
                .expect("add");
            save_projects(WeakEntity::new_invalid(), cx);
            cx.shutdown();
        });
        assert_eq!(
            ProjectList::load(&file).expect("flushed list"),
            list_of(&[&one, &two])
        );
        assert_eq!(fs::read(&bad).expect("kept"), b"not a list");
    }
}
